// SPDX-License-Identifier: GPL-2.0-or-later
//! Preallocated fault custody and short serialized DART commits. No Engine Gate.
use crate::board::{aic_bindings::Scope,irqsave::IrqMutex};
use dross_abi::Error;
const REGISTERS:[u16;10]=[0x100,0x104,0x170,0x174,0xc00,0x1000,0x1400,0x200,0x208,0x80];
pub trait Io:Send{
 fn now(&mut self)->u64;
 fn power(&mut self,index:usize)->Result<u32,Error>;
 fn port(&mut self,offset:u16)->Result<u32,Error>;
 fn dart(&mut self,offset:u16)->Result<u32,Error>;
 fn store(&mut self,offset:u16,value:u32)->Result<(),Error>;
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]pub enum Capture{Early,Partial,Complete,Unsafe,ReadError,Changed}
#[derive(Clone,Copy,Debug)]pub struct Evidence{
 pub source:u32,pub event_ns:u64,pub sampled_ns:u64,pub finished_ns:u64,pub capture:Capture,
 pub valid:u16,pub raw:[u32;10],pub first_guard:[u32;6],pub last_guard:[u32;6],
}
struct State<I>{io:I,qualified:bool,touched:bool,closed:bool,event:Option<Evidence>,loss_ns:Option<u64>,block_attempted:u8,block_finished:u8}
pub struct Fault<I>{state:IrqMutex<State<I>>,scope:&'static Scope}
impl<I:Io>Fault<I>{
 pub fn new(io:I,scope:&'static Scope)->Self{Self{state:IrqMutex::new(State{io,qualified:false,touched:false,closed:false,event:None,loss_ns:None,block_attempted:0,block_finished:0}),scope}}
 pub fn closed(&self)->bool{self.state.lock().closed}
 /// At most6 fixed guard loads + one control store/fences under this Gate.
 /// No allocation, Process lookup, table scan, logging, flush or Engine lock.
 pub fn commit(&self,offset:u16,value:u32)->Result<(),Error>{
  if !matches!(offset,0x80|0xc00|0xc20|0x1000|0x1400){return Err(Error::AccessDenied)}
  let mut s=self.state.lock();if s.closed||self.scope.poisoned(){return Err(Error::AccessDenied)}
  Self::safe(&mut s.io)?;s.touched=true;s.io.store(offset,value)
 }
 /// Caller has completed the entire source/function/SID qualification. This
 /// last fixed safe-MMIO check precedes AIC arming under its separate Gate.
 pub fn qualify(&self)->Result<(),Error>{
  let mut s=self.state.lock();if s.closed||self.scope.poisoned(){return Err(Error::AccessDenied)}
  Self::safe(&mut s.io)?;if s.io.dart(0x104)?!=0{return Err(Error::Busy)}
  Self::safe(&mut s.io)?;if s.io.dart(0x100)?&(1<<31)!=0{return Err(Error::Busy)}
  Self::safe(&mut s.io)?;s.qualified=true;Ok(())
 }
 fn safe(io:&mut I)->Result<[u32;6],Error>{
  let mut raw=[0;6];for(i,word)in raw[..4].iter_mut().enumerate(){*word=io.power(i)?;if *word&255!=255||*word&((1<<31)|(1<<28)|(1<<11)|(1<<10))!=0{return Err(Error::Busy)}}
  for(i,offset)in[0x800,0x804].into_iter().enumerate(){raw[4+i]=io.port(offset)?;if raw[4+i]==u32::MAX||raw[4+i]&1==0{return Err(Error::Busy)}}Ok(raw)
 }
 fn block(s:&mut State<I>){
  if !(s.qualified||s.touched)||s.block_attempted!=0{return}
  for(i,(offset,value))in[(0xc20,1),(0x1000,0)].into_iter().enumerate(){
   if Self::safe(&mut s.io).is_err(){return}s.block_attempted|=1<<i;
   if s.io.store(offset,value).is_err(){return}s.block_finished|=1<<i;
  }
 }
 /// IRQ scope must already be poisoned/masked under BINDINGS. Closing here is
 /// the DART linearization point: no normal root/enable commit can follow it.
 pub fn owner_lost(&self){let mut s=self.state.lock();if s.closed{return}s.closed=true;let now=s.io.now();s.loss_ns=Some(now);Self::block(&mut s)}
 pub fn event(&self,source:u32,event_ns:u64){
  let mut s=self.state.lock();s.closed=true;
  if s.event.is_some(){return}
  let sampled_ns=s.io.now();
  // Publish timestamp and every completed word into preallocated custody
  // before the next MMIO operation. A native abort may prevent completion;
  // no normal return/export or persistence across reset is promised.
  s.event=Some(Evidence{source,event_ns,sampled_ns,finished_ns:0,capture:Capture::Early,valid:0,raw:[0;10],first_guard:[0;6],last_guard:[0;6]});
  if s.qualified||s.touched{
   s.event.as_mut().unwrap().capture=Capture::Partial;
   for(i,offset)in REGISTERS.into_iter().enumerate(){
    let before=match Self::safe(&mut s.io){Ok(v)=>v,Err(_)=>{s.event.as_mut().unwrap().capture=Capture::Unsafe;break}};
    if i==0{s.event.as_mut().unwrap().first_guard=before}
    match s.io.dart(offset){Ok(value)=>{let e=s.event.as_mut().unwrap();e.raw[i]=value;e.valid|=1<<i},Err(_)=>{s.event.as_mut().unwrap().capture=Capture::ReadError;break}}
    match Self::safe(&mut s.io){Ok(after)=>{s.event.as_mut().unwrap().last_guard=after;if after!=before{s.event.as_mut().unwrap().capture=Capture::Changed;break}},Err(_)=>{s.event.as_mut().unwrap().capture=Capture::Unsafe;break}}
   }
   let e=s.event.as_mut().unwrap();if e.capture==Capture::Partial&&e.valid==0x3ff{e.capture=Capture::Complete}
  }
  let finished_ns=s.io.now();s.event.as_mut().unwrap().finished_ns=finished_ns;Self::block(&mut s);
 }

 pub fn evidence(&self)->Option<Evidence>{self.state.lock().event}
 /// A proven release's stores (core.rs `Engine::release`), one at a time: only after an owner loss with no fault
 /// event and a block that finished, with power and clocks checked before and after, serialized with `event`.
 pub fn released_store(&self,store:impl FnOnce()->Result<(),Error>)->Result<(),Error>{
  let mut s=self.state.lock();
  if !s.closed||s.event.is_some()||s.block_finished!=3||!self.scope.poisoned(){return Err(Error::AccessDenied)}
  let before=Self::safe(&mut s.io)?;store()?;if Self::safe(&mut s.io)?!=before{return Err(Error::Busy)}Ok(())
 }
 /// After the release proved the group stopped and returned it to its baseline: open custody for the next
 /// owner as at boot. Never after a fault event, which keeps everything until reset.
 pub fn reopen(&self)->bool{
  let mut s=self.state.lock();
  if !s.closed||s.event.is_some()||s.block_finished!=3{return false}
  s.closed=false;s.qualified=false;s.touched=false;s.loss_ns=None;s.block_attempted=0;s.block_finished=0;true
 }
}
#[cfg(test)]#[path="fault_tests.rs"]mod tests;
