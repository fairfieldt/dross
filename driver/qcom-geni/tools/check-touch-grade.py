#!/usr/bin/env python3
"""Actual power acquire/existing refusal paths: no positive power receipt is modeled."""
import argparse,pathlib,json,hashlib,subprocess
p=argparse.ArgumentParser();p.add_argument('--out',type=pathlib.Path,required=True);a=p.parse_args();root=pathlib.Path(__file__).resolve().parents[3];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
s=(root/'dross/kernel/src/platform/aarch64/qcom_power.rs').read_text()
def extract(needle):
 start=s.index(needle);at=s.index('{',start);depth=1;end=at+1
 while depth:depth+=(s[end]=='{')-(s[end]=='}');end+=1
 return s[start:end]
index=extract('fn index(');state=extract('fn state_profile(');existing=extract('fn existing(');acquire=extract('pub fn acquire(process:');trait=extract('pub unsafe trait OperationGuard:')
(out/'Cargo.toml').write_text(f'''[package]\nname="touch-grade-host"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\nspin="=0.10.1"\ndross-abi={{path={json.dumps(str(root/'dross/abi'))}}}\nqcom-platform={{path={json.dumps(str(root/'dross/user/qcom-platform'))}}}\n''');(out/'src').mkdir(exist_ok=True)
pre=r'''
extern crate alloc;
use alloc::{boxed::Box,sync::{Arc,Weak}};use spin::Mutex;use core::sync::atomic::{AtomicBool,AtomicUsize,Ordering};
use dross_abi::Error;use qcom_platform::{self as common,coordinator::Profile};
const UFS:u64=1;const GPU:u64=2;const MSS:u64=3;const TOUCH:u64=4;const TOUCH_COLD:u64=5;
struct Process;
#[derive(PartialEq)]enum Kind{PlatformPower,Other}
struct Resource{kind:Kind,base:u64,size:u64}
struct Lease{profile:u64,owner:Weak<Process>,ready:common::publication::Publication}
type LeaseArc=Arc<Lease>;
impl Lease{fn bound(&self,p:&Arc<Process>)->Result<(),Error>{if self.owner.upgrade().is_some_and(|o|Arc::ptr_eq(&o,p)){Ok(())}else{Err(Error::AccessDenied)}}}
struct Owner{leases:[Option<LeaseArc>;4],mss:bool,touch:bool,touch_cold:bool}
static VERIFY:AtomicUsize=AtomicUsize::new(0);static HARDWARE:AtomicUsize=AtomicUsize::new(0);static FACTORY:AtomicUsize=AtomicUsize::new(0);
'''
mid=r'''
fn verify(&self,_:&Lease)->Result<(),Error>{VERIFY.fetch_add(1,Ordering::SeqCst);panic!("mixed grade reached hardware-owner verification")}
fn acquire(&mut self,_:u64,_:&Arc<Process>,_:&dyn OperationGuard)->Result<LeaseArc,Error>{HARDWARE.fetch_add(1,Ordering::SeqCst);Err(Error::NotSupported)}
}
struct Registration{mss:bool,touch:bool,touch_cold:bool}
struct Registry{owner:Option<Owner>,registration:Option<Registration>}
static REGISTRY:Mutex<Registry>=Mutex::new(Registry{owner:None,registration:None});
static QUARANTINED:AtomicBool=AtomicBool::new(false);
static ACQUISITION_GATE:common::publication::AdmissionGate=common::publication::AdmissionGate::new();
type OperationGuardProvider=fn(u64)->Result<Box<dyn OperationGuard>,Error>;
static GUARD_PROVIDER:Mutex<Option<OperationGuardProvider>>=Mutex::new(None);
fn provider(_:u64)->Result<Box<dyn OperationGuard>,Error>{FACTORY.fetch_add(1,Ordering::SeqCst);Err(Error::NotSupported)}
fn common_error(_:common::Error)->Error{Error::Busy}
fn with_owner<T>(op:impl FnOnce(&mut Owner)->Result<T,Error>)->Result<T,Error>{op(REGISTRY.lock().owner.as_mut().unwrap())}
struct LeasePublication(LeaseArc);
impl common::publication::Owner for LeasePublication{fn publication(&self)->&common::publication::Publication{&self.0.ready}}
struct Acquisition{attempt:common::publication::Attempt<LeasePublication>,guard:Option<core::mem::ManuallyDrop<Box<dyn OperationGuard>>>,ticket:Option<common::publication::Ticket<'static>>}
'''
tests=r'''
#[test]fn actual_shared_slot_and_mixed_grade_refusal_precede_guard_or_hardware(){
 assert_eq!(Owner::index(TOUCH).unwrap(),3);assert_eq!(Owner::index(TOUCH_COLD).unwrap(),3);assert_eq!(Owner::state_profile(TOUCH).unwrap(),Profile::Touch);assert_eq!(Owner::state_profile(TOUCH_COLD).unwrap(),Profile::Touch);
 let p=Arc::new(Process);let other=Arc::new(Process);*GUARD_PROVIDER.lock()=Some(provider);
 for held in [TOUCH,TOUCH_COLD]{let requested=if held==TOUCH{TOUCH_COLD}else{TOUCH};for caller in [&p,&other]{
 let mut leases=[None,None,None,None];leases[3]=Some(Arc::new(Lease{profile:held,owner:Arc::downgrade(&p),ready:common::publication::Publication::new()}));
 REGISTRY.lock().owner=Some(Owner{leases,mss:false,touch:true,touch_cold:true});
 let a=Resource{kind:Kind::PlatformPower,base:requested,size:1};assert!(matches!(existing(caller,requested),Err(Error::WrongType)));assert!(matches!(acquire(caller,&a),Err(Error::WrongType)));
 assert_eq!(VERIFY.load(Ordering::SeqCst),0);assert_eq!(FACTORY.load(Ordering::SeqCst),0);assert_eq!(HARDWARE.load(Ordering::SeqCst),0);
 }}
 REGISTRY.lock().owner.as_mut().unwrap().touch_cold=false;
 assert!(matches!(acquire(&p,&Resource{kind:Kind::PlatformPower,base:TOUCH_COLD,size:1}),Err(Error::NotSupported)));
 assert_eq!(FACTORY.load(Ordering::SeqCst),0);let ticket=ACQUISITION_GATE.claim().unwrap();unsafe{ticket.cancel_before_guard_arm();}
}
'''
(out/'src/lib.rs').write_text(pre+trait+'\nimpl Owner{'+index+state+mid+existing+acquire+tests)
r=subprocess.run(['cargo','test','--offline','--manifest-path',str(out/'Cargo.toml'),'--target-dir',str(out/'cargo')]);print(json.dumps({'actual_power_source_sha256':hashlib.sha256(s.encode()).hexdigest(),'functions_sha256':[hashlib.sha256(v.encode()).hexdigest() for v in [index,state,existing,acquire]],'boundary':'negative/refusal control flow only; no successful power receipt or physical IO modeled'},indent=2));raise SystemExit(r.returncode)
