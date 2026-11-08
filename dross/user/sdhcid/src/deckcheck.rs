//! Private strict Deck/O2 read-only qualification; not a production block server.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::format;
use dross_rt::{Handle, Error, bootstrap::{Bootstrap, Builder}, pci::{Pci, Mmio}, println, sys};
use sdhcid::{Controller, Host, reg, o2};
use sha2::{Digest,Sha256};
dross_rt::main!(main);

const SOURCE: &str = env!("DROSS_BUILD_SHA");
const BLOCKS:u64=o2::BLOCKS;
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
    fn prepare_clock(&mut self)->sdhcid::Result<()>{o2::prepare_clock(self)}
}
fn required(b:&Bootstrap,name:&str)->Result<Handle>{b.handle(name).ok_or(Error::NotFound)}
fn expected(b:&Bootstrap)->Result<u16>{u16::try_from(b.value_u64("bdf").ok_or(Error::InvalidArgs)?).map_err(|_|Error::InvalidArgs)}
fn valid_info(i:&dross_rt::pci::Info)->bool {
    i.bdf==0x0200 && i.vendor==0x1217 && i.device==0x8621 && i.class==0x080501
        && i.bars[0].phys==0x80501000 && i.bars[0].size==0x1000 && i.bars[0].flags==0
        && i.bars[1].phys==0x80500000 && i.bars[1].size==0x800 && i.bars[1].flags==0
        && i.bars[2..].iter().all(|b|b.size==0)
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
    println!("sdhci-deck: RAM module sha256={hash} bytes={bytes} mapped={size}");
    if b.value("module-sha")!=Some(hash.as_str()){return Err(Error::InvalidArgs);}Ok(())
}
fn child(b:&Bootstrap)->Result<()> {
    let pci=Pci::with_timeout(required(b,"pci")?,2_000);
    let bdf=expected(b)?;
    let info=pci.list()?.into_iter().find(|i|i.bdf==bdf).ok_or(Error::NotFound)?;
    if !valid_info(&info) {
        return Err(Error::AccessDenied);
    }
    let device=pci.open(bdf)?;
    let revision=device.config_read(8,1)? as u8;let subsystem=device.config_read(0x2c,4)?;
    let bars=core::array::from_fn(|n|{let b=info.bars[n];(b.phys,b.size,b.flags)});
    if !o2::controller(bdf,info.vendor,info.device,info.class,revision,subsystem,&bars){return Err(Error::AccessDenied);}
    let mut cap=device.config_read(0x34,1)? as u16&!3;let mut pm=None;
    for _ in 0..48 {
        if cap==0{break;}if !(0x40..=0xfc).contains(&cap){return Err(Error::InvalidArgs);}
        let header=device.config_read(cap,2)?;
        if header&255==1{pm=Some(device.config_read(cap+4,2)?);break;}
        cap=((header>>8) as u16)&!3;
    }
    println!("sdhci-deck: PCI revision={revision:02x} subsystem={subsystem:08x} PMCSR={pm:?}");
    if pm.is_none_or(|v|v&3!=0){return Err(Error::Busy);}
    for (offset,width) in [(0xd3,1),(0x304,4),(0x324,4),(0x328,4),(0x350,4),(0x354,4),(0x3e4,4)] {
        println!("sdhci-deck: inherited cfg={offset:03x} width={width} value={:08x}",device.config_read(offset,width)?);
    }
    let pll=device.config_read(0x304,4)?;let source=device.config_read(0x354,4)?;
    let saved=device.config_read(4,2)?;
    println!("sdhci-deck: inherited PCI command={saved:04x}");
    // Firmware may leave BME enabled. Own and disable it before any MMIO;
    // this PIO fixture never requests a DMA domain or enables BME.
    device.config_write(4,2,saved&!4)?;
    let quiescent=device.config_read(4,2)?;
    println!("sdhci-deck: quiescent PCI command={quiescent:04x}");
    if quiescent&4!=0{return Err(Error::Busy);}
    device.disable_irqs()?;
    device.config_write(4,2,(saved|2|1<<10)&!4)?;
    let configured=device.config_read(4,2)?;
    println!("sdhci-deck: configured PCI command={configured:04x}");
    if configured&6!=2{return Err(Error::Busy);}
    let bar=device.map_bar(0)?;
    if bar.len()!=0x1000{return Err(Error::InvalidArgs);}
    println!("sdhci-deck: controller bdf={bdf:04x} version={:04x} caps={:08x} BMEoff",bar.read16(reg::VERSION),bar.read32(reg::CAPABILITIES));
    println!("sdhci-deck: inherited present={:08x} clock={:04x} control2={:04x} pllmmio={:08x}",bar.read32(reg::PRESENT),bar.read16(reg::CLOCK),bar.read16(reg::CONTROL2),bar.read32(o2::PLL));
    if !o2::clock_configuration(pll,source,bar.read32(reg::CAPABILITIES),bar.read16(reg::VERSION)){return Err(Error::InvalidArgs);}
    let mut controller=Controller::new(Registers(bar));
    let identity=controller.initialize().map_err(|e|{println!("sdhci-deck: initialize {e:?}");Error::InvalidArgs})?;
    println!("sdhci-deck: identity cid={:02x?} csd={:02x?} blocks={} block_addressed={}",identity.cid,identity.csd,identity.blocks,identity.block_addressed);
    if !o2::card(&identity){return Err(Error::InvalidArgs);}
    for lba in o2::LBAS {
        let mut data=[0u8;512];controller.read_block(lba,&mut data).map_err(|e|{println!("sdhci-deck: read lba={lba} {e:?}");Error::InvalidArgs})?;
        println!("sdhci-deck: READ lba={lba} bytes=512 sha256={}",hex(&Sha256::digest(data)));
    }
    let mut byte=[0;512];
    if controller.read_block(BLOCKS,&mut byte)!=Err(sdhcid::Error::Bounds){return Err(Error::InvalidArgs);}
    controller.stop().map_err(|e|{println!("sdhci-deck: stop {e:?}");Error::InvalidArgs})?;
    if controller.host().0.read32(reg::SIGNAL_ENABLE)!=0 || controller.host().0.read16(reg::CLOCK)!=0 || controller.host().0.read8(reg::POWER)!=0 {
        return Err(Error::Busy);
    }
    device.config_write(4,2,saved&!4)?;
    if device.config_read(4,2)?&4!=0{return Err(Error::Busy);}
    println!("sdhci-deck: stopped PIO/noDMA/IRQoff/clockoff/poweroff/BMEoff PASS");
    Ok(())
}
fn owner(b:&Bootstrap)->Result<()> {
    module_hash(b)?;
    let peer=required(b,"pci")?;let pci=Pci::with_timeout(peer,2_000);
    let infos=pci.list()?;
    let candidates:alloc::vec::Vec<_>=infos.iter().filter(|i|i.class>>8==0x0805).collect();
    if candidates.len()!=1{return Err(Error::NotFound);}
    let info=candidates[0];
    if !valid_info(info){return Err(Error::AccessDenied);}
    let bdf=info.bdf;
    let account=sys::account_child(Handle(0),32<<20)?;
    let seed=Builder::default().handle("pci",sys::dup(peer,dross_rt::abi::rights::ALL)?)
        .value("role","check").value("bdf",&format!("{bdf}")).value("source",SOURCE)
        .value("module-sha",b.value("module-sha").ok_or(Error::InvalidArgs)?);
    let p=dross_rt::bootstrap::spawn_in(account,required(b,"self-image")?,"sdhci-child",seed,u64::MAX)?;
    if sys::process_wait(p,sys::after_ms(15_000))?!=0{return Err(Error::InvalidArgs);}
    pci.release(bdf,p)?;
    let retained=sys::account_info(account)?[0];
    println!("sdhci-deck: child0 broker-release retained-process account={retained}");
    // Process owns its address-space root even after successful wait/release.
    // Drop our last process handle before requiring complete account teardown.
    sys::close(p)?;
    let until=sys::after_ms(1_000);
    let charged=loop {
        let n=sys::account_info(account)?[0];
        if n==0 || sys::clock()>=until {break n;}
        sys::yield_now();
    };
    println!("sdhci-deck: child0 broker-release process-closed account={charged}");
    if charged!=0{return Err(Error::Busy);}
    sys::close(account)?;
    println!("sdhci-deck: native PIO reads/release PASS source={SOURCE}");
    Ok(())
}
fn main(h:Handle)->i32 {
    let b=Bootstrap::read(h).expect("sdhci bootstrap");let _=sys::close(h);
    println!("sdhci-deck: source={SOURCE} role={} module={}",b.value("role").unwrap_or("owner"),b.value("module-sha").unwrap_or("missing"));
    let result=if b.value("source")!=Some(SOURCE) {Err(Error::InvalidArgs)}
        else if b.value("role")==Some("check"){child(&b)}else{owner(&b)};
    if let Err(error)=result {
        println!("sdhci-deck: FAILED {error:?}; HOLD owner until independent reset");
        let quiet=sys::notify_create().expect("hold notification");
        loop{let _=sys::notify_wait(quiet,sys::after_ms(1_000));}
    }
    0
}
