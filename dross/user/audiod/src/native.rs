//! HDA command engine hosted by an explicitly trusted coherent platform. PCI
//! ownership, BAR mapping and bus-master controls remain with the platform.
//! No IRQ is registered: codec responses and stream state are bounded polls.
use alloc::vec::Vec;
use crate::{corb::{self,runtime::{RingIo,read16,write16,write8}},hdmi};
use dross_rt::{pci::{DmaBuffer,DmaSpace,Mmio},sys,Error};
fn wait(deadline:u64,mut done:impl FnMut()->bool)->sys::Result<()> {
    while !done(){if sys::clock()>=deadline{return Err(Error::TimedOut);}sys::yield_now();}Ok(())
}
fn delay_us(us:u64){let end=sys::clock().saturating_add(us.saturating_mul(1000));while sys::clock()<end{sys::yield_now();}}
fn address(m:&Mmio,offset:usize,value:u64){m.write32(offset,value as u32);m.write32(offset+4,(value>>32)as u32);}
pub struct Controller {
    mmio:Mmio,dma:DmaSpace,rings:Option<DmaBuffer>,transport:corb::Corb,
    gcap:u16,codecs:u16,deadline:u64,stopped:bool,
}
#[derive(Debug)]
pub struct Codec {pub address:u8,pub report:hdmi::Report}
#[derive(Debug)]
pub struct Report {pub gcap:u16,pub version:(u8,u8),pub codec_mask:u16,pub codecs:Vec<Codec>}
struct CodecIo<'a>{host:&'a mut Controller,codec:u8}
impl hdmi::CodecIo for CodecIo<'_> {
    type Error=Error;
    fn verb(&mut self,node:u8,verb:u16,payload:u16)->sys::Result<u32>{self.host.verb(self.codec,node,verb,payload)}
}
impl Controller {
    /// # Safety
    /// The caller owns the HDA function exclusively with BME disabled. MMIO and
    /// explicit coherent DMA authority stay valid until stop completes. No
    /// IOMMU failure is allowed to fall back to this platform mode.
    pub unsafe fn new(mmio:Mmio,dma:DmaSpace)->Self {
        Self{mmio,dma,rings:None,transport:corb::Corb::default(),gcap:0,codecs:0,deadline:0,stopped:false}
    }
    /// The callback enables only this function's trusted bus mastering after
    /// the command buffers and controller addresses have been initialized.
    /// On any error the caller retains Self and must still invoke stop().
    pub fn probe(&mut self,enable:impl FnOnce()->sys::Result<()>)->sys::Result<Report> {
        if self.stopped || self.rings.is_some() || self.mmio.len()<0x100{return Err(Error::InvalidArgs);}
        self.deadline=sys::after_ms(5000);
        self.gcap=read16(&self.mmio,0);
        let streams=self.streams();
        if streams==0 || 0x80+streams*0x20>self.mmio.len(){return Err(Error::WrongType);}
        self.mmio.write32(0x20,0);write16(&self.mmio,0x0c,0);
        self.stop_engines()?;
        self.mmio.write32(8,self.mmio.read32(8)&!1);
        wait(sys::after_ms(100),||self.mmio.read32(8)&1==0)?;delay_us(100);
        self.mmio.write32(8,1);
        wait(sys::after_ms(100),||self.mmio.read32(8)&1!=0)?;delay_us(521);
        self.codecs=read16(&self.mmio,0x0e)&0x7fff;
        if self.codecs==0{return Err(Error::NotFound);}
        if self.mmio.read8(0x4e)&0x40==0 || self.mmio.read8(0x5e)&0x40==0{return Err(Error::WrongType);}
        let rings=self.dma.alloc(4096)?;
        let physical=rings.iova;
        self.rings=Some(rings);
        if self.gcap&1==0 && physical.checked_add(4096).is_none_or(|end|end>1<<32){return Err(Error::WrongType);}
        write8(&self.mmio,0x4e,2);write8(&self.mmio,0x5e,2);
        address(&self.mmio,0x40,physical);address(&self.mmio,0x50,physical+2048);
        write16(&self.mmio,0x4a,0x8000);
        wait(sys::after_ms(100),||read16(&self.mmio,0x4a)&0x8000!=0)?;
        write16(&self.mmio,0x4a,0);
        wait(sys::after_ms(100),||read16(&self.mmio,0x4a)&0x8000==0)?;
        write16(&self.mmio,0x48,0);write16(&self.mmio,0x58,0x8000);write16(&self.mmio,0x5a,1);
        write8(&self.mmio,0x4d,1);write8(&self.mmio,0x5d,5);
        enable()?;
        dross_rt::io::dma_release();
        write8(&self.mmio,0x5c,2); // RIRB DMA only; all interrupt enables stay off.
        write8(&self.mmio,0x4c,2);
        let mut codecs=Vec::new();
        for codec in 0..15 {
            if self.codecs&(1<<codec)==0{continue;}
            let report=hdmi::enumerate(&mut CodecIo{host:self,codec}).map_err(|e|match e {
                hdmi::Error::Transport(e)=>e,hdmi::Error::Malformed=>Error::InvalidArgs,hdmi::Error::NoAudioGroup=>Error::NotFound,
            })?;
            codecs.push(Codec{address:codec,report});
        }
        Ok(Report{gcap:self.gcap,version:(self.mmio.read8(3),self.mmio.read8(2)),codec_mask:self.codecs,codecs})
    }
    pub fn verb(&mut self,codec:u8,node:u8,verb:u16,payload:u16)->sys::Result<u32>{
        let rings=self.rings.as_ref().ok_or(Error::NotFound)?;
        let deadline=sys::after_ms(100).min(self.deadline);
        self.transport.execute(&mut RingIo{mmio:&self.mmio,rings},codec,node,verb,payload,deadline)
            .map_err(|e|match e {corb::Error::Invalid=>Error::InvalidArgs,corb::Error::Timeout=>Error::TimedOut,_=>Error::NoResources})
    }
    fn streams(&self)->usize {((self.gcap>>8&15)+(self.gcap>>12&15)+(self.gcap>>3&31))as usize}
    fn stop_engines(&self)->sys::Result<()> {
        self.mmio.write32(0x20,0);
        write8(&self.mmio,0x4c,0);write8(&self.mmio,0x5c,0);
        for stream in 0..self.streams(){let off=0x80+stream*0x20;write8(&self.mmio,off,self.mmio.read8(off)&!2);}
        wait(sys::after_ms(100),||self.mmio.read8(0x4c)&2==0 && self.mmio.read8(0x5c)&2==0
            && (0..self.streams()).all(|s|self.mmio.read8(0x80+s*0x20)&2==0))
    }
    /// Mask/stop every engine, assert global link reset and prove BME off before
    /// reclaiming any pinned buffer. The callback must verify config readback.
    /// Failure keeps kernel DMA pins intact; never reclaim on an unproven stop.
    pub fn stop(&mut self,disable:impl FnOnce()->sys::Result<()>)->sys::Result<()> {
        if self.stopped{return Ok(());}
        let valid=self.mmio.len()>=0x100 && 0x80+self.streams()*0x20<=self.mmio.len();
        let reset=if valid {
            let _=self.stop_engines();
            self.mmio.write32(8,self.mmio.read32(8)&!1);
            wait(sys::after_ms(100),||self.mmio.read32(8)&1==0)
        }else{Err(Error::InvalidArgs)};
        let disabled=disable();
        reset?;disabled?;
        self.mmio.write32(0x70,0);self.mmio.write32(0x74,0); // position DMA disabled.
        self.rings.take();
        unsafe{self.dma.reclaim_physical_quiescent()?;}
        self.stopped=true;Ok(())
    }
}
