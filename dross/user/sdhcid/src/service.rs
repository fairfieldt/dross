//! Existing fsd block window/INFO/READ/WRITE/FLUSH/GENERATION contract.
//! One card generation is fixed for this service. Removal/error permanently
//! faults it; no replacement card can inherit a write permit or be rebound.
use crate::{Controller,Host,block::{self,View,WINDOW}};
use dross_rt::{Handle,Error,sys,println,abi::{rights,vm}};
pub struct Service<H:Host>{pub controller:Controller<H>,channel:Handle,memory:Handle,base:u64,view:View,shared:bool,generation:u64,faulted:bool}
impl<H:Host> Service<H>{
 pub fn new(controller:Controller<H>,channel:Handle,view:Option<(u64,u64)>,generation:u64)->Result<Self,Error>{
  if generation==0{return Err(Error::InvalidArgs);}
  let view=View::new(controller.blocks(),view).ok_or(Error::InvalidArgs)?;
  let memory=sys::mem_create(WINDOW as u64,0)?;
  let base=match sys::vm_map(memory,0,WINDOW as u64,0,vm::READ|vm::WRITE){Ok(x)=>x,Err(e)=>{let _=sys::close(memory);return Err(e)}};
  Ok(Self{controller,channel,memory,base,view,shared:false,generation,faulted:false})
 }
 pub fn serve(&mut self)->Result<(),Error>{
  loop{
   if !self.faulted && let Err(e)=self.controller.check(){self.faulted=true;println!("sdhci-service: generation={} fault={e:?}; no rebind",self.generation);}
   let mut req=[0;16];let mut handles=[Handle(0);4];
   let (n,nh)=match sys::channel_read(self.channel,&mut req,&mut handles,sys::after_ms(100)){
    Ok(x)=>x,Err(Error::TimedOut|Error::ShouldWait)=>continue,Err(Error::PeerClosed)=>break,Err(e)=>return Err(e)
   };
   for h in &handles[..nh]{let _=sys::close(*h);}
   if nh!=0{sys::channel_write(self.channel,&(-22i64).to_le_bytes(),&[])?;continue;}
   // A new run of the client (fsd after a crash): answer RESET after what came before it, and send the window again.
   if let Some(nonce)=dross_rt::protocol::block::reset_nonce(&req[..n]){self.shared=false;sys::channel_write(self.channel,&dross_rt::protocol::block::reset_reply(nonce),&[])?;continue;}
   if self.faulted{sys::channel_write(self.channel,&(-5i64).to_le_bytes(),&[])?;continue;}
   if n==1 && req[0]==0{
    let reply=block::info(self.view);
    if self.shared{sys::channel_write(self.channel,&reply,&[])?;}
    else{
     let copy=sys::dup(self.memory,rights::READ|rights::WRITE|rights::MAP|rights::TRANSFER)?;
     if let Err(e)=sys::channel_write(self.channel,&reply,&[copy]){let _=sys::close(copy);return Err(e)}self.shared=true;
    }
   }else if n==1 && req[0]==4{
    let mut reply=[0;16];reply[8..].copy_from_slice(&self.generation.to_le_bytes());sys::channel_write(self.channel,&reply,&[])?;
   }else{
    // CPU-only shared window: no DMA pin or physical address is handed out.
    let window=unsafe{core::slice::from_raw_parts_mut(self.base as *mut u8,WINDOW)};
    let code=block::request(&mut self.controller,self.view,window,&req[..n]);
    if code==-5{self.faulted=true;}
    sys::channel_write(self.channel,&code.to_le_bytes(),&[])?;
   }
  }
  if self.faulted{return Err(Error::Busy);}
  self.controller.stop().map_err(|_|Error::Busy)?;
  println!("sdhci-service: generation={} client-closed sync/stop PASS",self.generation);Ok(())
 }
}
impl<H:Host> Drop for Service<H>{fn drop(&mut self){let _=sys::vm_unmap(self.base,WINDOW as u64);let _=sys::close(self.memory);}}
