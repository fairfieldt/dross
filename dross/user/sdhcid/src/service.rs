//! fsd's block channel on the shared block server (dross_rt::protocol::block): the window, INFO, READ, WRITE, FLUSH,
//! GENERATION numbered with Service::generation, RESET, and ESTALE until INFO.
//! One card generation is fixed for this service. Removal/error permanently
//! faults it; no replacement card can inherit a write permit or be rebound.
use crate::{Controller,Host,block::{View,Viewed,WINDOW}};
use dross_rt::{Handle,Error,sys,println,protocol::block::{self,Geometry,Server,Window}};

/// The card seen through the view, failing everything with EIO once it has faulted.
struct Card<'a,H:Host>{controller:&'a mut Controller<H>,view:View,faulted:&'a mut bool}
impl<H:Host> Card<'_,H>{
 fn io(&mut self,f:impl FnOnce(&mut Viewed<'_,Controller<H>>)->i64)->i64{
  if *self.faulted{return -5;}
  let code=f(&mut Viewed{device:&mut *self.controller,view:self.view});
  if code==-5{*self.faulted=true;}
  code
 }
}
impl<H:Host> block::Device for Card<'_,H>{
 fn geometry(&mut self)->Result<Geometry,i64>{
  if *self.faulted{Err(-5)}else{Ok(Geometry{block_size:crate::block::BLOCK_SIZE as u32,blocks:self.view.blocks})}
 }
 fn read(&mut self,lba:u64,window:&mut [u8])->i64{self.io(|d|block::Device::read(d,lba,window))}
 fn write(&mut self,lba:u64,window:&[u8])->i64{self.io(|d|block::Device::write(d,lba,window))}
 fn flush(&mut self)->i64{self.io(|d|block::Device::flush(d))}
}

pub struct Service<H:Host>{pub controller:Controller<H>,channel:Handle,wake:Handle,server:Server,view:View,faulted:bool,
 /// init's stop request (a `service` line): the run ends as when fsd closes the channel, the card synced and stopped.
 stop:Option<Handle>}
impl<H:Host> Service<H>{
 /// `run` is the program's run (`Service::start`, from 1), which numbers GENERATION.
 pub fn new(controller:Controller<H>,channel:Handle,view:Option<(u64,u64)>,run:u64)->Result<Self,Error>{
  if run==0{return Err(Error::InvalidArgs);}
  let view=View::new(controller.blocks(),view).ok_or(Error::InvalidArgs)?;
  let wake=sys::notify_create()?;
  if let Err(e)=sys::channel_bind(channel,wake,1){let _=sys::close(wake);return Err(e);}
  // CPU-only shared window: no DMA pin or physical address is handed out.
  let window=match Window::new(WINDOW){Ok(w)=>w,Err(e)=>{let _=sys::close(wake);return Err(e)}};
  let server=Server::of_run(window,run,false);
  // After a crash: ESTALE unasked, for a client waiting on an answer the dead run never sent.
  let _=server.announce(channel);
  Ok(Self{controller,channel,wake,server,view,faulted:false,stop:None})
 }
 /// Ends `serve` when init asks this run to stop (`service/stop`), as when the client goes.
 pub fn with_stop(mut self,run:&dross_rt::service::Service)->Result<Self,Error>{
  if let Some(stop)=run.stop_channel(){sys::channel_bind(stop,self.wake,1)?;self.stop=Some(stop);}
  Ok(self)
 }
 fn stop_requested(&self)->bool{
  let Some(stop)=self.stop else{return false};
  let mut bytes=[0u8;8];
  matches!(sys::channel_read(stop,&mut bytes,&mut [],0),Ok((4,0)))
 }
 pub fn generation(&self)->u64{self.server.generation()}
 pub fn serve(&mut self)->Result<(),Error>{
  let generation=self.server.generation();
  loop{
   if self.stop_requested(){println!("sdhci-service: generation={generation:#x} stopping for init");break;}
   if !self.faulted && let Err(e)=self.controller.check(){self.faulted=true;println!("sdhci-service: generation={generation:#x} fault={e:?}; no rebind");}
   let mut card=Card{controller:&mut self.controller,view:self.view,faulted:&mut self.faulted};
   match self.server.answer_next(&mut card,self.channel){
    Ok(true)=>{}
    Ok(false)=>{let _=sys::notify_wait(self.wake,sys::after_ms(100));}
    Err(Error::PeerClosed)=>break,
    Err(e)=>return Err(e),
   }
  }
  if self.faulted{return Err(Error::Busy);}
  self.controller.stop().map_err(|_|Error::Busy)?;
  println!("sdhci-service: generation={generation:#x} client-closed sync/stop PASS");Ok(())
 }
}
impl<H:Host> Drop for Service<H>{fn drop(&mut self){
 let window=self.server.window();
 let _=sys::vm_unmap(window.bytes.as_ptr() as u64,window.bytes.len() as u64);let _=sys::close(window.memory);let _=sys::close(self.wake);
}}
