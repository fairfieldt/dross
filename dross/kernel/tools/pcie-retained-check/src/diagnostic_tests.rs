use crate::{baseline::policy as old,policy as new,trace::{Stage,Rule},tests::{Cpu,Memory,Table,diagnostic_setup,diagnostic_observed}};
use std::sync::Arc;
use dross_abi::Error;
fn reg(r:old::Register)->new::Register{match r{old::Register::Power(o)=>new::Register::Power(o),old::Register::Port(o)=>new::Register::Port(o),old::Register::Config(r,o)=>new::Register::Config(r,o),old::Register::Dart(o)=>new::Register::Dart(o)}}
impl old::Backend for Cpu{
 type Memory=Arc<Memory>;type Table=Table;type Charge=crate::account::Charge;
 fn now(&mut self)->u64{new::Backend::now(self)}
 fn read(&mut self,r:old::Register)->Result<u32,Error>{new::Backend::read(self,reg(r))}
 fn store(&mut self,r:old::Register,v:u32)->Result<(),Error>{new::Backend::store(self,reg(r),v)}
 fn metadata(&mut self,b:u64)->Result<Self::Charge,Error>{new::Backend::metadata(self,b)}
 fn table(&mut self,i:usize,c:u64)->Result<Table,Error>{new::Backend::table(self,i,c)}
 fn table_index(t:&Table)->usize{<Self as new::Backend>::table_index(t)}
 fn table_physical(t:&Table)->u64{<Self as new::Backend>::table_physical(t)}
 fn pte(&mut self,t:&Table,i:usize,v:u64){new::Backend::pte(self,t,i,v)}
 fn barrier(&mut self){new::Backend::barrier(self)}
 fn contiguous(m:&Arc<Memory>,o:u64,l:u64)->Option<u64>{<Self as new::Backend>::contiguous(m,o,l)}
}
// The guard registers: `live` (power words and port state) and the function identities `fixed` adds.
const LIVE:[new::Register;8]=[new::Register::Power(0x198),new::Register::Power(0x1a8),new::Register::Power(0x348),new::Register::Power(0x400),new::Register::Port(0x800),new::Register::Port(0x804),new::Register::Port(0x814),new::Register::Port(0x208)];
const IDS:[new::Register;7]=[new::Register::Config(0,0),new::Register::Config(0,4),new::Register::Config(0x100,0),new::Register::Config(0x100,4),new::Register::Config(0x101,0),new::Register::Config(0x101,4),new::Register::Config(0,0x18)];
// Since the reads of a snapshot or of discovery share one full check at each end (core.rs `Access::block`), the
// guard reads differ from the reviewed baseline's. What must not change: every other read, in order, every store,
// and that each read is preceded by at least the live check. The successor's own additions are the one initial
// 256-ID discovery pass and one ERROR_MASK (DART 0x104) read per snapshot; both are checked, then removed.
fn guarded(t:&[new::Register]){
 for(i,r)in t.iter().enumerate(){
  if LIVE.contains(r)||IDS.contains(r){continue}
  assert!(i>=8&&t[i-8..i]==LIVE||i>=15&&t[i-15..i-7]==LIVE&&t[i-7..i]==IDS,"read {i} {r:?} without a live check before it");
 }
}
fn payload(t:&[new::Register])->Vec<new::Register>{t.iter().copied().filter(|r|!LIVE.contains(r)&&!IDS.contains(r)).collect()}
fn successor_payload(t:&[new::Register])->Vec<new::Register>{
 guarded(t);
 let mut p=payload(t);
 // Discovery reads ID words 0x100..=0x1ff in order; 0x100 and 0x101 are guard registers, already removed.
 let discovery:Vec<_>=(0x102..=0x1ffu16).map(|rid|new::Register::Config(rid,0)).collect();
 assert_eq!(&p[..discovery.len()],&discovery[..],"discovery first, every ID in order");
 p.drain(..discovery.len());
 p.retain(|r|*r!=new::Register::Dart(0x104));
 p
}
#[test]fn actual365_matrix_changes_only_self_generated_status_admission(){
 for case in 0..15{let(cpu,d,a)=diagnostic_setup(case);let mut candidate=new::Engine::new(cpu,new::J413);let result=candidate.claim(&new::Lease::new(7,1));let trace=diagnostic_observed(&d);let used=a.stats()[0];
  let(cpu,d,a)=diagnostic_setup(case);let mut baseline=old::Engine::new(cpu,old::J413);let control=baseline.claim(&old::Lease::new(7,1));
  if matches!(case,1|2){assert_eq!(control,Err(Error::Busy));assert_eq!(result,Ok(()));assert!(candidate.diagnostic().first.is_none());assert_eq!(trace.1.len(),7);assert_eq!(diagnostic_observed(&d).1.len(),0);}
  else{assert_eq!(result,control,"admission case{case}");assert_eq!(trace.1,diagnostic_observed(&d).1,"control stores case{case}");assert_eq!(used,a.stats()[0],"account custody case{case}");
   if !matches!(case,13|14){let prior=diagnostic_observed(&d);
    assert_eq!(successor_payload(&trace.0),payload(&prior.0),"same device reads in the same order, case{case}");
    assert_eq!(trace.2,prior.2,"same device state case{case}");
    // Discovery's own cost is the successor's one addition: two full checks and 256 live-checked reads.
    let discovery=(30+256*9)*2;
    assert!(trace.3<=prior.3+discovery,"no more clock calls than the baseline and discovery, case{case}: {} > {}+{discovery}",trace.3,prior.3);
   }
  }
 }
}
#[test]fn actual49_self_set_status_old_busy_new_claim_preserves_both_full_raw_manifests(){
 for(case,offset,old)in[(1,4,0x00100002),(2,0x1c,0)]{
  let(cpu,d,_)=diagnostic_setup(case);let mut previous=old::Engine::new(cpu,old::J413);assert_eq!(previous.claim(&old::Lease::new(7,1)),Err(Error::Busy));assert!(diagnostic_observed(&d).1.is_empty());
  let(cpu,d,_)=diagnostic_setup(case);let mut e=new::Engine::new(cpu,new::J413);e.claim(&new::Lease::new(7,1)).unwrap();assert!(e.diagnostic().first.is_none());assert_eq!(diagnostic_observed(&d).1.len(),7);
  if offset==0x1c{assert_eq!(crate::tests::secondary_status(&d),old|(1<<29));}
 }
}
#[test]fn later_status_clear_and_toggle_remain_exact_busy_even_when_probes_reassert(){
 for(case,observed)in[(0,0),(1,0x60000000)]{let(cpu,d,_)=crate::tests::late_setup(case);let mut e=new::Engine::new(cpu,new::J413);assert_eq!(e.claim(&new::Lease::new(7,1)),Err(Error::Busy));let t=e.diagnostic();let r=t.first.unwrap();
  assert_eq!((r.stage,r.snapshot,r.rule),(Stage::ConfigRepeat,1,Rule::Manifest));assert_eq!(r.register,Some(new::Register::Config(0,0x1c)));assert!(r.values);assert_eq!((r.expected,r.mask,r.observed),(0x20000000,u32::MAX as u64,observed));assert_eq!((r.stores,t.attempts),(0,0));assert!(diagnostic_observed(&d).1.is_empty());
  if case==0{assert_eq!(crate::tests::secondary_status(&d),0x20000000,"later probes reasserted, but cached second manifest still records0");}
 }
}
#[test]fn later_command_window_route_known_function_new_responder_and_ari_still_refuse(){
 for case in 2..8{let(cpu,d,_)=crate::tests::late_setup(case);let mut e=new::Engine::new(cpu,new::J413);assert!(e.claim(&new::Lease::new(7,1)).is_err(),"case{case}");assert!(diagnostic_observed(&d).1.is_empty(),"case{case}");}
}
#[test]fn discovery_unknown_id_has_cached_exact_stage_register_without_store(){let(cpu,d,_)=diagnostic_setup(14);let mut e=new::Engine::new(cpu,new::J413);assert_eq!(e.claim(&new::Lease::new(7,1)),Err(Error::NotSupported));let t=e.diagnostic();let r=t.first.unwrap();assert_eq!((r.stage,r.snapshot,r.rule),(Stage::Discovery,0,Rule::Equal));assert_eq!(r.register,Some(new::Register::Config(0x1ff,0)));assert_eq!((r.expected,r.mask,r.observed),(u32::MAX as u64,u32::MAX as u64,0));assert!(r.values);assert_eq!((r.stores,t.attempts),(0,0));assert!(diagnostic_observed(&d).1.is_empty());}
#[test]fn initial_presweep_cost_is_bounded_and_uses_original_deadline(){
 use std::time::Instant;
 let(cpu,d,_)=diagnostic_setup(0);let mut previous=old::Engine::new(cpu,old::J413);let start=Instant::now();previous.claim(&old::Lease::new(7,1)).unwrap();let old_ns=start.elapsed().as_nanos();let before=diagnostic_observed(&d);
 let(cpu,d,_)=diagnostic_setup(0);let mut e=new::Engine::new(cpu,new::J413);let start=Instant::now();e.claim(&new::Lease::new(7,1)).unwrap();let new_ns=start.elapsed().as_nanos();let after=diagnostic_observed(&d);
 // Discovery included, the claim now reads fewer registers and calls the clock less than the baseline did.
 assert!(after.0.len()<before.0.len()&&after.3<before.3);assert_eq!(after.1,before.1);
 println!("PRESWEEP_CPU_COST old_ns={old_ns} new_ns={new_ns} reads old={} new={} clock calls old={} new={}",before.0.len(),after.0.len(),before.3,after.3);
 // One deadline covers discovery and both snapshots. Discovery makes about a seventh of the clock calls; a clock
 // that lasts all but half of them refuses, where a deadline renewed after discovery would admit.
 let discovery=(30+256*9)*2;
 let step=new::LIMIT_NS/(after.3-discovery/2);let(cpu,d,_)=diagnostic_setup(0);crate::tests::set_clock_step(&d,step);let mut e=new::Engine::new(cpu,new::J413);assert_eq!(e.claim(&new::Lease::new(7,1)),Err(Error::TimedOut));assert_eq!(e.diagnostic().first.unwrap().rule,Rule::Clock);
 let step=new::LIMIT_NS/(after.3+16);let(cpu,d,_)=diagnostic_setup(0);crate::tests::set_clock_step(&d,step);let mut e=new::Engine::new(cpu,new::J413);assert_eq!(e.claim(&new::Lease::new(7,1)),Ok(()));
}
#[test]fn status_already_present_in_both_manifests_passes_without_synthetic_difference(){let(cpu,_,_)=diagnostic_setup(3);let mut e=new::Engine::new(cpu,new::J413);e.claim(&new::Lease::new(7,1)).unwrap();assert!(e.diagnostic().first.is_none());}
#[test]fn post_publication_refusal_counts_initial_and_containment_stores_separately(){let(cpu,_,_)=diagnostic_setup(11);let mut e=new::Engine::new(cpu,new::J413);assert_eq!(e.claim(&new::Lease::new(7,1)),Err(Error::Busy));let t=e.diagnostic();let r=t.first.unwrap();assert_eq!((r.stage,r.snapshot),(Stage::Owned,2));assert_eq!(r.register,Some(new::Register::Dart(0x103c)));assert_eq!((r.expected,r.observed),(1,2));assert_eq!((r.stores,t.attempts),(7,9));}
#[test]fn uncertain_store_attempt_is_counted_before_error_and_first_refusal_survives_seal(){let(cpu,_,_)=diagnostic_setup(12);let mut e=new::Engine::new(cpu,new::J413);assert_eq!(e.claim(&new::Lease::new(7,1)),Err(Error::TimedOut));let t=e.diagnostic();let r=t.first.unwrap();assert_eq!((r.stage,r.rule,r.register),(Stage::Install,Rule::Write,Some(new::Register::Dart(0xc20))));assert!(!r.values);assert_eq!((r.stores,t.attempts),(1,3));}
