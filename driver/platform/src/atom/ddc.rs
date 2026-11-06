//! One read-only CTA extension request through the already preflighted ATOM
//! ProcessI2cChannelTransaction1.1 plan. DDC's byte offset is restored to zero
//! on every result; no display timing, encoder or AFMT commands are executed.
use super::{execute::{Hardware,Plan},invalid};
use crate::Result;
trait Channel {fn execute(&mut self,parameters:&mut[u32;16],scratch:&mut[u8])->Result<()>;}
struct AtomChannel<'a,'b,'c,H>{plan:&'a Plan<'b>,hardware:&'c mut H}
impl<H:Hardware> Channel for AtomChannel<'_,'_,'_,H>{
    fn execute(&mut self,parameters:&mut[u32;16],scratch:&mut[u8])->Result<()>{self.plan.execute_scratch(self.hardware,parameters,scratch).map(|_|())}
}
fn offset(channel:&mut impl Channel,line:u8,value:u8)->Result<()>{
    let mut args=[0;16];
    // Parameters: speed50kHz, register index=value, zero data bytes; WRITE
    // selects only the EDID pointer. Device address includes the R/W bit.
    args[0]=50|(value as u32)<<8;args[1]=1|(0xa0<<16)|(line as u32)<<24;
    channel.execute(&mut args,&mut[])?;
    if args[0]>>8&255!=1{return Err(invalid("DDC offset write status"));}Ok(())
}
fn read(channel:&mut impl Channel,line:u8)->Result<[u8;128]>{
    if line&0x80==0{return Err(invalid("hardware DDC line required"));}
    let result=(||{
        offset(channel,line,128)?;
        let mut args=[0;16];args[0]=50|(128<<8);args[1]=(128<<8)|(0xa0<<16)|(line as u32)<<24;
        let mut bytes=[0;128];channel.execute(&mut args,&mut bytes)?;
        if args[0]>>8&255!=1{return Err(invalid("DDC extension read status"));}
        if bytes.iter().fold(0u8,|sum,&v|sum.wrapping_add(v))!=0{return Err(invalid("DDC extension checksum"));}
        if bytes[0]!=2 || bytes[1]!=3{return Err(invalid("supported CTA extension revision required"));}
        Ok(bytes)
    })();
    offset(channel,line,0)?;
    result
}
/// Caller supplies the validated ProcessI2cChannelTransaction1.1 plan already
/// used for the base EDID and that connector's hardware I2C line. The bounded
/// interpreter retains its instruction/time budgets for every transaction.
pub fn read_cta_extension(plan:&Plan<'_>,hardware:&mut impl Hardware,line:u8)->Result<[u8;128]>{
    read(&mut AtomChannel{plan,hardware},line)
}
#[cfg(test)]
mod tests{
    use super::*;
    use alloc::vec::Vec;
    struct Mock{calls:Vec<([u32;16],usize)>,data:[u8;128],fail:usize}
    impl Channel for Mock{
        fn execute(&mut self,p:&mut[u32;16],scratch:&mut[u8])->Result<()>{
            self.calls.push((*p,scratch.len()));
            if self.calls.len()==self.fail{return Err(invalid("test transfer failure"));}
            if !scratch.is_empty(){scratch.copy_from_slice(&self.data);}
            p[0]=(p[0]&!0xff00)|0x100;Ok(())
        }
    }
    fn mock()->Mock{let mut data=[0;128];data[0]=2;data[1]=3;data[2]=4;data[3]=0x40;data[127]=0u8.wrapping_sub(2+3+4+0x40);Mock{calls:Vec::new(),data,fail:0}}
    #[test]
    fn explicit_block1_pointer_and_read_then_restore_zero(){
        let mut m=mock();assert_eq!(read(&mut m,0x91).unwrap(),m.data);assert_eq!(m.calls.len(),3);
        assert_eq!(m.calls[0].0[0],50|128<<8);assert_eq!(m.calls[0].0[1],1|0xa0<<16|0x91<<24);
        assert_eq!(m.calls[1].0[0],50|128<<8);assert_eq!(m.calls[1].0[1],128<<8|0xa0<<16|0x91<<24);assert_eq!(m.calls[1].1,128);
        assert_eq!(m.calls[2].0[0],50);assert_eq!(m.calls[2].1,0);
    }
    #[test]
    fn transfer_and_checksum_failures_still_restore_pointer(){
        for fail in [1,2]{let mut m=mock();m.fail=fail;assert!(read(&mut m,0x91).is_err());assert_eq!(m.calls.last().unwrap().0[0],50);}
        let mut m=mock();m.data[127]^=1;assert!(read(&mut m,0x91).is_err());assert_eq!(m.calls.len(),3);
        let mut m=mock();m.fail=3;assert!(read(&mut m,0x91).is_err());assert_eq!(m.calls.len(),3);
    }
    #[test]
    fn non_hardware_line_never_executes(){let mut m=mock();assert!(read(&mut m,0x11).is_err());assert!(m.calls.is_empty());}
}
