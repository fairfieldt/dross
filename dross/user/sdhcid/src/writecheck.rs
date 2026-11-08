//! Owned QEMU-card write/sync/readback fixture. Real Deck O2 is always rejected.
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
const START:u64=2048;
const COUNT:u64=16;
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
fn module_hash(b:&Bootstrap)->Result<()> {
    let h=required(b,"self-image")?;let size=sys::mem_size(h)?;
    let bytes=b.value_u64("module-bytes").ok_or(Error::InvalidArgs)?;
    if !(4096..=8<<20).contains(&bytes) || bytes.next_multiple_of(4096)!=size{return Err(Error::InvalidArgs);}
    let base=sys::vm_map(h,0,size,0,dross_rt::abi::vm::READ)?;
    // SAFETY: live read-only module mapping checked above, retained until unmap.
    let data=unsafe{core::slice::from_raw_parts(base as *const u8,bytes as usize)};
    let hash=hex(&Sha256::digest(data));sys::vm_unmap(base,size)?;
    println!("sdhci-write: RAM module sha256={hash} bytes={bytes} mapped={size}");
    if b.value("module-sha")!=Some(hash.as_str()){return Err(Error::InvalidArgs);}Ok(())
}
fn pattern(lba:u64,i:usize)->u8 {
    let word=(lba as u32).wrapping_mul(0x9e3779b9)^(i as u32/4).wrapping_mul(0x85ebca6b)^0x695d12ad;
    (word>>((i%4)*8)) as u8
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
    println!("sdhci-write: inherited PCI command={saved:04x}");
    // Firmware may leave BME enabled. Own and disable it before any MMIO;
    // this PIO fixture never requests a DMA domain or enables BME.
    device.config_write(4,2,saved&!4)?;
    let quiescent=device.config_read(4,2)?;
    println!("sdhci-write: quiescent PCI command={quiescent:04x}");
    if quiescent&4!=0{return Err(Error::Busy);}
    device.disable_irqs()?;
    device.config_write(4,2,(saved|2|1<<10)&!4)?;
    let configured=device.config_read(4,2)?;
    println!("sdhci-write: configured PCI command={configured:04x}");
    if configured&6!=2{return Err(Error::Busy);}
    let bar=device.map_bar(0)?;
    if bar.len()!=0x100{return Err(Error::InvalidArgs);}
    println!("sdhci-write: controller bdf={bdf:04x} version={:04x} caps={:08x} BMEoff",bar.read16(reg::VERSION),bar.read32(reg::CAPABILITIES));
    let mut controller=Controller::new(Registers(bar));
    let identity=controller.initialize().map_err(|e|{println!("sdhci-write: initialize {e:?}");Error::InvalidArgs})?;
    println!("sdhci-write: identity cid={:02x?} csd={:02x?} blocks={} block_addressed={}",identity.cid,identity.csd,identity.blocks,identity.block_addressed);
    if identity.blocks!=BLOCKS{return Err(Error::InvalidArgs);}
    if phase=="write" {
        let scr=controller.allow_writes(&identity,START,COUNT).map_err(|e|{println!("sdhci-write: permit {e:?}");Error::AccessDenied})?;
        println!("sdhci-write: discovered SCR={} optional-cache-extensions=absent",hex(&scr));
        for lba in START..START+COUNT {
            let data=core::array::from_fn(|i|pattern(lba,i));
            controller.write_block(lba,&data).map_err(|e|{println!("sdhci-write: CMD24 lba={lba} {e:?}");Error::InvalidArgs})?;
        }
        controller.flush().map_err(|e|{println!("sdhci-write: sync {e:?}");Error::InvalidArgs})?;
        println!("sdhci-write: WRITE_SYNC start={START} count={COUNT} bytes={} PASS",COUNT*512);
    }
    for lba in START..START+COUNT {
        let mut data=[0u8;512];controller.read_block(lba,&mut data).map_err(|e|{println!("sdhci-write: read lba={lba} {e:?}");Error::InvalidArgs})?;
        if data.iter().enumerate().any(|(i,&v)|v!=pattern(lba,i)){return Err(Error::InvalidArgs);}
        println!("sdhci-write: READBACK phase={phase} lba={lba} bytes=512 sha256={} PASS",hex(&Sha256::digest(data)));
    }
    let mut byte=[0;512];
    if controller.read_block(BLOCKS,&mut byte)!=Err(sdhcid::Error::Bounds){return Err(Error::InvalidArgs);}
    controller.stop().map_err(|e|{println!("sdhci-write: stop {e:?}");Error::InvalidArgs})?;
    if controller.host().0.read32(reg::SIGNAL_ENABLE)!=0 || controller.host().0.read16(reg::CLOCK)!=0 || controller.host().0.read8(reg::POWER)!=0 {
        return Err(Error::Busy);
    }
    device.config_write(4,2,saved&!4)?;
    if device.config_read(4,2)?&4!=0{return Err(Error::Busy);}
    println!("sdhci-write: stopped PIO/noDMA/IRQoff/clockoff/poweroff/BMEoff PASS");
    Ok(())
}
fn owner(b:&Bootstrap)->Result<()> {
    module_hash(b)?;
    let peer=required(b,"pci")?;let pci=Pci::with_timeout(peer,2_000);
    let infos=pci.list()?;
    let candidates:alloc::vec::Vec<_>=infos.iter().filter(|i|i.class>>8==0x0805).collect();
    if candidates.len()!=1{return Err(Error::NotFound);}
    let info=candidates[0];
    if info.vendor!=0x1b36 || info.device!=7 || info.class!=0x080501 || !valid_bar(info){return Err(Error::AccessDenied);}
    let bdf=info.bdf;
    let account=sys::account_child(Handle(0),32<<20)?;
    let seed=Builder::default().handle("pci",sys::dup(peer,dross_rt::abi::rights::ALL)?)
        .value("role","check").value("bdf",&format!("{bdf}")).value("source",SOURCE).value("phase",b.value("phase").ok_or(Error::InvalidArgs)?)
        .value("module-sha",b.value("module-sha").ok_or(Error::InvalidArgs)?);
    let p=dross_rt::bootstrap::spawn_in(account,required(b,"self-image")?,"sd-write-child",seed,u64::MAX)?;
    if sys::process_wait(p,sys::after_ms(15_000))?!=0{return Err(Error::InvalidArgs);}
    pci.release(bdf,p)?;
    let retained=sys::account_info(account)?[0];
    println!("sdhci-write: child0 broker-release retained-process account={retained}");
    // Process owns its address-space root even after successful wait/release.
    // Drop our last process handle before requiring complete account teardown.
    sys::close(p)?;
    let until=sys::after_ms(1_000);
    let charged=loop {
        let n=sys::account_info(account)?[0];
        if n==0 || sys::clock()>=until {break n;}
        sys::yield_now();
    };
    println!("sdhci-write: child0 broker-release process-closed account={charged}");
    if charged!=0{return Err(Error::Busy);}
    sys::close(account)?;
    println!("sdhci-write: native PIO write/readback/release PASS source={SOURCE}");
    Ok(())
}
fn main(h:Handle)->i32 {
    let b=Bootstrap::read(h).expect("sdhci bootstrap");let _=sys::close(h);
    println!("sdhci-write: source={SOURCE} role={} module={}",b.value("role").unwrap_or("owner"),b.value("module-sha").unwrap_or("missing"));
    let result=if b.value("source")!=Some(SOURCE) {Err(Error::InvalidArgs)}
        else if b.value("role")==Some("check"){child(&b)}else{owner(&b)};
    if let Err(error)=result {
        println!("sdhci-write: FAILED {error:?}; HOLD owner until independent reset");
        let quiet=sys::notify_create().expect("hold notification");
        loop{let _=sys::notify_wait(quiet,sys::after_ms(1_000));}
    }
    0
}
