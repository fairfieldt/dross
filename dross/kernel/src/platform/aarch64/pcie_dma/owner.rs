// SPDX-License-Identifier: GPL-2.0-or-later
//! Exact Process/epoch ownership over the actual policy; CPU-testable.
use alloc::sync::{Arc,Weak};
use core::sync::atomic::{AtomicBool,AtomicUsize,Ordering};
use spin::{Mutex,Once};
use dross_abi::Error;
use crate::process::Process;
use super::trace::{Trace,Stage};
use super::core::{Backend,Engine,Lease,SCOPE};
pub trait Boundary:Sync{fn cold_supported(&self)->bool{false}fn available(&self)->bool{true}fn closed(&self);
/// After a proven release: reopen fault custody and the interrupt scope for the next owner; false keeps them closed.
fn released(&self)->bool{false}
/// What became of a View's last close, or of a dependent's ack: released for the next owner, waiting for the
/// dependent, or kept sealed (the error says why).
fn release_report(&self,_result:Result<Released,Error>){}
/// What the release's endpoint reset saw, step by step (logged before `release_report`).
fn reset_report(&self,_log:&super::core::ResetLog){}
/// A release's first half is done (DMA stopped at the bridge, the link still up): signal the function another
/// process owns (Bluetooth) to stop touching its BARs. True if a live dependent was signalled; the release then
/// finishes at its ack (`Group::finish_release`) or once it has died.
fn dependent_signal(&self)->bool{false}
fn faulted(&self,source:u32);fn qualified(&self)->Result<(),Error>;fn cold_closed(&self){}fn cold_faulted(&self,_source:u32){}fn cold_passive_word(&self,_index:u64)->Result<u64,Error>{Err(Error::NotFound)}fn cold_topology_word(&self,_index:u64)->Result<u64,Error>{Err(Error::NotFound)}fn cold_evidence(&self,_index:u64)->Result<u64,Error>{Err(Error::NotFound)}}
/// How a release ended.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Released{
    /// Released: the endpoint was reset (secondary bus reset, link-down event seen) and the tables freed.
    Done,
    /// The first half is done; the dependent was signalled and the group waits for it.
    Waiting,
}
struct NoBoundary;static NO_BOUNDARY:NoBoundary=NoBoundary;
impl Boundary for NoBoundary{fn cold_supported(&self)->bool{true}fn released(&self)->bool{true}fn closed(&self){}fn faulted(&self,_:u32){}fn qualified(&self)->Result<(),Error>{Ok(())}}
/// `process` is whoever uses the lease now. A map-capable owner's death detaches it (an empty Weak) instead of
/// closing the lease: while a handle to its View lives, for example in a driver's restart handoff
/// (DRIVER-RESTART.md), the next process to use that handle adopts the lease. The View's last handle closing
/// still closes, poisons and blocks; then, if no fault was seen, the kernel proves the group stopped and releases
/// it to the next claim (`release`).
struct Owner{process:Mutex<Weak<Process>>,lease:Arc<Lease>}
/// Owners per boot: the first claim and one per proven release. Each generation has its own write-once slot, so
/// the fault and death paths read the owner without a lock.
pub const OWNERS:usize=32;
/// `pending`: a release waits for its dependent (`Released::Waiting`).
pub struct Group<B:Backend>{claimed:AtomicBool,cold:AtomicBool,faulted:AtomicBool,pending:AtomicBool,owners:[Once<Owner>;OWNERS],current:AtomicUsize,engine:Mutex<Engine<B>>,boundary:&'static dyn Boundary}
impl<B:Backend> Group<B>{
    pub fn new(engine:Engine<B>)->Self{Self::with_boundary(engine,&NO_BOUNDARY)}
    pub fn with_boundary(engine:Engine<B>,boundary:&'static dyn Boundary)->Self{Self{claimed:AtomicBool::new(false),cold:AtomicBool::new(false),faulted:AtomicBool::new(false),pending:AtomicBool::new(false),owners:[const{Once::new()};OWNERS],current:AtomicUsize::new(0),engine:Mutex::new(engine),boundary}}
    fn owner(&self)->Option<&Owner>{self.owners.get(self.current.load(Ordering::Acquire))?.get()}
    /// The lease epoch of the current generation (the Engine's `generation`).
    pub fn generation(&self)->u64{self.current.load(Ordering::Acquire)as u64+1}
    fn cached_owner(&self,p:&Process)->Result<(),Error>{if self.cold.load(Ordering::Acquire)&&self.owner().is_some_and(|o|self.matches(p,&o.lease)){Ok(())}else{Err(Error::AccessDenied)}}
    pub fn cached_fault(&self,p:&Process,index:u64)->Result<u64,Error>{self.cached_owner(p)?;self.boundary.cold_evidence(index)}
    pub fn cached_info(&self,p:&Process,index:u64)->Result<u64,Error>{self.cached_owner(p)?;self.engine.try_lock().ok_or(Error::Busy)?.cold_info(index)}
    pub fn cached_word(&self,p:&Process,which:u64,index:u64)->Result<u64,Error>{self.cached_owner(p)?;self.engine.try_lock().ok_or(Error::Busy)?.cold_word(which,index)}
    pub fn cached_topology_word(&self,p:&Process,index:u64)->Result<u64,Error>{self.cached_owner(p)?;match self.boundary.cold_topology_word(index){Err(Error::NotFound)=>self.engine.try_lock().ok_or(Error::Busy)?.cold_topology_word(index),result=>result}}
    pub fn cached_passive_word(&self,p:&Process,index:u64)->Result<u64,Error>{self.cached_owner(p)?;match self.boundary.cold_passive_word(index){Err(Error::NotFound)=>self.engine.try_lock().ok_or(Error::Busy)?.cold_passive_word(index),result=>result}}
    /// Diagnostics never wait on a current owner. Copy if unlocked, otherwise
    /// report explicit unavailable owner evidence; callbacks run without Gate.
    pub fn report<R>(&self,report:impl FnOnce(Trace)->R)->R{let trace={self.engine.try_lock().map(|engine|engine.diagnostic()).unwrap_or_else(Trace::unavailable)};report(trace)}
    fn matches(&self,p:&Process,lease:&Lease)->bool{
        self.owner().is_some_and(|o|o.lease.owner==lease.owner&&o.lease.epoch==lease.epoch&&core::ptr::eq(o.process.lock().as_ptr(),p))
    }
    pub fn cold_handle_lost(&self,p:&Process){if self.cold.load(Ordering::Acquire){self.process_dying(p)}}
    pub fn process_dying(&self,p:&Process){if let Some(o)=self.owner(){if self.matches(p,&o.lease){
        // The one-use cold owner still closes at death. A map-capable lease waits for its View's last handle.
        if self.cold.load(Ordering::Acquire){self.close(&o.lease)}else{*o.process.lock()=Weak::new()}
    }}}
    /// A DART fault (the reserved host's DART interrupt).
    pub fn fault(&self){self.fault_source(crate::iommu::pcie_geometry().map_or(0,|g|g.dart_irq))}
    pub fn fault_source(&self,source:u32){
        // Even before owner publication, an event permanently refuses claim.
        // No owner means no device reads or attempted containment stores.
        self.faulted.store(true,Ordering::Release);
        if let Some(o)=self.owner(){o.lease.close()}
        if self.cold.load(Ordering::Acquire){self.boundary.cold_faulted(source)}else{self.boundary.faulted(source);}
        if let Some(o)=self.owner(){self.close(&o.lease)}
    }
    fn close(&self,lease:&Lease){
        lease.close();if self.cold.load(Ordering::Acquire){self.boundary.cold_closed()}else{self.boundary.closed();}
        // Reentrant fault/death cannot spin on the interrupted operation.
        if let Some(mut engine)=self.engine.try_lock(){engine.seal(lease)}
    }
    /// Proven release, after the current owner's View closed: never for the one-use cold owner or after any fault
    /// event; the Engine proves the stop and frees the tables (core.rs `release`), the boundary reopens fault
    /// custody and the interrupt scope, and only then may the next generation claim. Anything short keeps the seal.
    /// A function owned by another process (Bluetooth) must stop touching its BARs before the link goes down: if
    /// one is registered, the release stops after its first half (DMA stopped at the bridge, the DART reset, the link
    /// still up), signals it, and finishes at its ack or once it has died (`finish_release`). No ack keeps the seal
    /// with the link up, which is what that process expects.
    fn release(&self,lease:&Lease){
        let result=(||{
            if self.cold.load(Ordering::Acquire)||self.faulted.load(Ordering::Acquire){return Err(Error::AccessDenied)}
            // The last generation's group stays sealed until a reboot (the report says so once, at that close).
            if self.current.load(Ordering::Acquire)+1>=OWNERS{return Err(Error::NoResources)}
            if !self.owner().is_some_and(|o|o.lease.owner==lease.owner&&o.lease.epoch==lease.epoch){return Err(Error::AccessDenied)}
            {let mut engine=self.engine.try_lock().ok_or(Error::Busy)?;engine.release_stop(lease)?;}
            if self.boundary.dependent_signal(){self.pending.store(true,Ordering::Release);return Ok(Released::Waiting)}
            self.finish(lease)
        })();
        self.boundary.release_report(result);
    }
    /// The dependent acked, or died with no thread left: finish a waiting release.
    pub fn finish_release(&self)->Result<(),Error>{
        if !self.pending.swap(false,Ordering::AcqRel){return Err(Error::InvalidArgs)}
        let result=self.owner().ok_or(Error::NotFound).and_then(|o|{let lease=o.lease.clone();self.finish(&lease)});
        self.boundary.release_report(result);
        result.map(|_|())
    }
    fn finish(&self,lease:&Lease)->Result<Released,Error>{
        if self.faulted.load(Ordering::Acquire){return Err(Error::AccessDenied)}
        let index=self.current.load(Ordering::Acquire);
        {let mut engine=self.engine.try_lock().ok_or(Error::Busy)?;let result=engine.release_finish(lease);self.boundary.reset_report(&engine.reset_log());result?;}
        if self.faulted.load(Ordering::Acquire)||!self.boundary.released(){return Err(Error::AccessDenied)}
        self.current.store(index+1,Ordering::Release);self.claimed.store(false,Ordering::Release);
        Ok(Released::Done)
    }
    pub fn release_pending(&self)->bool{self.pending.load(Ordering::Acquire)}
    /// abi pcie_dependent GROUP_STATE: free, owned (or a release running), waiting for the dependent, or sealed.
    pub fn state(&self)->u64{
        use dross_abi::pcie_dependent as s;
        if self.pending.load(Ordering::Acquire){return s::GROUP_WAITING}
        if !self.claimed.load(Ordering::Acquire){return s::GROUP_FREE}
        match self.engine.try_lock(){
            // Between a View's seal and its release in the same close this reads sealed for a moment; callers re-check.
            Some(e) if e.phase()==super::core::Phase::Sealed=>s::GROUP_SEALED,
            _=>s::GROUP_OWNED,
        }
    }
    fn run<T>(&self,lease:&Lease,f:impl FnOnce(&mut Engine<B>)->Result<T,Error>)->Result<T,Error>{
        let (result,sealed)={let mut engine=self.engine.lock();let result=f(&mut engine);(result,engine.phase()==super::core::Phase::Sealed)};
        if sealed{lease.close();if self.cold.load(Ordering::Acquire){self.boundary.cold_closed()}else{self.boundary.closed();}}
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
        Self::create_mode(group,p,device,None,None)
    }
    fn create_mode(group:&'static Group<B>,p:&Arc<Process>,device:u64,cold:Option<(u64,u64)>,cancelled:Option<&AtomicBool>)->Result<Self,(Error,Trace)>{
        let result=(||->Result<Self,Error>{
        if cold.is_some()&&!group.boundary.cold_supported(){return Err(Error::NotSupported)}
        if device!=SCOPE{return Err(Error::NotFound)}
        let lease=Arc::new(Lease::new(Arc::as_ptr(p)as usize as u64,group.generation()));
        let owner=Owner{process:Mutex::new(Arc::downgrade(p)),lease:lease.clone()};
        // Only a CAS and immutable, allocation-free pointer publication inside
        // the Process thread lock. Every device Gate and I/O is outside it.
        p.pcie_initial_publish(||{
            group.claimed.compare_exchange(false,true,Ordering::AcqRel,Ordering::Acquire).map_err(|_|Error::Busy)?;
            group.cold.store(cold.is_some(),Ordering::Release);
            // `current` only moves while unclaimed, so this slot is this generation's and still empty.
            group.owners[group.current.load(Ordering::Acquire)].call_once(||owner);Ok(())
        })?;
        if cancelled.is_some_and(|c|c.load(Ordering::Acquire))||group.faulted.load(Ordering::Acquire)||p.is_dying()||!group.boundary.available(){group.close(&lease);return Err(Error::AccessDenied)}
        group.run(&lease,|e|match cold{Some((deadline,floor))=>e.claim_cold_deny_only_v1(&lease,deadline,floor),None=>e.claim(&lease)})?;
        if cold.is_none(){if let Err(error)=group.boundary.qualified(){group.close(&lease);return Err(error)}}
        if lease.closing.load(Ordering::Acquire)||(cold.is_some()&&p.is_dying()){group.close(&lease);return Err(Error::AccessDenied)}
        Ok(Self{group,lease})
        })();
        result.map_err(|error|(error,group.report(|trace|if trace.first.is_some(){trace}else{Trace::owner()})))
    }
    pub fn map_diagnosed(&self,p:&Process,m:B::Memory,o:u64,l:u64,i:u64,f:u64)->Result<(),(Error,Trace)>{
        self.map(p,m,o,l,i,f).map_err(|error|(error,self.group.report(|mut t|{if t.first.is_none(){if t.stage==Stage::Map{t.returned()}else{t=Trace::owner()}}t})))
    }
    /// A process holding this View's handle takes over a lease whose owner died without closing it.
    pub fn adopt(&self,p:&Arc<Process>){
        if self.group.cold.load(Ordering::Acquire)||self.lease.closing.load(Ordering::Acquire)||p.is_dying(){return}
        if let Some(o)=self.group.owner(){let mut owner=o.process.lock();if owner.strong_count()==0{*owner=Arc::downgrade(p)}}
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
impl<B:Backend+'static> Drop for View<B>{fn drop(&mut self){self.group.close(&self.lease);self.group.release(&self.lease)}}

#[cfg(test)]
#[path="owner_tests.rs"]
mod tests;
#[cfg(test)]#[path="owner_fault_tests.rs"]mod fault_tests;

/// One-use deny-only owner, separate from every map-capable View.
/// No method converts this one-use view into a map-capable View.
pub struct ColdDenyOnlyV1<B:Backend+'static>(View<B>);
impl<B:Backend+'static> ColdDenyOnlyV1<B>{
    pub fn consume(group:&'static Group<B>,p:&Arc<Process>,device:u64,original_deadline:u64,not_before:u64)->Result<Self,Error>{
        View::create_mode(group,p,device,Some((original_deadline,not_before)),None).map(Self).map_err(|(e,_)|e)
    }
    pub fn consume_cancellable(group:&'static Group<B>,p:&Arc<Process>,device:u64,original_deadline:u64,cancelled:&AtomicBool,not_before:u64)->Result<Self,Error>{
        View::create_mode(group,p,device,Some((original_deadline,not_before)),Some(cancelled)).map(Self).map_err(|(e,_)|e)
    }
    pub fn check(&self,p:&Process)->Result<u64,Error>{
        self.0.authorize(p)?;
        self.0.group.run(&self.0.lease,|e|{e.check_cold_deny_only_v1(&self.0.lease)?;e.cold_info(8)})
    }
    pub fn topology(&self,p:&Process,floor:u64)->Result<u64,Error>{
        self.0.authorize(p)?;
        self.0.group.run(&self.0.lease,|e|e.qualify_cold_topology(&self.0.lease,floor))
    }
    pub fn passive1(&self,p:&Process,floor:u64)->Result<u64,Error>{
        self.0.authorize(p)?;
        self.0.group.run(&self.0.lease,|e|e.qualify_cold_passive1(&self.0.lease,floor))
    }
    pub fn close_for(&self,p:&Process){self.0.close_for(p)}
}
