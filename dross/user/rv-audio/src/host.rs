//! FU740 platform ownership for Cedar HDMI HDA function 0701. Shares only the
//! config broker with GPU/USB; there is no MSI programming or IRQ registration.
use alloc::{format,vec::Vec};
use audiod::native::{Controller,Report};
use dross_abi::vm;
use dross_rt::{bootstrap::Bootstrap,pci::{DmaSpace,Mmio},sys,Error,Handle};
use rv_gpu::PciBroker;
const BDF:u16=0x0701;
struct Mapping{memory:Handle,base:u64,len:u64}
impl Mapping{
    fn new(resource:Handle,physical:u64,len:u64)->sys::Result<Self>{
        let memory=sys::mem_physical(resource,physical,len)?;
        let base=match sys::vm_map(memory,0,len,0,vm::READ|vm::WRITE){Ok(v)=>v,Err(e)=>{let _=sys::close(memory);return Err(e);}};
        Ok(Self{memory,base,len})
    }
}
impl Drop for Mapping{fn drop(&mut self){let _=sys::vm_unmap(self.base,self.len);let _=sys::close(self.memory);}}
struct Function{broker:PciBroker,command:u16,bridges:Vec<(u16,u16)>,device_control:Option<(u16,u16)>,bar:Option<(u32,u32)>}
impl Function{
    fn enable(&self)->sys::Result<()>{
        let mut host=self.broker.lock();
        for &(bdf,command)in &self.bridges{host.write16(bdf,4,command|6).map_err(|_|Error::NoResources)?;}
        host.write16(BDF,4,self.command|6|0x400).map_err(|_|Error::NoResources)?;
        if host.read32(BDF,4).map_err(|_|Error::NoResources)?&4==0{return Err(Error::NoResources);}Ok(())
    }
    fn disable(&self)->sys::Result<()>{
        let mut host=self.broker.lock();host.write16(BDF,4,(self.command|0x400)&!4).map_err(|_|Error::NoResources)?;
        if host.read32(BDF,4).map_err(|_|Error::NoResources)?&4!=0{return Err(Error::NoResources);}Ok(())
    }
}
impl Drop for Function{
    fn drop(&mut self){
        let _=self.disable();let mut host=self.broker.lock();
        let _=host.write16(BDF,4,(self.command|0x400)&!6);
        if let Some((low,high))=self.bar {let _=host.write32(BDF,0x10,low);if low&6==4{let _=host.write32(BDF,0x14,high);}}
        if let Some((offset,old))=self.device_control{let _=host.write16(BDF,offset,old);}
        let _=host.write16(BDF,4,(self.command|0x400)&!4);
        for &(bdf,command)in &self.bridges{let _=host.write16(bdf,4,command);}
    }
}
pub struct AudioHost{controller:Option<Controller>,function:Function,_mapping:Mapping}
fn pair(boot:&Bootstrap,key:&str)->sys::Result<(u64,u64)>{
    let mut fields=boot.value(key).ok_or(Error::NotFound)?.split_whitespace();
    let parse=|v:Option<&str>|u64::from_str_radix(v.and_then(|v|v.strip_prefix("0x")).ok_or(Error::InvalidArgs)?,16).map_err(|_|Error::InvalidArgs);
    let a=parse(fields.next())?;let b=parse(fields.next())?;if fields.next().is_some(){return Err(Error::InvalidArgs);}Ok((a,b))
}
impl AudioHost{
    /// Audio must stop before GPU teardown restores shared bridge commands.
    pub fn claim(boot:&Bootstrap,broker:PciBroker)->sys::Result<Self>{
        let authority=boot.handle("resource/dma-physical").ok_or(Error::NotFound)?;
        let mut host=broker.lock();
        if host.read32(BDF,0).map_err(|_|Error::NoResources)?!=0xaa681002
            || host.read32(BDF,8).map_err(|_|Error::NoResources)?>>8!=0x040300{return Err(Error::NotFound);}
        let command=host.read32(BDF,4).map_err(|_|Error::NoResources)?as u16;
        let mut bridges=Vec::new();let mut buses=[false;256];buses[0]=true;
        for bus in 0..256u16{
            if !buses[bus as usize]{continue;}
            for device in 0..32u16{for function in 0..8u16{
                let bdf=bus<<8|device<<3|function;let id=host.read32(bdf,0).map_err(|_|Error::NoResources)?;
                if id&65535==65535{if function==0{break;}else{continue;}}
                if host.read32(bdf,8).map_err(|_|Error::NoResources)?>>16==0x0604{
                    let route=host.read32(bdf,0x18).map_err(|_|Error::NoResources)?;
                    let secondary=(route>>8&255)as u16;let subordinate=(route>>16&255)as u16;
                    if secondary>bus && secondary<=subordinate{buses[secondary as usize]=true;
                        if secondary<=BDF>>8 && BDF>>8<=subordinate{bridges.push((bdf,host.read32(bdf,4).map_err(|_|Error::NoResources)?as u16));}
                    }
                }
                if function==0 && host.read32(bdf,12).map_err(|_|Error::NoResources)?&0x800000==0{break;}
            }}
        }
        drop(host);
        let mut owner=Function{broker,command,bridges,device_control:None,bar:None};
        let mut host=owner.broker.lock();
        host.write16(BDF,4,(command|0x400)&!6).map_err(|_|Error::NoResources)?;
        let low=host.read32(BDF,0x10).map_err(|_|Error::NoResources)?;let wide=low&6==4;
        let high=if wide{host.read32(BDF,0x14).map_err(|_|Error::NoResources)?}else{0};
        if low&1!=0 || !matches!(low&6,0|4){return Err(Error::WrongType);}
        owner.bar=Some((low,high));
        host.write32(BDF,0x10,u32::MAX).map_err(|_|Error::NoResources)?;
        let mask=(||{
            if wide{host.write32(BDF,0x14,u32::MAX).map_err(|_|Error::NoResources)?;}
            let lo=host.read32(BDF,0x10).map_err(|_|Error::NoResources)?;
            let hi=if wide{host.read32(BDF,0x14).map_err(|_|Error::NoResources)?}else{0};Ok((lo,hi))
        })();
        // Restore the assigned BAR on every sizing result before MMIO decoding.
        let restored=host.write32(BDF,0x10,low).and_then(|_|if wide{host.write32(BDF,0x14,high)}else{Ok(())}).map_err(|_|Error::NoResources);
        restored?;let(mask_low,mask_high)=mask?;
        let(bus,len)=crate::bar(low,high,mask_low,mask_high).map_err(|_|Error::InvalidArgs)?;
        // AA68 is a snooped ATI HDMI controller, not a non-snoop variant. Clear
        // PCIe Device Control No Snoop Enable while it owns coherent DMA.
        let mut cap=host.read32(BDF,0x34).map_err(|_|Error::NoResources)?as u16&0xfc;
        for _ in 0..48{
            if cap<0x40{break;}let header=host.read32(BDF,cap).map_err(|_|Error::NoResources)?;
            if header&255==0x10{
                let old=host.read32(BDF,cap+8).map_err(|_|Error::NoResources)?as u16;owner.device_control=Some((cap+8,old));
                host.write16(BDF,cap+8,old&!0x800).map_err(|_|Error::NoResources)?;
                if host.read32(BDF,cap+8).map_err(|_|Error::NoResources)?&0x800!=0{return Err(Error::NoResources);}break;
            }
            cap=(header>>8)as u16&0xfc;
        }
        host.write16(BDF,4,(command|2|0x400)&!4).map_err(|_|Error::NoResources)?;drop(host);
        let mut translated=None;
        for i in 0..boot.value_u64("windows").ok_or(Error::NotFound)?{
            let key=format!("window/{i}");let(cpu,size)=pair(boot,&key)?;
            let pci=boot.value_u64(&format!("bus-window/{i}")).ok_or(Error::NotFound)?;
            if let Some(physical)=pcid::designware::translate(pci,cpu,size,bus,len){translated=Some((physical,boot.handle(&format!("resource/{key}")).ok_or(Error::NotFound)?));break;}
        }
        let(physical,resource)=translated.ok_or(Error::OutOfRange)?;
        let mapping=Mapping::new(resource,physical,len)?;
        let view=unsafe{Mmio::from_mapping(mapping.memory,mapping.base,len as usize)};
        let dma=unsafe{DmaSpace::trusted_physical(authority)};
        let controller=unsafe{Controller::new(view,dma)};
        Ok(Self{controller:Some(controller),function:owner,_mapping:mapping})
    }
    pub fn probe(&mut self)->sys::Result<Report>{let function=&self.function;self.controller.as_mut().ok_or(Error::NotFound)?.probe(||function.enable())}
    /// # Safety
    /// Matching GPU display AFMT is active for the validated sink and remains
    /// owned until HDA stops. This forwards the audiod native PCM contract.
    pub unsafe fn prepare_pcm(&mut self,codec:u8,group:&audiod::hdmi::Group,route:&audiod::hdmi::Route,sink:&audiod::hdmi::Sink,data:&[u8],deadline:u64)->sys::Result<u32>{
        unsafe{self.controller.as_mut().ok_or(Error::NotFound)?.prepare_pcm(codec,group,route,sink,data,deadline)}
    }
    /// # Safety
    /// Display ownership and AFMT state still satisfy prepare_pcm's contract.
    pub unsafe fn play_prepared(&mut self,deadline:u64)->sys::Result<u32>{unsafe{self.controller.as_mut().ok_or(Error::NotFound)?.play_prepared(deadline)}}
    /// # Safety
    /// Display ownership and AFMT state still satisfy prepare_pcm's contract.
    pub unsafe fn play_observed(&mut self,deadline:u64,observe:impl FnMut(u64,u32,u8))->sys::Result<u32>{unsafe{self.controller.as_mut().ok_or(Error::NotFound)?.play_observed(deadline,observe)}}
    pub fn stop(mut self)->sys::Result<()>{self.stop_inner()}
    fn stop_inner(&mut self)->sys::Result<()>{
        if let Some(mut controller)=self.controller.take(){let function=&self.function;controller.stop(||function.disable())}else{Ok(())}
    }
}
impl Drop for AudioHost{fn drop(&mut self){let _=self.stop_inner();}}
