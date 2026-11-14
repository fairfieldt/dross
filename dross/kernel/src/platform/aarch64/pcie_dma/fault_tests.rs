use super::*;
use crate::board::{aic_bindings::Table,irqsave::test_flags};
use std::sync::{Arc,Barrier};
struct Hardware{power:bool,dart:[u32;4096],reads:usize,dart_reads:usize,writes:[(u16,u32);32],n:usize,fail_read:Option<usize>,panic_read:Option<usize>,fail_store:bool,enter:Option<Arc<Barrier>>,release:Option<Arc<Barrier>>}
#[derive(Clone)]struct CpuIo(Arc<spin::Mutex<Hardware>>);
impl Io for CpuIo{
 fn now(&mut self)->u64{100}
 fn power(&mut self,_:usize)->Result<u32,Error>{assert_eq!(test_flags()&0xc0,0xc0);let mut h=self.0.lock();h.reads+=1;Ok(if h.power{255}else{0})}
 fn port(&mut self,_:u16)->Result<u32,Error>{assert_eq!(test_flags()&0xc0,0xc0);self.0.lock().reads+=1;Ok(1)}
 fn dart(&mut self,o:u16)->Result<u32,Error>{assert_eq!(test_flags()&0xc0,0xc0);let mut h=self.0.lock();let n=h.dart_reads;h.dart_reads+=1;if h.panic_read==Some(n){panic!("injected CPU read unwind")}if h.fail_read==Some(n){return Err(Error::TimedOut)}Ok(h.dart[o as usize/4])}
 fn store(&mut self,o:u16,v:u32)->Result<(),Error>{assert_eq!(test_flags()&0xc0,0xc0);let mut h=self.0.lock();let enter=h.enter.take();let release=h.release.take();drop(h);if let Some(b)=enter{b.wait();release.unwrap().wait();}let mut h=self.0.lock();let n=h.n;h.writes[n]=(o,v);h.n+=1;if o==0xc20{h.dart[0xc00/4]&=!v}else{h.dart[o as usize/4]=v}if h.fail_store{Err(Error::TimedOut)}else{Ok(())}}
}
fn setup()->(&'static Scope,Arc<Fault<CpuIo>>,Arc<spin::Mutex<Hardware>>,Table<usize>){let s=Box::leak(Box::new(Scope::new(0x81120001,1)));let h=Arc::new(spin::Mutex::new(Hardware{power:true,dart:[0;4096],reads:0,dart_reads:0,writes:[(0,0);32],n:0,fail_read:None,panic_read:None,fail_store:false,enter:None,release:None}));let mut t=Table::new();t.resize(1000);t.reserve(s,&[782,793],|_,_|{}).unwrap();(s,Arc::new(Fault::new(CpuIo(h.clone()),s)),h,t)}
fn stats(h:&Arc<spin::Mutex<Hardware>>)->(usize,usize,usize){let h=h.lock();(h.reads,h.dart_reads,h.n)}
#[test]fn early_event_latches_without_any_device_read_or_store(){let(s,f,h,mut t)=setup();t.poison(s,&[782],|_,_|{});f.event(782,90);let e=f.evidence().unwrap();assert_eq!(e.capture,Capture::Early);assert_eq!((e.event_ns,e.source,e.valid),(90,782,0));assert_eq!(stats(&h),(0,0,0));assert_eq!(f.commit(0xc00,1),Err(Error::AccessDenied));}
#[test]fn qualified_first_raw_evidence_is_permanent_without_error_ack_or_flush(){let(s,f,h,mut t)=setup();f.qualify().unwrap();{let mut h=h.lock();for(i,o)in REGISTERS.iter().enumerate(){h.dart[*o as usize/4]=0x12340000+i as u32}h.dart[0x100/4]|=1<<31;}t.poison(s,&[782,793],|_,_|{});f.event(782,91);let first=f.evidence().unwrap();assert_eq!(first.capture,Capture::Complete);assert_eq!(first.valid,0x3ff);assert_eq!(first.raw[0],0x92340000);assert_eq!(first.raw[2],0x12340002);{let mut h=h.lock();assert_eq!(&h.writes[..h.n],&[(0xc20,1),(0x1000,0)]);h.power=false;}let before=stats(&h);f.event(781,999);assert_eq!(f.evidence().unwrap().raw,first.raw);assert_eq!(f.evidence().unwrap().source,782);assert_eq!(stats(&h),before);}
#[test]fn poison_between_caller_guard_and_every_commit_refuses_all_normal_stores(){for offset in[0x80,0xc00,0xc20,0x1000,0x1400]{let(s,f,h,mut t)=setup();t.poison(s,&[782],|_,_|{});assert_eq!(f.commit(offset,1),Err(Error::AccessDenied));assert_eq!(h.lock().n,0);}}
#[test]fn in_progress_commit_finishes_before_containment_and_no_reopen_can_follow(){let(s,f,h,mut t)=setup();f.qualify().unwrap();let enter=Arc::new(Barrier::new(2));let release=Arc::new(Barrier::new(2));{let mut h=h.lock();h.enter=Some(enter.clone());h.release=Some(release.clone());}let a=f.clone();let commit=std::thread::spawn(move||a.commit(0xc00,1));enter.wait();t.poison(s,&[782],|_,_|{});let a=f.clone();let fault=std::thread::spawn(move||a.event(782,92));release.wait();commit.join().unwrap().unwrap();fault.join().unwrap();let n=h.lock().n;assert_eq!(&h.lock().writes[..n],&[(0xc00,1),(0xc20,1),(0x1000,0)]);for offset in[0x1400,0xc00,0x1000,0x80]{assert_eq!(f.commit(offset,1),Err(Error::AccessDenied));}assert_eq!(h.lock().n,n);}
#[test]fn owner_loss_after_first_possible_store_blocks_even_before_irq_arm(){let(s,f,h,mut t)=setup();f.commit(0xc00,1).unwrap();t.poison(s,&[782],|_,_|{});f.owner_lost();let n=h.lock().n;assert_eq!(&h.lock().writes[..n],&[(0xc00,1),(0xc20,1),(0x1000,0)]);f.owner_lost();assert_eq!(h.lock().n,n);assert!(f.closed());}
#[test]fn off_clock_qualified_event_retains_event_only_without_dart_access(){let(s,f,h,mut t)=setup();f.qualify().unwrap();h.lock().power=false;let before=h.lock().dart_reads;t.poison(s,&[782],|_,_|{});f.event(782,93);let e=f.evidence().unwrap();assert_eq!(e.capture,Capture::Unsafe);assert_eq!(e.valid,0);assert_eq!(h.lock().dart_reads,before);assert_eq!(h.lock().n,0);}
#[test]fn returned_read_error_preserves_only_real_prefix_and_no_invented_words(){let(s,f,h,mut t)=setup();f.qualify().unwrap();let next=h.lock().dart_reads;h.lock().fail_read=Some(next+3);t.poison(s,&[782],|_,_|{});f.event(782,94);let e=f.evidence().unwrap();assert_eq!(e.capture,Capture::ReadError);assert_eq!(e.valid,7);assert_eq!(e.raw[3..],[0;7]);assert!(f.closed());}
#[test]fn uncertain_block_store_is_not_replayed_and_cannot_reopen(){let(s,f,h,mut t)=setup();f.qualify().unwrap();h.lock().fail_store=true;t.poison(s,&[782],|_,_|{});f.event(782,95);assert_eq!(h.lock().n,1);f.owner_lost();f.event(782,96);assert_eq!(h.lock().n,1);assert_eq!(f.commit(0xc00,1),Err(Error::AccessDenied));}
#[test]fn preallocated_fault_and_owner_loss_bodies_allocate_nothing(){let(s,f,h,mut t)=setup();f.qualify().unwrap();let allocations=crate::allocation_count(||{t.poison(s,&[782,793],|_,_|{});f.event(782,97);f.owner_lost();});assert_eq!(allocations,0);assert_eq!(h.lock().n,2);}

#[test]fn critical_register_bodies_have_fixed_source_operation_bounds(){
 let(s,f,h,mut t)=setup();let before=stats(&h);f.commit(0xc20,1).unwrap();let after=stats(&h);assert_eq!((after.0-before.0,after.1-before.1,after.2-before.2),(6,0,1));
 f.qualify().unwrap();let before=stats(&h);t.poison(s,&[782,793],|_,_|{}).unwrap();f.event(782,98);let after=stats(&h);assert_eq!((after.0-before.0,after.1-before.1,after.2-before.2),(132,10,2));
}

