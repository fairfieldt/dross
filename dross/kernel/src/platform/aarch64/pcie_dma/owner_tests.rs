use super::*;
use crate::tests::{make,memory,io_counts,disable_power,owner_ran,released_to_baseline,fail_store_after,link_stuck,link_trained,port_reset_ignored,reset_silent,next_owner_cold_path};
use crate::policy::{Phase,GRANULE};
use ::core::sync::atomic::Ordering;
fn setup()->(&'static Group<crate::tests::Cpu>,Arc<Process>,Arc<std::sync::Mutex<crate::tests::Device>>){
 let(e,d,a,_)=make();(Box::leak(Box::new(Group::new(e))),Process::new(a),d)
}
#[test]fn event_before_publication_refuses_forever_without_device_read(){
 let(g,p,d)=setup();g.fault();assert!(matches!(View::create(g,&p,SCOPE),Err(Error::AccessDenied)));
 assert_eq!(io_counts(&d),(0,0));assert_eq!(p.account.stats()[0],0);
 let q=Process::new(p.account.clone());assert!(matches!(View::create(g,&q,SCOPE),Err(Error::Busy)));
}
#[test]fn process_already_dying_never_publishes_or_touches_device(){
 let(g,p,d)=setup();p.dying.store(true,Ordering::Release);
 assert!(matches!(View::create(g,&p,SCOPE),Err(Error::AccessDenied)));assert!(g.owner().is_none());assert_eq!(io_counts(&d),(0,0));
}
#[test]fn exact_owner_cannot_be_replaced_or_poisoned_by_foreign_close(){
 let(g,p,d)=setup();let v=View::create(g,&p,SCOPE).unwrap();let q=Process::new(p.account.clone());
 let before=io_counts(&d);v.close_for(&q);g.process_dying(&q);
 assert_eq!(v.authorize(&p),Ok(()));assert_eq!(v.authorize(&q),Err(Error::AccessDenied));assert_eq!(io_counts(&d),before);
 assert!(matches!(View::create(g,&q,SCOPE),Err(Error::Busy)));v.map(&p,memory(&p.account,0x800800000,GRANULE),0,GRANULE,GRANULE,3).unwrap();
}
#[test]fn callback_after_final_success_under_gate_repairs_before_return(){
 let(g,p,d)=setup();let v=View::create(g,&p,SCOPE).unwrap();let m=memory(&p.account,0x800800000,GRANULE);let weak=Arc::downgrade(&m);
 let result=g.run(&v.lease,|e|{
  e.map(&v.lease,m,0,GRANULE,GRANULE,3)?;let before=io_counts(&d);
  g.process_dying(&p); // Same-thread reentrant callback sees held Gate.
  assert_eq!(io_counts(&d),before);Ok(())
 });
 // Death detaches the owner; the View's last handle closing seals, proves the stop and releases.
 assert_eq!(result,Ok(()));assert_eq!(v.authorize(&p),Err(Error::AccessDenied));
 drop(v);assert_eq!(g.engine.lock().phase(),Phase::Fresh);assert!(weak.upgrade().is_none());assert!(released_to_baseline(&d));
}
#[test]fn handed_over_view_passes_to_its_next_holder_without_closing(){
 let(g,p,d)=setup();let v=View::create(g,&p,SCOPE).unwrap();v.map(&p,memory(&p.account,0x800800000,GRANULE),0,GRANULE,GRANULE,3).unwrap();
 let q=Process::new(p.account.clone());v.adopt(&q);assert_eq!(v.authorize(&q),Err(Error::AccessDenied)); // The owner still lives.
 let before=io_counts(&d);p.dying.store(true,Ordering::Release);g.process_dying(&p);assert_eq!(io_counts(&d),before);
 assert_eq!(v.authorize(&p),Err(Error::AccessDenied));assert_ne!(g.engine.lock().phase(),Phase::Sealed);
 let dying=Process::new(p.account.clone());dying.dying.store(true,Ordering::Release);v.adopt(&dying);assert_eq!(v.authorize(&dying),Err(Error::AccessDenied));
 v.adopt(&q);assert_eq!(v.authorize(&q),Ok(()));v.map(&q,memory(&q.account,0x800800000,GRANULE),0,GRANULE,2*GRANULE,3).unwrap();
 let r=Process::new(p.account.clone());v.adopt(&r);assert_eq!(v.authorize(&r),Err(Error::AccessDenied));
 assert!(matches!(View::create(g,&r,SCOPE),Err(Error::Busy)));drop(v);assert_eq!(g.engine.lock().phase(),Phase::Fresh);assert!(released_to_baseline(&d));
}
// Was exact_handle_close_and_process_death_preserve_custody_without_restart: a View's last close now proves the
// stop and releases (owner.rs `release`), so the next process claims a fresh generation.
#[test]fn exact_handle_close_and_process_death_release_to_the_next_generation(){
 for via_death in [false,true]{let(g,p,d)=setup();let v=View::create(g,&p,SCOPE).unwrap();let m=memory(&p.account,0x800800000,GRANULE);let weak=Arc::downgrade(&m);
  v.map(&p,m,0,GRANULE,GRANULE,3).unwrap();owner_ran(&d);
  if via_death{p.dying.store(true,Ordering::Release);g.process_dying(&p)}else{v.close_for(&p)}
  drop(v);assert!(weak.upgrade().is_none());assert_eq!(g.engine.lock().phase(),Phase::Fresh);assert!(released_to_baseline(&d));
  assert_eq!(p.account.stats()[0],0,"tables, metadata and mapped memory all freed");
  next_owner_cold_path(&d);let q=Process::new(p.account.clone());let next=View::create(g,&q,SCOPE).unwrap();assert_eq!(next.lease.epoch,2);
  next.map(&q,memory(&q.account,0x800800000,GRANULE),0,GRANULE,GRANULE,3).unwrap();
  assert!(matches!(View::create(g,&Process::new(p.account.clone()),SCOPE),Err(Error::Busy)));
 }
}
#[test]fn off_clock_fault_latches_without_dart_store_and_never_reopens(){
 let(g,p,d)=setup();let v=View::create(g,&p,SCOPE).unwrap();disable_power(&d);let(_,writes)=io_counts(&d);g.fault();
 assert_eq!(io_counts(&d).1,writes);assert_eq!(g.engine.lock().phase(),Phase::Sealed);assert_eq!(v.authorize(&p),Err(Error::AccessDenied));
}
#[test]fn permanent_process_dying_publication_excludes_actual_claim_method(){
 let(g,p,d)=setup();let threads=p.threads.lock();
 let q=p.clone();let worker=std::thread::spawn(move||View::create(g,&q,SCOPE).map(|_|()));
 p.dying.store(true,Ordering::Release);drop(threads);
 assert_eq!(worker.join().unwrap(),Err(Error::AccessDenied));assert_eq!(io_counts(&d),(0,0));assert!(g.owner().is_none());
}
#[test]fn diagnostic_reporter_runs_after_engine_unlock_without_device_rereads(){let(g,p,d)=setup();let _v=View::create(g,&p,SCOPE).unwrap();let before=io_counts(&d);g.report(|trace|{assert!(g.engine.try_lock().is_some());assert!(trace.first.is_none());});assert_eq!(io_counts(&d),before);}

