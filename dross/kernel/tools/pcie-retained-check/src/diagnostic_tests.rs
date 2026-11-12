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
#[test]fn actual365_control_and_diagnostic_have_identical_admission_reads_stores_and_custody(){
 for case in 0..15{let(cpu,d,a)=diagnostic_setup(case);let mut candidate=new::Engine::new(cpu,new::J413);let result=candidate.claim(&new::Lease::new(7,1));let trace=diagnostic_observed(&d);let used=a.stats()[0];
  let(cpu,d,a)=diagnostic_setup(case);let mut baseline=old::Engine::new(cpu,old::J413);let control=baseline.claim(&old::Lease::new(7,1));assert_eq!(result,control,"case{case}");assert_eq!(trace,diagnostic_observed(&d),"all MMIO reads/stores and clock calls case{case}");assert_eq!(used,a.stats()[0],"account custody case{case}");
 }
}
#[test]fn root_status_change_during_absent_scan_remains_busy_with_distinct_cached_manifests(){
 for(case,offset,old)in[(1,4,0x00100002),(2,0x1c,0)]{
  let(cpu,_,_)=diagnostic_setup(case);let mut e=new::Engine::new(cpu,new::J413);assert_eq!(e.claim(&new::Lease::new(7,1)),Err(Error::Busy));let t=e.diagnostic();let r=t.first.unwrap();
  assert_eq!((r.stage,r.snapshot,r.rule),(Stage::ConfigRepeat,1,Rule::Manifest));assert_eq!(r.register,Some(new::Register::Config(0,offset)));assert!(r.values);assert_eq!(r.expected,old);assert_eq!(r.observed,old|(1<<29));assert_eq!(r.mask,u32::MAX as u64);assert_eq!((r.stores,t.attempts),(0,0));
 }
}
#[test]fn status_already_present_in_both_manifests_passes_without_synthetic_difference(){let(cpu,_,_)=diagnostic_setup(3);let mut e=new::Engine::new(cpu,new::J413);e.claim(&new::Lease::new(7,1)).unwrap();assert!(e.diagnostic().first.is_none());}
#[test]fn post_publication_refusal_counts_initial_and_containment_stores_separately(){let(cpu,_,_)=diagnostic_setup(11);let mut e=new::Engine::new(cpu,new::J413);assert_eq!(e.claim(&new::Lease::new(7,1)),Err(Error::Busy));let t=e.diagnostic();let r=t.first.unwrap();assert_eq!((r.stage,r.snapshot),(Stage::Owned,2));assert_eq!(r.register,Some(new::Register::Dart(0x103c)));assert_eq!((r.expected,r.observed),(1,2));assert_eq!((r.stores,t.attempts),(7,9));}
#[test]fn uncertain_store_attempt_is_counted_before_error_and_first_refusal_survives_seal(){let(cpu,_,_)=diagnostic_setup(12);let mut e=new::Engine::new(cpu,new::J413);assert_eq!(e.claim(&new::Lease::new(7,1)),Err(Error::TimedOut));let t=e.diagnostic();let r=t.first.unwrap();assert_eq!((r.stage,r.rule,r.register),(Stage::Install,Rule::Write,Some(new::Register::Dart(0xc20))));assert!(!r.values);assert_eq!((r.stores,t.attempts),(1,3));}