#[test]fn preallocated_prefix_survives_cpu_unwind_before_capture_completion(){
 let(s,f,h,mut t)=setup();f.qualify().unwrap();let next=h.lock().dart_reads;h.lock().panic_read=Some(next+3);t.poison(s,&[782,793],|_,_|{}).unwrap();
 let result=std::panic::catch_unwind(std::panic::AssertUnwindSafe(||f.event(782,99)));assert!(result.is_err());let e=f.evidence().expect("first prefix was not published");assert_eq!(e.capture,Capture::Partial);assert_eq!(e.valid,7);assert_eq!(e.event_ns,99);assert_eq!(e.finished_ns,0);assert!(f.closed());
 // CPU unwind checks memory publication only. Native abort may stop the
 // machine with its Gate held; no native recovery/export claim follows.
}

#[test]fn every_nonzero_error_mask_blocks_final_qualification_without_writes(){
 for mask in (0..32).map(|bit|1u32<<bit).chain([u32::MAX,0x80000001,0x55555555]){
  let(_,f,h,_)=setup();h.lock().dart[0x104/4]=mask;assert_eq!(f.qualify(),Err(Error::Busy));assert!(!f.state.lock().qualified);assert_eq!(h.lock().n,0);assert_eq!(h.lock().dart[0x104/4],mask);
 }
}
#[test]fn release_stores_and_reopen_need_a_finished_block_and_no_event(){
 // Open custody, or an owner loss before the scope is poisoned: no release store.
 let(s,f,h,mut t)=setup();f.commit(0xc00,1).unwrap();let ran=std::cell::Cell::new(0);
 assert_eq!(f.released_store(||{ran.set(ran.get()+1);Ok(())}),Err(Error::AccessDenied));assert!(!f.reopen());
 t.poison(s,&[782,793],|_,_|{});f.owner_lost();assert_eq!(&h.lock().writes[..3],&[(0xc00,1),(0xc20,1),(0x1000,0)]);
 // Blocked, no event, poisoned scope: the release may store, then reopen custody as at boot.
 assert_eq!(f.released_store(||{ran.set(ran.get()+1);Ok(())}),Ok(()));assert_eq!(ran.get(),1);
 h.lock().power=false;assert_eq!(f.released_store(||{ran.set(ran.get()+1);Ok(())}),Err(Error::Busy));assert_eq!(ran.get(),1);h.lock().power=true;
 assert!(f.reopen());assert!(!f.closed());assert_eq!(f.released_store(||Ok(())),Err(Error::AccessDenied));
 t.renew(s,&[782,793]).unwrap();f.commit(0xc00,1).unwrap();
 // A fault event, ever, keeps everything closed until reset.
 let(s,f,_h,mut t)=setup();f.commit(0xc00,1).unwrap();t.poison(s,&[782],|_,_|{});f.owner_lost();f.event(782,97);
 assert_eq!(f.released_store(||Ok(())),Err(Error::AccessDenied));assert!(!f.reopen());assert!(f.closed());
 // A block that did not finish (store error) never releases.
 let(s,f,h,mut t)=setup();f.commit(0xc00,1).unwrap();h.lock().fail_store=true;t.poison(s,&[782],|_,_|{});f.owner_lost();
 assert_eq!(f.released_store(||Ok(())),Err(Error::AccessDenied));assert!(!f.reopen());
}