#[test]fn rejected_owner_diagnostic_never_waits_for_same_context_engine(){
 let(g,p,d)=setup();let _view=View::create(g,&p,SCOPE).unwrap();let before=io_counts(&d);let(tx,rx)=std::sync::mpsc::channel();
 let worker=std::thread::spawn(move||{let _held=g.engine.lock();
  for(device,expected)in[(SCOPE,Error::Busy),(0,Error::NotFound)]{
   let(error,trace)=View::create_diagnosed(g,&p,device).err().unwrap();assert_eq!(error,expected);let first=trace.first.unwrap();assert_eq!((first.stage,first.rule),(crate::trace::Stage::Owner,crate::trace::Rule::Unavailable));assert!(!first.values);
  }
  p.dying.store(true,Ordering::Release);let(error,trace)=View::create_diagnosed(g,&p,SCOPE).err().unwrap();assert_eq!(error,Error::AccessDenied);assert_eq!(trace.first.unwrap().rule,crate::trace::Rule::Unavailable);
  g.report(|t|assert_eq!(t.first.unwrap().rule,crate::trace::Rule::Unavailable));assert_eq!(io_counts(&d),before);tx.send(()).unwrap();
 });
 // A deliberately blocking-report control must fail promptly, not hang Cargo.
 rx.recv_timeout(std::time::Duration::from_millis(500)).expect("diagnostic waited for its own Engine Gate");worker.join().unwrap();
}

