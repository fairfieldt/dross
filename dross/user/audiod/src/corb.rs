//! Shared polled HDA CORB/RIRB command state. One command is outstanding at a
//! time; an uncertain completion poisons the transport until controller reset.
//! Intel HDA 1.0a sections 3.3.21–3.3.32 and 7.3.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error { Invalid, Failed, Timeout, Overrun }
pub trait Io {
    fn clock(&self) -> u64;
    fn yield_now(&mut self);
    fn rirb_status(&self) -> u8;
    fn rirb_pointer(&self) -> u16;
    fn corb_submit(&mut self, pointer: u16, command: u32);
    fn rirb_entry(&mut self, pointer: u16) -> (u32, u32);
    fn acknowledge(&mut self);
}
#[derive(Default)]
pub struct Corb { write: u16, read: u16, failed: bool }
impl Corb {
    pub fn failed(&self) -> bool { self.failed }
    pub fn positions(&self) -> (u16, u16) { (self.write, self.read) }
    pub fn encode(codec: u8, node: u8, verb: u16, payload: u16) -> Result<u32, Error> {
        if codec >= 15 || verb > 0xfff || (payload > 255 && !(verb <= 0x700 && verb & 255 == 0)) { return Err(Error::Invalid); }
        Ok((codec as u32) << 28 | (node as u32) << 20 | (verb as u32) << 8 | payload as u32)
    }
    pub fn execute(&mut self, io: &mut impl Io, codec: u8, node: u8, verb: u16, payload: u16, deadline: u64) -> Result<u32, Error> {
        if self.failed { return Err(Error::Failed); }
        let command = Self::encode(codec,node,verb,payload)?;
        if io.clock() >= deadline { return Err(Error::Timeout); }
        self.write = (self.write + 1) & 255;
        io.corb_submit(self.write,command);
        loop {
            if io.rirb_status() & 4 != 0 { self.failed=true; return Err(Error::Overrun); }
            let pointer = io.rirb_pointer() & 255;
            while self.read != pointer {
                self.read = (self.read + 1) & 255;
                let (value,extension) = io.rirb_entry(self.read);
                if extension & 0x10 == 0 && extension & 15 == codec as u32 {
                    io.acknowledge(); return Ok(value);
                }
            }
            if io.clock() >= deadline { self.failed=true; return Err(Error::Timeout); }
            io.yield_now();
        }
    }
}

#[cfg(feature="native")]
pub mod runtime {
    use super::Io;
    use dross_rt::{pci::{DmaBuffer,Mmio},sys};
    pub struct RingIo<'a> { pub mmio: &'a Mmio, pub rings: &'a DmaBuffer }
    impl Io for RingIo<'_> {
        fn clock(&self)->u64 {sys::clock()}
        fn yield_now(&mut self){sys::yield_now();}
        fn rirb_status(&self)->u8 {self.mmio.read8(0x5d)}
        fn rirb_pointer(&self)->u16 {read16(self.mmio,0x58)}
        fn corb_submit(&mut self,pointer:u16,command:u32){
            self.rings.write32(pointer as usize*4,command);
            dross_rt::io::dma_release();write16(self.mmio,0x48,pointer);
        }
        fn rirb_entry(&mut self,pointer:u16)->(u32,u32){
            dross_rt::io::dma_acquire();let at=2048+pointer as usize*8;
            (self.rings.read32(at),self.rings.read32(at+4))
        }
        fn acknowledge(&mut self){write8(self.mmio,0x5d,1);}
    }
    pub fn read16(m:&Mmio,off:usize)->u16 {
        assert!(off%2==0 && off.checked_add(2).is_some_and(|end|end<=m.len()));
        dross_rt::io::device_fence();let value=unsafe{m.as_ptr().add(off).cast::<u16>().read_volatile()};dross_rt::io::device_fence();value
    }
    pub fn write16(m:&Mmio,off:usize,value:u16){
        assert!(off%2==0 && off.checked_add(2).is_some_and(|end|end<=m.len()));
        dross_rt::io::device_fence();unsafe{m.as_ptr().add(off).cast::<u16>().write_volatile(value)};dross_rt::io::device_fence();
    }
    pub fn write8(m:&Mmio,off:usize,value:u8){
        assert!(off<m.len());dross_rt::io::device_fence();unsafe{m.as_ptr().add(off).write_volatile(value)};dross_rt::io::device_fence();
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;
    #[derive(Default)]
    struct Mock { now:u64, entries:Vec<(u32,u32)>, submitted:Vec<(u16,u32)>, overrun:bool, acknowledgements:usize }
    impl Io for Mock {
        fn clock(&self)->u64 {self.now}
        fn yield_now(&mut self){self.now+=1;}
        fn rirb_status(&self)->u8 {if self.overrun{4}else{0}}
        fn rirb_pointer(&self)->u16 {self.entries.len() as u16}
        fn corb_submit(&mut self,p:u16,c:u32){self.submitted.push((p,c));}
        fn rirb_entry(&mut self,p:u16)->(u32,u32){self.entries[p as usize-1]}
        fn acknowledge(&mut self){self.acknowledgements+=1;}
    }
    #[test]
    fn response_filters_unsolicited_and_other_codecs(){
        let mut c=Corb::default();let mut io=Mock{entries:std::vec![(1,0x10),(2,2),(0x1002aa01,0)],..Mock::default()};
        assert_eq!(c.execute(&mut io,0,0,0xf00,0,100),Ok(0x1002aa01));
        assert_eq!(io.submitted,[(1,0x000f0000)]);assert_eq!(io.acknowledgements,1);
    }
    #[test]
    fn submitted_timeout_and_overrun_poison_before_later_dma(){
        for overrun in [false,true] {
            let mut c=Corb::default();let mut io=Mock{overrun,..Mock::default()};
            assert_eq!(c.execute(&mut io,0,0,0xf00,0,10),Err(if overrun{Error::Overrun}else{Error::Timeout}));
            assert!(c.failed());assert_eq!(io.submitted.len(),1);
            assert_eq!(c.execute(&mut io,0,0,0xf00,0,100),Err(Error::Failed));assert_eq!(io.submitted.len(),1);
        }
    }
    #[test]
    fn expired_and_invalid_requests_never_submit_or_poison(){
        let mut c=Corb::default();let mut io=Mock::default();
        assert_eq!(c.execute(&mut io,0,0,0xf00,0,0),Err(Error::Timeout));
        assert_eq!(c.execute(&mut io,15,0,0xf00,0,10),Err(Error::Invalid));
        assert!(io.submitted.is_empty());assert!(!c.failed());
        assert_eq!(Corb::encode(0,2,0x200,0x4011),Ok(0x00224011));
        assert_eq!(Corb::encode(0,2,0xf00,0x100),Err(Error::Invalid));
    }
    #[test]
    fn producer_pointer_wraps_with_one_completed_command_at_a_time(){
        let mut c=Corb{write:255,read:0,failed:false};let mut io=Mock{entries:std::vec![(5,0)],..Mock::default()};
        assert_eq!(c.execute(&mut io,0,0,0xf00,0,100),Ok(5));assert_eq!(io.submitted[0].0,0);
    }
}
