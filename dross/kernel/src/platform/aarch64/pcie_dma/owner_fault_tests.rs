//! Actual owner/policy/fault/AIC modules coupled over the same CPU register model.
use super::*;
use crate::{tests::{self,Cpu,Memory,Table as Page,Device},policy::{self,Register},fault::{self,Io},board::{aic_bindings::{Scope,Table,Guard},irqsave::{IrqMutex,test_flags}}};
use core::sync::atomic::AtomicUsize;
use std::sync::Mutex as HostMutex;
const SOURCES:[u32;34]={let mut a=[0;34];a[0]=781;a[1]=782;let mut i=2;while i<34{a[i]=791+i as u32;i+=1;}a};
struct CpuIo(Cpu);
impl Io for CpuIo{
 fn now(&mut self)->u64{policy::Backend::now(&mut self.0)}
 fn power(&mut self,i:usize)->Result<u32,Error>{assert_eq!(test_flags()&0xc0,0xc0);policy::Backend::read(&mut self.0,Register::Power([0x198,0x1a8,0x348,0x400][i]))}
 fn port(&mut self,o:u16)->Result<u32,Error>{assert_eq!(test_flags()&0xc0,0xc0);policy::Backend::read(&mut self.0,Register::Port(o))}
 fn dart(&mut self,o:u16)->Result<u32,Error>{assert_eq!(test_flags()&0xc0,0xc0);policy::Backend::read(&mut self.0,Register::Dart(o))}
 fn store(&mut self,o:u16,v:u32)->Result<(),Error>{assert_eq!(test_flags()&0xc0,0xc0);policy::Backend::store(&mut self.0,Register::Dart(o),v)}
}
struct Bridge{scope:&'static Scope,controller:fault::Fault<CpuIo>,aic:IrqMutex<Table<usize>>,armed:AtomicBool,group:Once<&'static Group<Controlled>>,calls:AtomicUsize,inject:AtomicUsize,device:Arc<HostMutex<Device>>}
impl Bridge{
 fn enable(&self,source:u32,on:bool){assert!(source!=793||!on,"data activation unavailable");if source==782{self.armed.store(on,Ordering::Release)}}
}
impl Boundary for Bridge{
 fn available(&self)->bool{!self.scope.poisoned()}
 fn closed(&self){self.aic.lock().poison(self.scope,&SOURCES,|s,on|self.enable(s,on)).unwrap();self.controller.owner_lost()}
 fn faulted(&self,source:u32){self.aic.lock().poison(self.scope,&SOURCES,|s,on|self.enable(s,on)).unwrap();self.controller.event(source,100)}
 fn qualified(&self)->Result<(),Error>{self.controller.qualify()?;self.aic.lock().arm_kernel(self.scope,782,|s,on|self.enable(s,on))}
}
struct Controlled{inner:Cpu,bridge:&'static Bridge}
impl policy::Backend for Controlled{
 type Memory=Arc<Memory>;type Table=Page;type Charge=crate::account::Charge;
 fn now(&mut self)->u64{policy::Backend::now(&mut self.inner)}
 fn read(&mut self,r:Register)->Result<u32,Error>{policy::Backend::read(&mut self.inner,r)}
 fn store(&mut self,r:Register,v:u32)->Result<(),Error>{
  let n=self.bridge.calls.fetch_add(1,Ordering::AcqRel);if n==self.bridge.inject.load(Ordering::Acquire){tests::set_fault(&self.bridge.device,0x80a00005);self.bridge.group.get().unwrap().fault_source(782)}
  let Register::Dart(o)=r else{panic!("no host or endpoint store")};self.bridge.controller.commit(o,v)
 }
 fn metadata(&mut self,b:u64)->Result<Self::Charge,Error>{policy::Backend::metadata(&mut self.inner,b)}
 fn table(&mut self,i:usize,c:u64)->Result<Page,Error>{policy::Backend::table(&mut self.inner,i,c)}
 fn table_index(t:&Page)->usize{<Cpu as policy::Backend>::table_index(t)}
 fn table_physical(t:&Page)->u64{<Cpu as policy::Backend>::table_physical(t)}
 fn pte(&mut self,t:&Page,i:usize,v:u64){policy::Backend::pte(&mut self.inner,t,i,v)}
 fn barrier(&mut self){policy::Backend::barrier(&mut self.inner)}
 fn contiguous(m:&Arc<Memory>,o:u64,l:u64)->Option<u64>{<Cpu as policy::Backend>::contiguous(m,o,l)}
 fn externally_blocked(&self)->bool{self.bridge.controller.closed()}
}
fn setup()->(&'static Group<Controlled>,&'static Bridge,Arc<Process>){
 let(_,device,account,_)=tests::make();let scope=Box::leak(Box::new(Scope::new(SCOPE,1)));let mut aic=Table::new();aic.resize(1000);aic.reserve(scope,&SOURCES,|_,on|assert!(!on)).unwrap();
 let bridge=Box::leak(Box::new(Bridge{scope,controller:fault::Fault::new(CpuIo(tests::cpu_for(device.clone(),account.clone())),scope),aic:IrqMutex::new(aic),armed:AtomicBool::new(false),group:Once::new(),calls:AtomicUsize::new(0),inject:AtomicUsize::new(usize::MAX),device:device.clone()}));
 let group=Box::leak(Box::new(Group::with_boundary(Engine::new(Controlled{inner:tests::cpu_for(device,account.clone()),bridge},policy::J413),bridge)));bridge.group.call_once(||group);(group,bridge,Process::new(account))
}
#[test]fn coupled_early_event_permanently_refuses_without_mmio_or_fault_arm(){let(g,b,p)=setup();g.fault_source(782);assert!(matches!(View::create(g,&p,SCOPE),Err(Error::AccessDenied)));assert_eq!(tests::io_counts(&b.device),(0,0));assert!(!b.armed.load(Ordering::Acquire));assert_eq!(b.controller.evidence().unwrap().capture,fault::Capture::Early);assert_eq!(p.account.stats()[0],0);}
#[test]fn coupled_irq_arm_follows_complete_claim_then_close_poison_blocks_aliased_ack(){
 let(g,b,p)=setup();assert!(!b.armed.load(Ordering::Acquire));let v=View::create(g,&p,SCOPE).unwrap();assert!(b.armed.load(Ordering::Acquire));
 let token=b.aic.lock().bind(793,1,1,Some(Guard::masked_only(b.scope)),|s,on|b.enable(s,on)).unwrap();let alias=token;
 let m=tests::memory(&p.account,0x800800000,policy::GRANULE);let weak=Arc::downgrade(&m);v.map(&p,m,0,policy::GRANULE,policy::GRANULE,3).unwrap();let charge=p.account.stats()[0];p.dying.store(true,Ordering::Release);g.process_dying(&p);
 assert!(!b.armed.load(Ordering::Acquire));assert_eq!(g.engine.lock().phase(),policy::Phase::Sealed);assert!(weak.upgrade().is_some());assert_eq!(p.account.stats()[0],charge);assert_eq!(b.aic.lock().ack(alias,|_,_|panic!("late rearm")),Err(Error::AccessDenied));drop(v);assert_eq!(p.account.stats()[0],charge);
}
#[test]fn coupled_reentrant_fault_between_guard_and_each_initial_commit_never_reopens(){
 let(g,b,p)=setup();let _v=View::create(g,&p,SCOPE).unwrap();let count=b.calls.load(Ordering::Acquire);assert!(count>0);
 for n in 0..count{let(g,b,p)=setup();b.inject.store(n,Ordering::Release);assert!(View::create(g,&p,SCOPE).is_err());assert!(!b.armed.load(Ordering::Acquire));assert_eq!(g.engine.lock().phase(),policy::Phase::Sealed);assert!(p.account.stats()[0]>=policy::METADATA_BYTES+policy::GRANULE);let(_,writes,dart,_)=tests::diagnostic_observed(&b.device);if n==0{assert!(writes.is_empty())}else{assert_eq!(writes.last(),Some(&(Register::Dart(0x1000),0)));assert_eq!(dart[0xc00/4]&1,0);assert_eq!(dart[0x1000/4],0)} }
}
#[test]fn coupled_fault_after_pte_before_flush_retains_exact_backing_and_first_image(){
 let(g,b,p)=setup();let v=View::create(g,&p,SCOPE).unwrap();b.inject.store(b.calls.load(Ordering::Acquire),Ordering::Release);let m=tests::memory(&p.account,0x800800000,policy::GRANULE);let weak=Arc::downgrade(&m);assert!(v.map(&p,m,0,policy::GRANULE,policy::GRANULE,3).is_err());assert!(weak.upgrade().is_some());assert_eq!(g.engine.lock().counts(),(2,1,policy::GRANULE));assert_eq!(g.engine.lock().phase(),policy::Phase::Sealed);let first=b.controller.evidence().unwrap();assert_eq!(first.raw[0],0x80a00005);assert_eq!(first.valid,0x3ff);let before=tests::io_counts(&b.device);g.fault_source(782);g.process_dying(&p);assert_eq!(tests::io_counts(&b.device),before);assert_eq!(b.controller.evidence().unwrap().raw,first.raw);
}
