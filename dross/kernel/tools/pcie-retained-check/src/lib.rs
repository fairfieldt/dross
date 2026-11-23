//! Actual kernel policy, owner, bootstrap and Account with CPU-only adapters.
extern crate alloc;
#[path="../../../src/platform/aarch64/dart_groups.rs"] pub mod dart_groups;
pub mod iommu { pub(crate) use crate::dart_groups::{pcie_available,reserve_pcie,pcie_reserved_exclusive,pcie_geometry};pub struct Domain;impl Domain{pub fn close_for(&self,_:&crate::Process){}} }

#[path="../../../src/platform/aarch64/pcie_dma/config.rs"]pub mod config;
#[path="../../../src/platform/aarch64/pcie_dma/core.rs"]pub mod policy;
pub use policy as core;
#[path="../../../src/platform/aarch64/pcie_dma/cold_topology.rs"]pub mod cold_topology;
#[path="../../../src/platform/aarch64/pcie_dma/cold_passive.rs"]pub mod cold_passive;
#[path="../../../src/platform/aarch64/pcie_dma/owner.rs"]pub mod owner;
#[path="../../../src/platform/aarch64/pcie_dma/trace.rs"]pub mod trace;
#[path="../../../src/platform/aarch64/pcie_dma/fault.rs"]pub mod fault;
#[path="../../../src/platform/aarch64/pcie_dma/cold_boundary.rs"]pub mod cold_boundary;
#[path="../../../src/platform/aarch64/pcie_dma/cold_native.rs"]pub mod cold_native;
#[path="../../../src/account.rs"]pub mod account;
pub mod process{
 use alloc::sync::Arc;
 use ::core::sync::atomic::{AtomicBool,Ordering};
 use dross_abi::Error;
 pub struct Process{pub account:Arc<crate::account::Account>,pub threads:spin::Mutex<()>,pub dying:AtomicBool,pub handles:spin::Mutex<crate::object::HandleTable>}
 impl Process{
  pub fn new(account:Arc<crate::account::Account>)->Arc<Self>{Arc::new(Self{handles:spin::Mutex::new(crate::object::HandleTable::new(account.clone())),account,threads:spin::Mutex::new(()),dying:AtomicBool::new(false)})}
  pub fn is_dying(&self)->bool{self.dying.load(Ordering::Acquire)}
 }
 include!(concat!(env!("OUT_DIR"),"/publication.rs"));
}
pub use process::Process;
#[cfg(test)]std::thread_local!{pub(crate) static CURRENT: ::core::cell::RefCell<Option<alloc::sync::Arc<Process>>>=const{::core::cell::RefCell::new(None)};}
pub mod sched{pub struct Thread;pub fn try_current_process_nonblocking()->Result<Option<alloc::sync::Arc<crate::Process>>,dross_abi::Error>{Ok(try_current_process())}pub fn try_current_process()->Option<alloc::sync::Arc<crate::Process>>{
 #[cfg(test)]{return crate::CURRENT.with(|p|p.borrow().clone())}
 #[cfg(not(test))]{None}
}}
#[path="../../../src/platform/aarch64/aic_pcie.rs"]pub(crate) mod aic_pcie;
pub static REGISTERED: ::core::sync::atomic::AtomicUsize=::core::sync::atomic::AtomicUsize::new(0);
pub static OVERLAP:spin::Mutex<Option<(u64,u64)>>=spin::Mutex::new(None);
pub mod mem{pub fn overlaps_ram(pa:u64,len:u64)->bool{crate::OVERLAP.lock().is_some_and(|(base,size)|pa<base+size&&pa+len>base)}}
#[path="../../../src/resource.rs"]pub mod resource;
#[path="../../../src/object.rs"]pub mod object;
pub mod memory{pub struct Memory;impl Memory{pub fn writable(&self)->bool{false}pub fn is_normal_noncached(&self)->bool{false}}}
#[cfg(not(test))]pub(crate) mod irq{pub struct Interrupt;}
pub mod timer{pub struct Timer;}
pub mod events{#[derive(Clone)]pub struct HandleLease;impl HandleLease{pub fn new()->Self{Self}}pub struct EventQueue;}
pub mod control{pub struct Execution;}
#[path="../../../src/platform/aarch64/pcie_dma/cold_control.rs"]pub mod cold_control;
pub mod ipc{
 pub fn closing(_:&crate::object::Entry){}pub fn collected(_:&crate::object::Entry){}pub fn closed(_:()){}
 use alloc::{vec::Vec,sync::Arc};
 pub struct Notification;
 pub struct Message{pub data:Vec<u8>,pub handles:Vec<crate::object::Entry>}
 impl Message{pub fn new(data:Vec<u8>,handles:Vec<crate::object::Entry>)->Self{Self{data,handles}}}
 pub struct ChannelEnd(Arc<spin::Mutex<Option<Message>>>);
 impl ChannelEnd{pub fn pair()->(Arc<Self>,Arc<Self>){let slot=Arc::new(spin::Mutex::new(None));(Arc::new(Self(slot.clone())),Arc::new(Self(slot)))}pub fn write(&self,m:Message)->Result<(),()>{*self.0.lock()=Some(m);Ok(())}pub fn take(&self)->Message{self.0.lock().take().unwrap()}}
}
include!(concat!(env!("OUT_DIR"),"/modules.rs"));
#[cfg(test)]pub(crate) mod tests;
#[cfg(test)]mod bootstrap_tests;

include!(concat!(env!("OUT_DIR"),"/baseline.rs"));
#[cfg(test)]mod diagnostic_tests;
#[cfg(test)]mod native_bridge_refusal;
#[cfg(test)]pub(crate) use native_bridge_refusal::{irq,time};
#[cfg(test)]mod allocation_probe{
 use std::{alloc::{GlobalAlloc,Layout,System},cell::Cell};
 std::thread_local!{static ACTIVE:Cell<bool>=const{Cell::new(false)};static COUNT:Cell<usize>=const{Cell::new(0)};}
 struct Probe;
 unsafe impl GlobalAlloc for Probe{
  unsafe fn alloc(&self,l:Layout)->*mut u8{let _=ACTIVE.try_with(|active|{if active.get(){COUNT.with(|c|c.set(c.get()+1))}});unsafe{System.alloc(l)}}
  unsafe fn dealloc(&self,p:*mut u8,l:Layout){unsafe{System.dealloc(p,l)}}
 }
 #[global_allocator]static ALLOCATOR:Probe=Probe;
 pub fn count(f:impl FnOnce())->usize{COUNT.with(|c|c.set(0));ACTIVE.with(|a|a.set(true));f();ACTIVE.with(|a|a.set(false));COUNT.with(Cell::get)}
}
#[cfg(test)]pub fn allocation_count(f:impl FnOnce())->usize{allocation_probe::count(f)}

#[cfg(test)]
pub mod platform {
    pub(crate) use crate::tests::cold_bridge_tests::control_tests::{
        pcie_cold_deny_progress, pcie_cold_deny_request,
    };
    pub mod owner {
        use crate::{object::Entry, process::Process};
        use dross_abi::Error;

        pub fn handle_closed(p: &Process, slot: u32, entry: &Entry) -> Result<(), Error> {
            crate::tests::cold_bridge_tests::control_tests::pcie_cold_deny_handle_closed(p, slot, entry);
            Ok(())
        }
    }
}
