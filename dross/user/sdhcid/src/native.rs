//! Strict O2 owner used by qualification and the SD data service.
use dross_rt::{Error,pci::{Pci,Mmio,Device},sys,println};
use crate::{Controller,Host,reg,o2,layout,block::View};
type Result<T>=core::result::Result<T,Error>;
pub struct Registers(pub Mmio);
impl Host for Registers {
    fn read8(&mut self, r: usize)->u8{self.0.read8(r)}
    fn read16(&mut self, r: usize)->u16{self.0.read16(r)}
    fn read32(&mut self, r: usize)->u32{self.0.read32(r)}
    fn write8(&mut self, r: usize,v:u8){self.0.write8(r,v)}
    fn write16(&mut self, r: usize,v:u16){self.0.write16(r,v)}
    fn write32(&mut self, r: usize,v:u32){self.0.write32(r,v)}
    fn now_ms(&self)->u64{sys::clock()/1_000_000}
    fn pause(&mut self){sys::yield_now();}
    fn prepare_clock(&mut self)->crate::Result<()>{o2::prepare_clock(self)}
}
pub fn valid_info(i:&dross_rt::pci::Info)->bool {
    i.bdf==0x0200 && i.vendor==0x1217 && i.device==0x8621 && i.class==0x080501
        && i.bars[0].phys==0x80501000 && i.bars[0].size==0x1000 && i.bars[0].flags==0
        && i.bars[1].phys==0x80500000 && i.bars[1].size==0x800 && i.bars[1].flags==0
        && i.bars[2..].iter().all(|b|b.size==0)
}
pub struct O2 { pub controller:Controller<Registers>,pub device:Device,pub saved:u32,pub identity:crate::Identity }
impl O2 {
 pub fn open(pci:&Pci,bdf:u16)->Result<Self>{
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
    println!("sdhci-o2: PCI revision={revision:02x} subsystem={subsystem:08x} PMCSR={pm:?}");
    if pm.is_none_or(|v|v&3!=0){return Err(Error::Busy);}
    for (offset,width) in [(0xd3,1),(0x304,4),(0x324,4),(0x328,4),(0x350,4),(0x354,4),(0x3e4,4)] {
        println!("sdhci-o2: inherited cfg={offset:03x} width={width} value={:08x}",device.config_read(offset,width)?);
    }
    let pll=device.config_read(0x304,4)?;let source=device.config_read(0x354,4)?;
    let saved=device.config_read(4,2)?;
    println!("sdhci-o2: inherited PCI command={saved:04x}");
    // Firmware may leave BME enabled. Own and disable it before any MMIO;
    // this PIO fixture never requests a DMA domain or enables BME.
    device.config_write(4,2,saved&!4)?;
    let quiescent=device.config_read(4,2)?;
    println!("sdhci-o2: quiescent PCI command={quiescent:04x}");
    if quiescent&4!=0{return Err(Error::Busy);}
    device.disable_irqs()?;
    device.config_write(4,2,(saved|2|1<<10)&!4)?;
    let configured=device.config_read(4,2)?;
    println!("sdhci-o2: configured PCI command={configured:04x}");
    if configured&6!=2{return Err(Error::Busy);}
    let bar=device.map_bar(0)?;
    if bar.len()!=0x1000{return Err(Error::InvalidArgs);}
    println!("sdhci-o2: controller bdf={bdf:04x} version={:04x} caps={:08x} BMEoff",bar.read16(reg::VERSION),bar.read32(reg::CAPABILITIES));
    println!("sdhci-o2: inherited present={:08x} clock={:04x} control2={:04x} pllmmio={:08x}",bar.read32(reg::PRESENT),bar.read16(reg::CLOCK),bar.read16(reg::CONTROL2),bar.read32(o2::PLL));
    if !o2::clock_configuration(pll,source,bar.read32(reg::CAPABILITIES),bar.read16(reg::VERSION)){return Err(Error::InvalidArgs);}
    let mut controller=Controller::new(Registers(bar));
    let identity=controller.initialize().map_err(|e|{println!("sdhci-o2: initialize {e:?} at CMD{}",controller.last_command());Error::InvalidArgs})?;
    println!("sdhci-o2: identity cid={:02x?} csd={:02x?} blocks={} block_addressed={}",identity.cid,identity.csd,identity.blocks,identity.block_addressed);
    if !o2::card(&identity){return Err(Error::InvalidArgs);}
    Ok(Self{controller,device,saved,identity})
 }
 pub fn data_view(&mut self)->Result<View>{
  let mut m=[0;512];let mut p=[0;512];let mut b=[0;512];
  let mut table=alloc::vec![0;16384];let mut back=alloc::vec![0;16384];
  self.controller.read_block(0,&mut m).map_err(|_|Error::Busy)?;
  self.controller.read_block(1,&mut p).map_err(|_|Error::Busy)?;
  self.controller.read_range(2,&mut table).map_err(|_|Error::Busy)?;
  self.controller.read_block(o2::BLOCKS-1,&mut b).map_err(|_|Error::Busy)?;
  self.controller.read_range(o2::BLOCKS-33,&mut back).map_err(|_|Error::Busy)?;
  let view=layout::validate(&m,&p,&table,&b,&back,self.controller.blocks()).map_err(|_|Error::AccessDenied)?;
  let mut superblock=[0;512];
  self.controller.read_block(view.start+2,&mut superblock).map_err(|_|Error::Busy)?;
  if superblock[56..58]!=[0x53,0xef] || superblock[104..120]!=[0xea,0x51,0xd2,0x79,0x68,0x2c,0x45,0xac,0xbc,0x9f,0xe1,0x99,0x15,0x15,0x15,0x15]{return Err(Error::AccessDenied);}
  println!("sdhci-o2: exact mirrored GPT data start={} blocks={} PASS",view.start,view.blocks);Ok(view)
 }
 pub fn stop(&mut self)->Result<()>{
    self.controller.stop().map_err(|e|{println!("sdhci-o2: stop {e:?}");Error::InvalidArgs})?;
    if self.controller.host().0.read32(reg::SIGNAL_ENABLE)!=0 || self.controller.host().0.read16(reg::CLOCK)!=0 || self.controller.host().0.read8(reg::POWER)!=0 {
        return Err(Error::Busy);
    }
    self.device.config_write(4,2,self.saved&!4)?;
    if self.device.config_read(4,2)?&4!=0{return Err(Error::Busy);}
    println!("sdhci-o2: stopped PIO/noDMA/IRQoff/clockoff/poweroff/BMEoff PASS");
    Ok(())
 }
}
