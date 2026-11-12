use super::*;
use crate::owner::{Group,View,ColdDenyOnlyV1};
const DEADLINE:u64=1_000_000_000;

#[test] fn cold_all_advertised_sids_deny_every_address_without_roots_or_ptes(){
 let(mut e,d,a,l)=make();e.claim_cold_deny_only_v1(&l,DEADLINE,0).unwrap();
 assert_eq!(e.phase(),Phase::DenyOnly);assert_eq!(e.counts(),(0,0,0));
 assert_eq!(a.stats()[0],METADATA_BYTES);
 let h=d.lock().unwrap();assert_eq!(h.dart[0xc00/4],0xffff);
 for sid in 0..16 {assert_eq!(h.dart[0x1000/4+sid],0);assert_eq!(h.dart[0x1400/4+sid],0);
  // Source-qualified T8110 blocked-domain semantics, not disabled-stream semantics.
  for address in [0,GRANULE,MSI_START,u32::MAX as u64,u64::MAX]{
   let allowed=h.dart[0xc00/4]&(1<<sid)!=0 && (h.dart[0x1000/4+sid]&6!=0 || (h.dart[0x1000/4+sid]&1!=0 && translated(&h,address).is_some()));
   assert!(!allowed,"SID{sid}, {address:x}");
  }
 }
 assert!(h.ptes.is_empty());assert_eq!(h.table_calls,0);
 let expected:Vec<_>=(0..16).flat_map(|sid|[(Register::Dart(0x1000+sid*4),0),(Register::Dart(0x80),0x100+sid as u32)])
  .chain([(Register::Dart(0xc00),0xffff)])
  .chain((0..16).map(|sid|(Register::Dart(0x80),0x100+sid))).collect();
 assert_eq!(h.writes,expected);drop(h);
 let before=io_counts(&d);
 assert_eq!(e.map(&l,memory(&a,0x800800000,GRANULE),0,GRANULE,GRANULE,3),Err(Error::AccessDenied));
 assert_eq!(e.unmap(&l),Err(Error::NotSupported));
 e.seal(&Lease::new(8,1));e.seal(&Lease::new(7,2));assert_eq!(e.phase(),Phase::DenyOnly);
 e.seal(&l);e.seal(&l);assert_eq!(io_counts(&d),before);
 assert_eq!(e.claim(&l),Err(Error::Busy));assert_eq!(e.claim_cold_deny_only_v1(&l,DEADLINE,0),Err(Error::Busy));
 drop(e);assert_eq!(a.stats()[0],METADATA_BYTES);
}
#[test] fn cold_every_uncertain_mutation_and_owner_loss_seals_without_replay_or_reclaim(){
 for death in [false,true]{for n in 0..49{
  let(mut e,d,a,l)=make();if death{d.lock().unwrap().death_store=Some((n,l.clone()))}else{d.lock().unwrap().fail_store=Some(n)}
  assert!(e.claim_cold_deny_only_v1(&l,DEADLINE,0).is_err(),"{death} {n}");assert_eq!(e.phase(),Phase::Sealed);
  let before=io_counts(&d);assert_eq!(before.1,n+1);e.seal(&l);
  assert_eq!(e.claim(&l),Err(Error::Busy));assert_eq!(io_counts(&d),before);
  assert_eq!(a.stats()[0],METADATA_BYTES);drop(e);assert_eq!(a.stats()[0],METADATA_BYTES);
 }}
}
#[test] fn cold_original_deadline_and_clock_regression_are_sticky_without_closure_io(){
 for deadline in [0,1,LIMIT_NS+100]{let(mut e,d,_,l)=make();assert_eq!(e.claim_cold_deny_only_v1(&l,deadline,0),Err(Error::TimedOut));assert_eq!(io_counts(&d),(0,0));assert_eq!(e.phase(),Phase::Sealed);}
 let(mut e,d,_,l)=make();e.claim_cold_deny_only_v1(&l,DEADLINE,0).unwrap();let before=io_counts(&d);
 d.lock().unwrap().now=DEADLINE;assert_eq!(e.check_cold_deny_only_v1(&l),Err(Error::TimedOut));
 d.lock().unwrap().now=1;assert_eq!(e.check_cold_deny_only_v1(&l),Err(Error::AccessDenied));assert_eq!(io_counts(&d),before);
 let(mut e,d,_,l)=make();e.claim_cold_deny_only_v1(&l,DEADLINE,0).unwrap();d.lock().unwrap().now=0;
 assert_eq!(e.check_cold_deny_only_v1(&l),Err(Error::TimedOut));assert_eq!(e.phase(),Phase::Sealed);
 // Discovery and all snapshots consume the SAME deadline, even before stores.
 let(mut e,d,_,l)=make();assert_eq!(e.claim_cold_deny_only_v1(&l,100,0),Err(Error::TimedOut));assert!(d.lock().unwrap().writes.is_empty());
}
#[test] fn cold_guards_reject_foreign_contexts_bypass_remap_masks_and_topology(){
 for (offset,value) in [(0xc00,1),(0x1000,2),(0x103c,0x80),(0x1400,1),(0x143c,1),(0x200,1),(0x208,1),(0x104,1),(0x100,1<<31),(0x80,1<<31),(0,0),(0xc,0x200020)]{
  let(mut e,d,_,l)=make();d.lock().unwrap().dart[offset/4]=value;
  assert!(e.claim_cold_deny_only_v1(&l,DEADLINE,0).is_err());assert!(d.lock().unwrap().writes.is_empty());
 }
 for case in [4,7,8,9,10,14]{let(cpu,d,_) = diagnostic_setup(case);let mut e=Engine::new(cpu,J413);let l=Lease::new(7,1);
  assert!(e.claim_cold_deny_only_v1(&l,DEADLINE,0).is_err());assert!(d.lock().unwrap().writes.is_empty());}
}
#[test] fn cold_exact_process_same_group_arbitration_fault_and_charge_custody(){
 let(_,d,a,_)=make();let g=Box::leak(Box::new(Group::new(Engine::new(cpu_for(d.clone(),a.clone()),J413))));
 let p=crate::Process::new(a.clone());let other=crate::Process::new(a.clone());
 let v=ColdDenyOnlyV1::consume(g,&p,SCOPE,DEADLINE,0).unwrap();let before=io_counts(&d);
 assert_eq!(v.check(&other),Err(Error::AccessDenied));v.close_for(&other);v.check(&p).unwrap();
 assert!(matches!(View::create(g,&p,SCOPE),Err(Error::Busy)));g.fault();
 assert_eq!(v.check(&p),Err(Error::AccessDenied));drop(v);assert_eq!(io_counts(&d),before);assert_eq!(a.stats()[0],METADATA_BYTES);
 let(_,d,a,_)=make();let g=Box::leak(Box::new(Group::new(Engine::new(cpu_for(d.clone(),a.clone()),J413))));let p=crate::Process::new(a);
 let _legacy=View::create(g,&p,SCOPE).unwrap();assert!(matches!(ColdDenyOnlyV1::consume(g,&p,SCOPE,DEADLINE,0),Err(Error::Busy)));
}
#[test] fn cold_every_dart_read_and_poll_boundary_closes_on_error_clock_fault_or_power_loss(){
 let(mut e,d,_,l)=make();e.claim_cold_deny_only_v1(&l,DEADLINE,0).unwrap();
 let boundaries:Vec<_>=d.lock().unwrap().read_trace.iter().enumerate().filter_map(|(i,r)|matches!(r,Register::Dart(_)).then_some(i+1)).collect();
 for kind in 0..5 {for &at in &boundaries{
  let(mut e,d,a,l)=make();d.lock().unwrap().cold_boundary=Some((at,kind));
  assert!(e.claim_cold_deny_only_v1(&l,DEADLINE,0).is_err(),"{kind} {at}");assert_eq!(e.phase(),Phase::Sealed);
  let before=io_counts(&d);e.seal(&l);assert_eq!(e.claim_cold_deny_only_v1(&l,DEADLINE,0),Err(Error::Busy));assert_eq!(io_counts(&d),before);
  let charge=a.stats()[0];assert_eq!(charge,METADATA_BYTES);drop(e);assert_eq!(a.stats()[0],charge);
 }}
}
#[test] fn cold_deadline_expiry_after_every_mutation_and_stalled_poll_are_bounded(){
 for n in 0..49 {let(mut e,d,a,l)=make();d.lock().unwrap().cold_expire_store=Some(n);
  assert!(e.claim_cold_deny_only_v1(&l,DEADLINE,0).is_err());assert_eq!(e.phase(),Phase::Sealed);
  assert_eq!(d.lock().unwrap().writes.len(),n+1);assert_eq!(a.stats()[0],METADATA_BYTES);
 }
 let(mut e,d,_,l)=make();{let mut h=d.lock().unwrap();h.cold_busy=true;h.clock_step=0;}
 assert_eq!(e.claim_cold_deny_only_v1(&l,DEADLINE,0),Err(Error::TimedOut));assert_eq!(e.phase(),Phase::Sealed);
 assert_eq!(d.lock().unwrap().writes.len(),2);assert!(d.lock().unwrap().reads<200_000);
}
#[test] fn cold_each_sid_foreign_root_bypass_and_remap_refuses_before_store(){
 for sid in 0..16 {for (offset,value) in [(0x1000+sid*4,2),(0x1000+sid*4,4),(0x1000+sid*4,0x80),(0x1400+sid*4,1)]{
  let(mut e,d,_,l)=make();d.lock().unwrap().dart[offset/4]=value;
  assert!(e.claim_cold_deny_only_v1(&l,DEADLINE,0).is_err());assert_eq!(io_counts(&d).1,0);
 }}
}
#[test] fn cold_coupled_reentrant_group_fault_at_every_commit_cannot_reopen_or_disable(){
 for n in 0..49 {
  let(_,d,a,_)=make();let g:&'static Group<Cpu>=Box::leak(Box::new(Group::new(Engine::new(cpu_for(d.clone(),a.clone()),J413))));
  let p=crate::Process::new(a.clone());d.lock().unwrap().cold_callback=Some((n,Arc::new(move||g.fault())));
  assert!(ColdDenyOnlyV1::consume(g,&p,SCOPE,DEADLINE,0).is_err());
  assert_eq!(io_counts(&d).1,n+1);assert!(d.lock().unwrap().writes.iter().all(|(r,_)|*r!=Register::Dart(0xc20)));
  let before=io_counts(&d);g.fault();g.process_dying(&p);assert_eq!(io_counts(&d),before);
  assert!(matches!(View::create(g,&p,SCOPE),Err(Error::Busy)));assert_eq!(a.stats()[0],METADATA_BYTES);
 }
}
#[test] fn cold_legacy_fault_boundary_is_refused_without_consuming_or_reading(){
 struct Legacy;
 impl crate::owner::Boundary for Legacy {
  fn closed(&self){panic!("legacy close")}
  fn faulted(&self,_:u32){panic!("legacy fault")}
  fn qualified(&self)->Result<(),Error>{panic!("legacy qualification")}
 }
 static B:Legacy=Legacy;
 let(_,d,a,_)=make();let g=Box::leak(Box::new(Group::with_boundary(Engine::new(cpu_for(d.clone(),a.clone()),J413),&B)));
 let p=crate::Process::new(a);assert!(matches!(ColdDenyOnlyV1::consume(g,&p,SCOPE,DEADLINE,0),Err(Error::NotSupported)));
 assert_eq!(io_counts(&d),(0,0));
}
