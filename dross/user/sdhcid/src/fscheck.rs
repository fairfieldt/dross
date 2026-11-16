//! Owned QEMU SDHCI→fsd capability/save/sync/clean-restart fixture. No real O2.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::format;
use dross_rt::{Handle, Error, bootstrap::{Bootstrap, Builder}, pci::{Pci, Mmio}, println, sys};
use sdhcid::{Controller, Host, reg};
use sha2::{Digest,Sha256};
dross_rt::main!(main);

const SOURCE: &str = env!("DROSS_BUILD_SHA");
const BLOCKS: u64 = (64 << 20) / 512;

type Result<T> = core::result::Result<T, Error>;
struct Registers(Mmio);
impl Host for Registers {
    fn read8(&mut self, r: usize)->u8{self.0.read8(r)}
    fn read16(&mut self, r: usize)->u16{self.0.read16(r)}
    fn read32(&mut self, r: usize)->u32{self.0.read32(r)}
    fn write8(&mut self, r: usize,v:u8){self.0.write8(r,v)}
    fn write16(&mut self, r: usize,v:u16){self.0.write16(r,v)}
    fn write32(&mut self, r: usize,v:u32){self.0.write32(r,v)}
    fn now_ms(&self)->u64{sys::clock()/1_000_000}
    fn pause(&mut self){sys::yield_now();}
}
fn required(b:&Bootstrap,name:&str)->Result<Handle>{b.handle(name).ok_or(Error::NotFound)}
fn expected(b:&Bootstrap)->Result<u16>{u16::try_from(b.value_u64("bdf").ok_or(Error::InvalidArgs)?).map_err(|_|Error::InvalidArgs)}
fn valid_bar(i:&dross_rt::pci::Info)->bool {
    let b=i.bars[0];
    b.size==0x100 && b.phys!=0 && b.phys&0xff==0 && b.flags==0 && b.phys.checked_add(b.size).is_some()
        && i.bars[1..].iter().all(|b|b.size==0)
}
fn hex(bytes:&[u8])->alloc::string::String {
    let mut s=alloc::string::String::new();
    use core::fmt::Write;
    for b in bytes{let _=write!(s,"{b:02x}");}s
}
fn image_hash(b:&Bootstrap,name:&str,prefix:&str)->Result<()> {
    let h=required(b,name)?;let size=sys::mem_size(h)?;
    let bytes=b.value_u64(&format!("{prefix}-bytes")).ok_or(Error::InvalidArgs)?;
    if !(4096..=8<<20).contains(&bytes) || bytes.next_multiple_of(4096)!=size{return Err(Error::InvalidArgs);}
    let base=sys::vm_map(h,0,size,0,dross_rt::abi::vm::READ)?;
    let data=unsafe{core::slice::from_raw_parts(base as *const u8,bytes as usize)};
    let hash=hex(&Sha256::digest(data));sys::vm_unmap(base,size)?;
    println!("sdhci-fs: RAM {name} sha256={hash} bytes={bytes}");
    if b.value(&format!("{prefix}-sha"))!=Some(hash.as_str()){return Err(Error::InvalidArgs);}Ok(())
}
fn child(b:&Bootstrap)->Result<()> {
    let phase=b.value("phase").ok_or(Error::InvalidArgs)?;
    if !["write","verify"].contains(&phase){return Err(Error::InvalidArgs);}
    let pci=Pci::with_timeout(required(b,"pci")?,2_000);
    let bdf=expected(b)?;
    let info=pci.list()?.into_iter().find(|i|i.bdf==bdf).ok_or(Error::NotFound)?;
    // No physical controller, including Deck's1217:8621, can reach MMIO here.
    if info.vendor!=0x1b36 || info.device!=0x0007 || info.class!=0x080501 || !valid_bar(&info) {
        return Err(Error::AccessDenied);
    }
    let device=pci.open(bdf)?;let saved=device.config_read(4,2)?;
    println!("sdhci-fs: inherited PCI command={saved:04x}");
    // Firmware may leave BME enabled. Own and disable it before any MMIO;
    // this PIO fixture never requests a DMA domain or enables BME.
    device.config_write(4,2,saved&!4)?;
    let quiescent=device.config_read(4,2)?;
    println!("sdhci-fs: quiescent PCI command={quiescent:04x}");
    if quiescent&4!=0{return Err(Error::Busy);}
    device.disable_irqs()?;
    device.config_write(4,2,(saved|2|1<<10)&!4)?;
    let configured=device.config_read(4,2)?;
    println!("sdhci-fs: configured PCI command={configured:04x}");
    if configured&6!=2{return Err(Error::Busy);}
    let bar=device.map_bar(0)?;
    if bar.len()!=0x100{return Err(Error::InvalidArgs);}
    println!("sdhci-fs: controller bdf={bdf:04x} version={:04x} caps={:08x} BMEoff",bar.read16(reg::VERSION),bar.read32(reg::CAPABILITIES));
    let mut controller=Controller::new(Registers(bar));
    let identity=controller.initialize().map_err(|e|{println!("sdhci-fs: initialize {e:?}");Error::InvalidArgs})?;
    println!("sdhci-fs: identity cid={:02x?} csd={:02x?} blocks={} block_addressed={}",identity.cid,identity.csd,identity.blocks,identity.block_addressed);
    if identity.blocks!=BLOCKS{return Err(Error::InvalidArgs);}
    let scr=controller.allow_writes(&identity,0,BLOCKS).map_err(|e|{println!("sdhci-fs: permit {e:?}");Error::AccessDenied})?;
    println!("sdhci-fs: SCR={} no-extension-cache generation=1",hex(&scr));
    let mut service=sdhcid::service::Service::new(controller,required(b,"block")?,None,dross_rt::service::Service::from(b).start())?;
    service.serve()?;
    if service.controller.host().0.read32(reg::SIGNAL_ENABLE)!=0 || service.controller.host().0.read16(reg::CLOCK)!=0 || service.controller.host().0.read8(reg::POWER)!=0{return Err(Error::Busy);}
    device.config_write(4,2,saved&!4)?;
    if device.config_read(4,2)?&4!=0{return Err(Error::Busy);}
    println!("sdhci-fs: stopped PIO/noDMA/IRQoff/clockoff/poweroff/BMEoff PASS");
    Ok(())
}
fn close_reap(p:Handle,account:Handle,label:&str)->Result<()> {
    if sys::process_wait(p,sys::after_ms(5_000))?!=0{return Err(Error::Busy);}
    sys::close(p)?;
    let end=sys::after_ms(1_000);
    let charged=loop{let n=sys::account_info(account)?[0];if n==0 || sys::clock()>=end{break n;}sys::yield_now();};
    println!("sdhci-fs: {label} exit0/reaped account={charged}");
    if charged!=0{return Err(Error::Busy);}sys::close(account)?;Ok(())
}
fn owner(b:&Bootstrap)->Result<()> {
    image_hash(b,"self-image","module")?;
    image_hash(b,"fsd-image","fsd")?;
    image_hash(b,"filetest-image","filetest")?;
    let peer=required(b,"pci")?;let pci=Pci::with_timeout(peer,2_000);
    let infos=pci.list()?;
    let candidates:alloc::vec::Vec<_>=infos.iter().filter(|i|i.class>>8==0x0805).collect();
    if candidates.len()!=1{return Err(Error::NotFound);}
    let info=candidates[0];
    if info.vendor!=0x1b36 || info.device!=7 || info.class!=0x080501 || !valid_bar(info){return Err(Error::AccessDenied);}
    let bdf=info.bdf;
    let phase=b.value("phase").ok_or(Error::InvalidArgs)?;
    if !["write","verify"].contains(&phase){return Err(Error::InvalidArgs);}
    let (disk_for_fsd,disk_for_sd)=sys::channel_create()?;
    let (files_for_test,files_for_fsd)=sys::channel_create()?;
    let (fs_control,fs_service)=sys::channel_create()?;
    let account=sys::account_child(Handle(0),32<<20)?;
    let seed=Builder::default().handle("pci",sys::dup(peer,dross_rt::abi::rights::ALL)?)
        .value("role","check").value("bdf",&format!("{bdf}")).value("source",SOURCE).value("phase",b.value("phase").ok_or(Error::InvalidArgs)?)
        .value("module-sha",b.value("module-sha").ok_or(Error::InvalidArgs)?).handle("block",disk_for_sd);
    let p=dross_rt::bootstrap::spawn_in(account,required(b,"self-image")?,"sd-fs-block",seed,u64::MAX)?;
    let fs_account=sys::account_child(Handle(0),256<<20)?;
    let fs_seed=Builder::default().handle("block",disk_for_fsd).handle("files",files_for_fsd).handle("service",fs_service)
        .value("writable","1").value("files-root","/docs").value("epoch","1").value("uuid","ea51d279-682c-45ac-bc9f-e19915151515");
    let fs=dross_rt::bootstrap::spawn_in(fs_account,required(b,"fsd-image")?,"sd-fsd",fs_seed,u64::MAX)?;
    let test_account=sys::account_child(Handle(0),64<<20)?;
    let tester=dross_rt::bootstrap::spawn_in(test_account,required(b,"filetest-image")?,"sd-filetest",Builder::default().handle("files",files_for_test).value("phase",phase),u64::MAX)?;
    if sys::process_wait(tester,sys::after_ms(600_000))?!=0{return Err(Error::Busy);}
    close_reap(tester,test_account,"filetest")?;
    sys::channel_write(fs_control,&19u32.to_le_bytes(),&[])?;
    let mut status=[0;8];
    if sys::channel_read(fs_control,&mut status,&mut [],sys::after_ms(30_000))?!=(8,0) || i64::from_le_bytes(status)!=0{return Err(Error::Busy);}
    println!("sdhci-fs: explicit fsd unmount ACK0 phase={phase}");sys::close(fs_control)?;
    close_reap(fs,fs_account,"fsd")?;
    if sys::process_wait(p,sys::after_ms(5_000))?!=0{return Err(Error::Busy);}

    pci.release(bdf,p)?;
    let retained=sys::account_info(account)?[0];
    println!("sdhci-fs: child0 broker-release retained-process account={retained}");
    // Process owns its address-space root even after successful wait/release.
    // Drop our last process handle before requiring complete account teardown.
    sys::close(p)?;
    let until=sys::after_ms(1_000);
    let charged=loop {
        let n=sys::account_info(account)?[0];
        if n==0 || sys::clock()>=until {break n;}
        sys::yield_now();
    };
    println!("sdhci-fs: child0 broker-release process-closed account={charged}");
    if charged!=0{return Err(Error::Busy);}
    sys::close(account)?;
    println!("sdhci-fs: native fsd SD save/restart/release PASS source={SOURCE}");
    Ok(())
}
fn main(h:Handle)->i32 {
    let b=Bootstrap::read(h).expect("sdhci bootstrap");let _=sys::close(h);
    println!("sdhci-fs: source={SOURCE} role={} module={}",b.value("role").unwrap_or("owner"),b.value("module-sha").unwrap_or("missing"));
    let result=if b.value("source")!=Some(SOURCE) {Err(Error::InvalidArgs)}
        else if b.value("role")==Some("check"){child(&b)}else{owner(&b)};
    if let Err(error)=result {
        println!("sdhci-fs: FAILED {error:?}; HOLD owner until independent reset");
        let quiet=sys::notify_create().expect("hold notification");
        loop{let _=sys::notify_wait(quiet,sys::after_ms(1_000));}
    }
    0
}