#[test]fn release_never_follows_a_fault_or_a_failed_proof(){
 // A fault event keeps everything until reset.
 let(g,p,d)=setup();let v=View::create(g,&p,SCOPE).unwrap();let m=memory(&p.account,0x800800000,GRANULE);let weak=Arc::downgrade(&m);
 v.map(&p,m,0,GRANULE,GRANULE,3).unwrap();g.fault();drop(v);
 assert_eq!(g.engine.lock().phase(),Phase::Sealed);assert!(weak.upgrade().is_some());let _=d;
 assert!(matches!(View::create(g,&Process::new(p.account.clone()),SCOPE),Err(Error::AccessDenied|Error::Busy)));
 // Power or clocks off when the View closes: no proof, so the seal stays.
 let(g,p,d)=setup();let v=View::create(g,&p,SCOPE).unwrap();let m=memory(&p.account,0x800800000,GRANULE);let weak=Arc::downgrade(&m);
 v.map(&p,m,0,GRANULE,GRANULE,3).unwrap();disable_power(&d);drop(v);
 assert_eq!(g.engine.lock().phase(),Phase::Sealed);assert!(weak.upgrade().is_some());
 assert!(matches!(View::create(g,&Process::new(p.account.clone()),SCOPE),Err(Error::Busy)));
 // A failed store anywhere in the release keeps the seal and the tables.
 for n in 0..14{let(g,p,d)=setup();let v=View::create(g,&p,SCOPE).unwrap();let m=memory(&p.account,0x800800000,GRANULE);let weak=Arc::downgrade(&m);
  v.map(&p,m,0,GRANULE,GRANULE,3).unwrap();owner_ran(&d);v.close_for(&p);
  // close_for sealed (two DART stores); the release's stores follow.
  fail_store_after(&d,n);drop(v);
  assert_eq!(g.engine.lock().phase(),Phase::Sealed,"store {n}");assert!(weak.upgrade().is_some(),"store {n}");
  assert!(matches!(View::create(g,&Process::new(p.account.clone()),SCOPE),Err(Error::Busy)),"store {n}");
 }
}
#[test]fn a_handed_over_view_is_not_released_while_its_handle_lives(){
 let(g,p,d)=setup();let v=View::create(g,&p,SCOPE).unwrap();v.map(&p,memory(&p.account,0x800800000,GRANULE),0,GRANULE,GRANULE,3).unwrap();
 p.dying.store(true,Ordering::Release);g.process_dying(&p);let before=io_counts(&d);
 assert!(matches!(View::create(g,&Process::new(p.account.clone()),SCOPE),Err(Error::Busy)));
 assert_eq!(io_counts(&d),before);assert_eq!(g.engine.lock().phase(),Phase::Active);drop(v);assert_eq!(g.engine.lock().phase(),Phase::Fresh);
}
#[test]fn release_resets_the_endpoint_by_a_secondary_bus_reset_or_the_port_reset_or_keeps_the_seal(){
 // (a) The secondary bus reset raises the link-down event: released, the root port untouched by a port reset.
 let(g,p,d)=setup();let v=View::create(g,&p,SCOPE).unwrap();v.map(&p,memory(&p.account,0x800800000,GRANULE),0,GRANULE,GRANULE,3).unwrap();
 owner_ran(&d);drop(v);assert_eq!(g.engine.lock().phase(),Phase::Fresh);assert!(released_to_baseline(&d));
 let log=g.engine.lock().reset_log();assert_eq!(log.count,3,"before, secondary bus reset, after");
 // (b) No event: the root port held in reset proves it, and its cleared bus numbers and windows are restored.
 let(g,p,d)=setup();let v=View::create(g,&p,SCOPE).unwrap();v.map(&p,memory(&p.account,0x800800000,GRANULE),0,GRANULE,GRANULE,3).unwrap();
 owner_ran(&d);link_stuck(&d);drop(v);assert_eq!(g.engine.lock().phase(),Phase::Fresh);assert!(released_to_baseline(&d));
 assert_eq!(g.engine.lock().reset_log().steps[2].0,crate::policy::ResetStep::PortInReset);
 // Neither proven: nothing is freed and the group stays sealed.
 let(g,p,d)=setup();let v=View::create(g,&p,SCOPE).unwrap();let m=memory(&p.account,0x800800000,GRANULE);let weak=Arc::downgrade(&m);
 v.map(&p,m,0,GRANULE,GRANULE,3).unwrap();owner_ran(&d);link_stuck(&d);port_reset_ignored(&d);drop(v);
 assert_eq!(g.engine.lock().phase(),Phase::Sealed);assert!(weak.upgrade().is_some());
 assert!(matches!(View::create(g,&Process::new(p.account.clone()),SCOPE),Err(Error::Busy)));
 // The port reset holds but the link shows nothing: the register took the write, the chip may not have reset.
 let(g,p,d)=setup();let v=View::create(g,&p,SCOPE).unwrap();v.map(&p,memory(&p.account,0x800800000,GRANULE),0,GRANULE,GRANULE,3).unwrap();
 owner_ran(&d);link_stuck(&d);reset_silent(&d);drop(v);assert_eq!(g.engine.lock().phase(),Phase::Sealed);
}

