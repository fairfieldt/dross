// SPDX-License-Identifier: GPL-2.0-or-later
//! Actual AIC binding/poison state; all mutation requires the BINDINGS Gate.
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool,AtomicU64,Ordering};
use dross_abi::Error;
#[derive(Clone,Copy,Debug,PartialEq,Eq)]pub struct Identity{pub scope:u64,pub epoch:u64}
/// `epoch` changes only when a proven release renews a poisoned scope (`Table::renew`): guards taken before it
/// stay dead.
pub struct Scope{scope:u64,epoch:AtomicU64,poisoned:AtomicBool}
impl Scope{pub const fn new(scope:u64,epoch:u64)->Self{Self{scope,epoch:AtomicU64::new(epoch),poisoned:AtomicBool::new(false)}}pub fn poisoned(&self)->bool{self.poisoned.load(Ordering::Acquire)}
 pub fn identity(&self)->Identity{Identity{scope:self.scope,epoch:self.epoch.load(Ordering::Acquire)}}}
#[derive(Clone,Copy)]pub struct Guard{scope:&'static Scope,identity:Identity,rearm:bool}
impl Guard{pub fn masked_only(scope:&'static Scope)->Self{Self{scope,identity:scope.identity(),rearm:false}}
 /// ACK unmasks until the scope is poisoned.
 pub fn rearmable(scope:&'static Scope)->Self{Self{scope,identity:scope.identity(),rearm:true}}
fn live(self)->bool{self.identity==self.scope.identity()&&!self.scope.poisoned()} }
#[derive(Clone,Copy,Debug,PartialEq,Eq)]pub struct Token{pub source:u32,serial:u64}
struct Binding<N>{notification:N,bits:u64,masked:bool,guard:Option<Guard>,token:Token}
pub struct Table<N>{slots:Vec<Option<Binding<N>>>,serial:u64,reserved:Vec<Option<&'static Scope>>}
impl<N:Clone>Table<N>{
 pub const fn new()->Self{Self{slots:Vec::new(),serial:0,reserved:Vec::new()}}
 pub fn resize(&mut self,sources:usize){self.slots.resize_with(sources,||None);self.reserved.resize(sources,None)}
 pub fn bind(&mut self,source:u32,notification:N,bits:u64,guard:Option<Guard>,mut enable:impl FnMut(u32,bool))->Result<Token,Error>{
  let reserved=self.reserved.get(source as usize).copied().flatten();
  match(guard,reserved){(None,None)=>{},(Some(g),Some(s))if core::ptr::eq(g.scope,s)=>{},_=>return Err(Error::AccessDenied)}
  let slot=self.slots.get_mut(source as usize).ok_or(Error::InvalidArgs)?;
  if bits==0{return Err(Error::InvalidArgs)}if slot.is_some(){return Err(Error::Busy)}
  if guard.is_some_and(|g|!g.live()){return Err(Error::AccessDenied)}
  self.serial=self.serial.checked_add(1).ok_or(Error::NoResources)?;let token=Token{source,serial:self.serial};
  *slot=Some(Binding{notification,bits,masked:guard.is_some(),guard,token});
  enable(source,guard.is_none());Ok(token)
 }
 pub fn ack(&mut self,token:Token,mut enable:impl FnMut(u32,bool))->Result<(),Error>{
  let b=self.slots.get_mut(token.source as usize).and_then(Option::as_mut).filter(|b|b.token==token).ok_or(Error::BadHandle)?;
  if let Some(g)=b.guard{if !g.live(){return Err(Error::AccessDenied)}if !g.rearm{return Err(Error::NotSupported)}}
  if b.masked{b.masked=false;enable(token.source,true)}Ok(())
 }
 pub fn remove(&mut self,token:Token,mut enable:impl FnMut(u32,bool)){
  if let Some(slot)=self.slots.get_mut(token.source as usize){if slot.as_ref().is_some_and(|b|b.token==token){enable(token.source,false);*slot=None;}}
 }
 pub fn delivered(&mut self,source:u32)->Option<(N,u64)>{let b=self.slots.get_mut(source as usize)?.as_mut()?;b.masked=true;Some((b.notification.clone(),b.bits))}
 pub fn reserve(&mut self,scope:&'static Scope,sources:&[u32],mut enable:impl FnMut(u32,bool))->Result<(),Error>{
  for &source in sources{let i=source as usize;if i>=self.slots.len()||self.slots[i].is_some()||self.reserved[i].is_some_and(|s|!core::ptr::eq(s,scope)){return Err(Error::Busy)}}
  for &source in sources{self.reserved[source as usize]=Some(scope);enable(source,false)}Ok(())
 }
 pub fn poison(&mut self,scope:&Scope,sources:&[u32],mut enable:impl FnMut(u32,bool))->Result<(),Error>{
  for &source in sources{if !self.reserved.get(source as usize).copied().flatten().is_some_and(|s|core::ptr::eq(s,scope)){return Err(Error::AccessDenied)}}
  // This store and every ACK's live check/rearm are serialized by BINDINGS.
  if scope.poisoned(){return Ok(())}
  scope.poisoned.store(true,Ordering::Release);for &source in sources{enable(source,false)}Ok(())
 }

 /// After a proven release (pcie_dma owner.rs `release`): reopen a poisoned scope under a new epoch. Bindings
 /// and guards from before stay dead (their ACK is refused); the sources stay masked until bound or armed again.
 pub fn renew(&mut self,scope:&Scope,sources:&[u32])->Result<(),Error>{
  for &source in sources{if !self.reserved.get(source as usize).copied().flatten().is_some_and(|s|core::ptr::eq(s,scope)){return Err(Error::AccessDenied)}}
  if !scope.poisoned(){return Err(Error::InvalidArgs)}
  scope.epoch.fetch_add(1,Ordering::AcqRel);scope.poisoned.store(false,Ordering::Release);Ok(())
 }

 pub fn arm_legacy(&mut self,source:u32,mut enable:impl FnMut(u32,bool))->Result<(),Error>{
  if source as usize>=self.slots.len(){return Err(Error::InvalidArgs)}
  if self.reserved[source as usize].is_some(){return Err(Error::AccessDenied)}enable(source,true);Ok(())
 }
 pub fn arm_kernel(&mut self,scope:&Scope,source:u32,mut enable:impl FnMut(u32,bool))->Result<(),Error>{
  if source as usize>=self.slots.len()||self.slots[source as usize].is_some(){return Err(Error::Busy)}
  if !self.reserved[source as usize].is_some_and(|s|core::ptr::eq(s,scope))||scope.poisoned(){return Err(Error::AccessDenied)}enable(source,true);Ok(())
 }
}
#[cfg(test)]#[path="aic_bindings_tests.rs"]mod tests;
