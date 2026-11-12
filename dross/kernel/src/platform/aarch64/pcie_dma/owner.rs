// SPDX-License-Identifier: GPL-2.0-or-later
//! Exact Process/epoch ownership over the actual policy; CPU-testable.
use alloc::sync::{Arc,Weak};
use core::sync::atomic::{AtomicBool,Ordering};
use spin::{Mutex,Once};
use dross_abi::Error;
use crate::process::Process;
use super::trace::{Trace,Stage};
use super::core::{Backend,Engine,Lease,SCOPE};
struct Owner{process:Weak<Process>,lease:Arc<Lease>}
pub struct Group<B:Backend>{claimed:AtomicBool,faulted:AtomicBool,owner:Once<Owner>,engine:Mutex<Engine<B>>}
impl<B:Backend> Group<B>{
    pub fn new(engine:Engine<B>)->Self{Self{claimed:AtomicBool::new(false),faulted:AtomicBool::new(false),owner:Once::new(),engine:Mutex::new(engine)}}
    /// Diagnostics never wait on a current owner. Copy if unlocked, otherwise
    /// report explicit unavailable owner evidence; callbacks run without Gate.
    pub fn report<R>(&self,report:impl FnOnce(Trace)->R)->R{let trace={self.engine.try_lock().map(|engine|engine.diagnostic()).unwrap_or_else(Trace::unavailable)};report(trace)}
    fn matches(&self,p:&Process,lease:&Lease)->bool{
        self.owner.get().is_some_and(|o|o.lease.owner==lease.owner&&o.lease.epoch==lease.epoch&&core::ptr::eq(o.process.as_ptr(),p))
    }
    pub fn process_dying(&self,p:&Process){if let Some(o)=self.owner.get(){if self.matches(p,&o.lease){self.close(&o.lease)}}}
    pub fn fault(&self){
        // Even before owner publication, an event permanently refuses claim.
        // No owner means no device reads or attempted containment stores.
        self.faulted.store(true,Ordering::Release);
        if let Some(o)=self.owner.get(){self.close(&o.lease)}
    }
    fn close(&self,lease:&Lease){
        lease.close();
        // Reentrant fault/death cannot spin on the interrupted operation.
        if let Some(mut engine)=self.engine.try_lock(){engine.seal(lease)}
    }
    fn run<T>(&self,lease:&Lease,f:impl FnOnce(&mut Engine<B>)->Result<T,Error>)->Result<T,Error>{
        let result={let mut engine=self.engine.lock();f(&mut engine)};
        // A callback before unlock sees a busy Gate; one after this check sees
        // it unlocked. The post-unlock repair closes the exact same epoch.
        if lease.closing.load(Ordering::Acquire){self.engine.lock().seal(lease);return Err(Error::AccessDenied)}
        result
    }
}
pub struct View<B:Backend+'static>{group:&'static Group<B>,lease:Arc<Lease>}
impl<B:Backend+'static> View<B>{
    pub fn create(group:&'static Group<B>,p:&Arc<Process>,device:u64)->Result<Self,Error>{Self::create_diagnosed(group,p,device).map_err(|(error,_)|error)}
    pub fn create_diagnosed(group:&'static Group<B>,p:&Arc<Process>,device:u64)->Result<Self,(Error,Trace)>{
        let result=(||->Result<Self,Error>{
        if device!=SCOPE{return Err(Error::NotFound)}
        let lease=Arc::new(Lease::new(Arc::as_ptr(p)as usize as u64,1));
        let owner=Owner{process:Arc::downgrade(p),lease:lease.clone()};
        // Only a CAS and immutable, allocation-free pointer publication inside
        // the Process thread lock. Every device Gate and I/O is outside it.
        p.pcie_initial_publish(||{
            group.claimed.compare_exchange(false,true,Ordering::AcqRel,Ordering::Acquire).map_err(|_|Error::Busy)?;
            group.owner.call_once(||owner);Ok(())
        })?;
        if group.faulted.load(Ordering::Acquire)||p.is_dying(){group.close(&lease);return Err(Error::AccessDenied)}
        group.run(&lease,|e|e.claim(&lease))?;
        Ok(Self{group,lease})
        })();
        result.map_err(|error|(error,group.report(|trace|if trace.first.is_some(){trace}else{Trace::owner()})))
    }
    pub fn map_diagnosed(&self,p:&Process,m:B::Memory,o:u64,l:u64,i:u64,f:u64)->Result<(),(Error,Trace)>{
        self.map(p,m,o,l,i,f).map_err(|error|(error,self.group.report(|mut t|{if t.first.is_none(){if t.stage==Stage::Map{t.returned()}else{t=Trace::owner()}}t})))
    }
    pub fn authorize(&self,p:&Process)->Result<(),Error>{
        if p.is_dying()||!self.group.matches(p,&self.lease)||self.lease.closing.load(Ordering::Acquire){return Err(Error::AccessDenied)}
        Ok(())
    }
    pub fn map(&self,p:&Process,m:B::Memory,o:u64,l:u64,i:u64,f:u64)->Result<(),Error>{
        self.authorize(p)?;self.group.run(&self.lease,|e|e.map(&self.lease,m,o,l,i,f))
    }
    pub fn close_for(&self,p:&Process){if self.group.matches(p,&self.lease){self.group.close(&self.lease)}}
}
impl<B:Backend+'static> Drop for View<B>{fn drop(&mut self){self.group.close(&self.lease)}}

#[cfg(test)]
#[path="owner_tests.rs"]
mod tests;