/// A boundary with a registered dependent (Bluetooth in its own process).
struct DependentBoundary{registered:AtomicBool,signals:std::sync::atomic::AtomicUsize}
impl Boundary for DependentBoundary{fn cold_supported(&self)->bool{true}fn released(&self)->bool{true}fn closed(&self){}fn faulted(&self,_:u32){}fn qualified(&self)->Result<(),Error>{Ok(())}
 fn dependent_signal(&self)->bool{if self.registered.load(Ordering::Acquire){self.signals.fetch_add(1,Ordering::AcqRel);true}else{false}}}
fn dependent_setup()->(&'static Group<crate::tests::Cpu>,Arc<Process>,Arc<std::sync::Mutex<crate::tests::Device>>,&'static DependentBoundary){
 let(e,d,a,_)=make();let b:&'static DependentBoundary=Box::leak(Box::new(DependentBoundary{registered:AtomicBool::new(true),signals:Default::default()}));
 (Box::leak(Box::new(Group::with_boundary(e,b))),Process::new(a),d,b)
}
#[test]fn a_dependent_is_signalled_with_the_link_up_and_the_release_finishes_at_its_ack(){
 let(g,p,d,b)=dependent_setup();let v=View::create(g,&p,SCOPE).unwrap();let m=memory(&p.account,0x800800000,GRANULE);let weak=Arc::downgrade(&m);
 v.map(&p,m,0,GRANULE,GRANULE,3).unwrap();owner_ran(&d);drop(v);
 // First half only: DMA stopped at the bridge and the DART reset, but the link still trained and nothing freed.
 assert_eq!(b.signals.load(Ordering::Acquire),1);assert!(g.release_pending());assert!(link_trained(&d));
 assert_eq!(g.engine.lock().phase(),Phase::Sealed);assert!(weak.upgrade().is_some());
 assert!(matches!(View::create(g,&Process::new(p.account.clone()),SCOPE),Err(Error::Busy)));
 assert_eq!(g.finish_release(),Ok(()));assert!(!g.release_pending());assert_eq!(g.finish_release(),Err(Error::InvalidArgs));
 assert_eq!(g.engine.lock().phase(),Phase::Fresh);assert!(released_to_baseline(&d));assert!(weak.upgrade().is_none());
 next_owner_cold_path(&d);View::create(g,&Process::new(p.account.clone()),SCOPE).unwrap();
}
#[test]fn a_fault_while_waiting_for_the_dependent_keeps_the_seal(){
 let(g,p,d,_)=dependent_setup();let v=View::create(g,&p,SCOPE).unwrap();v.map(&p,memory(&p.account,0x800800000,GRANULE),0,GRANULE,GRANULE,3).unwrap();
 owner_ran(&d);drop(v);assert!(g.release_pending());g.fault();
 assert_eq!(g.finish_release(),Err(Error::AccessDenied));assert_eq!(g.engine.lock().phase(),Phase::Sealed);assert!(link_trained(&d));
}
#[test]fn with_no_live_dependent_the_release_finishes_at_once(){
 let(g,p,d,b)=dependent_setup();b.registered.store(false,Ordering::Release);let v=View::create(g,&p,SCOPE).unwrap();
 v.map(&p,memory(&p.account,0x800800000,GRANULE),0,GRANULE,GRANULE,3).unwrap();owner_ran(&d);drop(v);
 assert!(!g.release_pending());assert_eq!(g.engine.lock().phase(),Phase::Fresh);assert!(released_to_baseline(&d));
}
#[test]fn group_state_tells_a_restarted_owner_when_the_link_is_free(){
 use dross_abi::pcie_dependent as s;
 let(g,p,d,_)=dependent_setup();assert_eq!(g.state(),s::GROUP_FREE);
 let v=View::create(g,&p,SCOPE).unwrap();v.map(&p,memory(&p.account,0x800800000,GRANULE),0,GRANULE,GRANULE,3).unwrap();
 assert_eq!(g.state(),s::GROUP_OWNED);owner_ran(&d);drop(v);
 assert_eq!(g.state(),s::GROUP_WAITING,"the link stays up until the dependent acks");
 g.finish_release().unwrap();assert_eq!(g.state(),s::GROUP_FREE);
 // A fault keeps it sealed: a restarted owner must leave the link alone.
 let(g,p,d,_)=dependent_setup();let v=View::create(g,&p,SCOPE).unwrap();v.map(&p,memory(&p.account,0x800800000,GRANULE),0,GRANULE,GRANULE,3).unwrap();
 owner_ran(&d);g.fault();drop(v);assert_eq!(g.state(),s::GROUP_SEALED);
}
