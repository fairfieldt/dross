//! QEMU-only block owner for production Unix/fsd namespace tests. No physical controller.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::format;
use dross_rt::{Handle, Error, bootstrap::{Bootstrap, Builder}, pci::{Pci, Mmio}, println, sys};
use sdhcid::{Controller, Host, reg};
use sha2::{Digest,Sha256};
dross_rt::main!(main);

const SOURCE: &str = env!("DROSS_BUILD_SHA");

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
    let blocks=b.value_u64("blocks").filter(|n|*n>=65536).ok_or(Error::InvalidArgs)?;
    let pci=Pci::with_timeout(required(b,"pci")?,2_000);
    let bdf=expected(b)?;
    let info=pci.list()?.into_iter().find(|i|i.bdf==bdf).ok_or(Error::NotFound)?;
    // No physical controller, including Deck's1217:8621, can reach MMIO here.
    if info.bdf!=0x0020 || info.vendor!=0x1b36 || info.device!=0x0007 || info.class!=0x080501 || !valid_bar(&info) {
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
    let identity=controller.initialize().map_err(|e|{println!("sdhci-fs: initialize {e:?} at CMD{}",controller.last_command());Error::InvalidArgs})?;
    println!("sdhci-fs: identity cid={:02x?} csd={:02x?} blocks={} block_addressed={}",identity.cid,identity.csd,identity.blocks,identity.block_addressed);
    if identity.blocks!=blocks{return Err(Error::InvalidArgs);}
    let scr=controller.allow_writes(&identity,0,blocks).map_err(|e|{println!("sdhci-fs: permit {e:?}");Error::AccessDenied})?;
    println!("sdhci-fs: SCR={} no-extension-cache generation=1",hex(&scr));
    let run=dross_rt::service::Service::from(b);let mut service=sdhcid::service::Service::new(controller,required(b,"block")?,None,run.start())?.with_stop(&run)?;
    service.serve()?;
    if service.controller.host().0.read32(reg::SIGNAL_ENABLE)!=0 || service.controller.host().0.read16(reg::CLOCK)!=0 || service.controller.host().0.read8(reg::POWER)!=0{return Err(Error::Busy);}
    device.config_write(4,2,saved&!4)?;
    if device.config_read(4,2)?&4!=0{return Err(Error::Busy);}
    println!("sdhci-fs: stopped PIO/noDMA/IRQoff/clockoff/poweroff/BMEoff PASS");
    Ok(())
}
fn owner(b:&Bootstrap)->Result<()> {
    image_hash(b,"self-image","module")?;
    let peer=required(b,"pci")?;let pci=Pci::with_timeout(peer,2_000);
    let infos=pci.list()?;
    let cards:alloc::vec::Vec<_>=infos.iter().filter(|i|i.class>>8==0x0805).collect();
    if cards.len()!=1{return Err(Error::AccessDenied);}
    let info=cards[0];
    if info.bdf!=0x0020 || info.vendor!=0x1b36 || info.device!=0x0007 || info.class!=0x080501 || !valid_bar(info){return Err(Error::AccessDenied);}
    let blocks=b.value_u64("blocks").filter(|n|*n>=65536).ok_or(Error::InvalidArgs)?;
    let account=sys::account_child(Handle(0),32<<20)?;
    let seed=Builder::default().handle("pci",sys::dup(peer,dross_rt::abi::rights::ALL)?)
        .handle("block",required(b,"block")?).value("source",SOURCE).value("role","block")
        .value("bdf","32").value("blocks",&format!("{blocks}"));
    // Under an init `service` line, the run's stop channel and number go to the worker, which serves the card and stops it
    // when init asks (sdhcid::service::Service::with_stop).
    let run=dross_rt::service::Service::from(b);
    let seed=match run.stop_channel(){Some(stop)=>seed.handle("service/stop",sys::dup(stop,dross_rt::abi::rights::ALL)?).value("service-start",&format!("{}",run.start())),None=>seed};
    let child=dross_rt::bootstrap::spawn_in(account,required(b,"self-image")?,"qemu-sd-block",seed,u64::MAX)?;
    if sys::process_wait(child,dross_rt::FOREVER)?!=0{return Err(Error::Busy);}
    pci.release(0x0020,child)?;sys::close(child)?;
    let until=sys::after_ms(1_000);
    let charged=loop{let n=sys::account_info(account)?[0];if n==0 || sys::clock()>=until{break n;}sys::yield_now();};
    if charged!=0{
        // Under a service stop fsd still maps the block window this run made until it reaches the next run:
        // that memory, and only that, can remain charged.
        if !run.supervised(){return Err(Error::Busy);}
        println!("qemu-sd-server: {charged} bytes still charged at the service stop (the block window the client maps)");
    }sys::close(account)?;
    println!("qemu-sd-server: stopped/released/process-closed/account {charged} PASS source={SOURCE}");Ok(())
}
fn main(h:Handle)->i32 {
    let b=Bootstrap::read(h).expect("QEMU SD bootstrap");let _=sys::close(h);
    println!("qemu-sd-server: source={SOURCE} role={}",b.value("role").unwrap_or("owner"));
    let result=if b.value("source")!=Some(SOURCE){Err(Error::InvalidArgs)}
        else if b.value("role")==Some("block"){child(&b)}else{owner(&b)};
    if let Err(error)=result {
        println!("qemu-sd-server: FAILED {error:?}; retain owner");
        let quiet=sys::notify_create().expect("hold");loop{let _=sys::notify_wait(quiet,sys::after_ms(1_000));}
    }
    0
}
