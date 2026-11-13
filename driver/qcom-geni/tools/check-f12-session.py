#!/usr/bin/env python3
"""Actual lease/preflight/guard-custody branches on explicit host model boundaries."""
import argparse,pathlib,json,hashlib,subprocess
p=argparse.ArgumentParser();p.add_argument('--out',type=pathlib.Path,required=True);a=p.parse_args();root=pathlib.Path(__file__).resolve().parents[3];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
s=(root/'dross/kernel/src/platform/aarch64/qcom_power.rs').read_text();t=(root/'dross/kernel/src/platform/aarch64/qcom_touch.rs').read_text();m=(root/'dross/kernel/src/memory.rs').read_text()
def extract(s,n):
 start=s.index(n);at=s.index('{',start);depth=1;end=at+1
 while depth:depth+=(s[end]=='{')-(s[end]=='}');end+=1
 return s[start:end]
methods=[extract(s,n)for n in ['fn bound(', 'pub(crate) fn touch_preflight(', 'pub(crate) fn touch_discover(', 'pub(crate) fn touch_session(']]
owner=[extract(s,n)for n in ['fn index(', 'fn state_profile(', 'fn verify_metadata(']]
gate=extract(t,'fn discovery_write_allowed(')+'\n'+extract(t,'fn reporting_write_allowed(');memory=extract(m,'pub fn is_private_output(')
encode=extract(t,'pub(super) fn encode_discovery(')+'\n'+extract(t,'pub(super) fn encode_report(')
args=extract((root/'dross/kernel/src/syscall/touch.rs').read_text(),'pub(super) fn arguments(')
(out/'Cargo.toml').write_text(f'[package]\nname="touch-session-host"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\nspin="0.10"\ndross-abi={{path={json.dumps(str(root/"dross/abi"))}}}\nqcom-platform={{path={json.dumps(str(root/"dross/user/qcom-platform"))}}}\nqcom-geni={{path={json.dumps(str(root/"driver/qcom-geni"))}}}\n');(out/'src').mkdir(exist_ok=True)
pre=r'''
extern crate alloc;
use alloc::sync::{Arc,Weak};use spin::Mutex;use core::sync::atomic::{AtomicBool,AtomicU64,AtomicUsize,Ordering};use dross_abi::Error;
use qcom_platform::coordinator::{Profile,State};
const UFS:u64=1;const GPU:u64=2;const MSS:u64=3;const TOUCH:u64=4;const TOUCH_COLD:u64=5;const ADSP:u64=6;
static QUARANTINED:AtomicBool=AtomicBool::new(false);static CLOCK:AtomicU64=AtomicU64::new(0);static FACTORY:AtomicUsize=AtomicUsize::new(0);static IO:AtomicUsize=AtomicUsize::new(0);static FAULT:AtomicUsize=AtomicUsize::new(0);static MODE:AtomicUsize=AtomicUsize::new(0);static PHASE:AtomicUsize=AtomicUsize::new(0);static START:AtomicBool=AtomicBool::new(false);static GO:AtomicBool=AtomicBool::new(false);
struct Process;struct Ready(AtomicBool);impl Ready{fn ready(&self)->bool{self.0.load(Ordering::SeqCst)}fn quarantine(&self){self.0.store(false,Ordering::SeqCst)}}
struct Coordinator{epoch:u64,bad:bool}impl Coordinator{fn epoch(&self)->u64{self.epoch}fn poisoned(&self)->bool{self.bad}fn state(&self,_:Profile)->State{State::Held}}
struct Sensor;impl Sensor{
 fn preflight_operation(&self,op:u64)->Result<(),Error>{let p=PHASE.load(Ordering::SeqCst);if op>2||op<2&&p!=0||op==2&&p!=1{return Err(Error::InvalidArgs)}Ok(())}
 fn report(&self,op:u64,g:&Guard)->Result<(),Error>{let value=self.discover(g)?;if op==1{PHASE.store(1,Ordering::SeqCst);}Ok(value)}fn discover(&self,g:&Guard)->Result<(),Error>{g.verify()?;IO.fetch_add(1,Ordering::SeqCst);if MODE.load(Ordering::SeqCst)==5{START.store(true,Ordering::SeqCst);while !GO.load(Ordering::SeqCst){std::thread::yield_now();}}if MODE.load(Ordering::SeqCst)==3{return Err(Error::Busy)}Ok(())}fn poison(&self){PHASE.store(2,Ordering::SeqCst);FAULT.fetch_add(1,Ordering::SeqCst);}}
struct Held(Sensor);impl Held{fn receipt(&self)->&Sensor{&self.0}}
enum Receipt{TouchCold(Held),Other}
struct Lease{owner:Weak<Process>,ready:Ready,epoch:u64,profile:u64,receipt:Receipt}
struct Owner{coordinator:Coordinator,leases:[Option<Arc<Lease>>;5]}
static OWNER:Mutex<Option<Owner>>=Mutex::new(None);
fn with_existing_owner<T>(f:impl FnOnce(&mut Owner)->Result<T,Error>)->Result<T,Error>{let mut o=OWNER.lock();f(o.as_mut().ok_or(Error::AccessDenied)?)}
struct Guard{deadline:u64,done:bool}impl Guard{fn verify(&self)->Result<(),Error>{if CLOCK.load(Ordering::SeqCst)>=self.deadline{Err(Error::TimedOut)}else{Ok(())}}fn complete_after_healthy_operation(&mut self)->Result<(),Error>{self.verify()?;if MODE.load(Ordering::SeqCst)==4{return Err(Error::TimedOut)}self.done=true;Ok(())}}
impl Drop for Guard{fn drop(&mut self){if !self.done{FAULT.fetch_add(1,Ordering::SeqCst);}}}
mod qcom_watchdog_runtime{use super::*;pub(super)fn borrow_touch_session(_:u64)->Result<Guard,Error>{FACTORY.fetch_add(1,Ordering::SeqCst);match MODE.load(Ordering::SeqCst){1=>return Err(Error::Busy),2=>return Err(Error::TimedOut),_=>{}}Ok(Guard{deadline:CLOCK.load(Ordering::SeqCst)+4_000_000_000,done:false})}}
mod time{pub fn now_ns()->u64{1}}
mod qcom_touch{pub(super)fn encode_report(_: &(),_:u64,_:u64,_:u64)->[u8;4096]{[0xa5;4096]}pub(super)fn encode_discovery(_: &(),_:u64)->[u8;4096]{[0xa5;4096]}}
mod actual{use super::*;impl Owner{
'''
model=r'''
#[derive(Clone,Copy)]enum Kind{Pages(usize),Contiguous(u64),Shared,Slice,View,Paged,Device,Firmware,DmaNoncached}
struct Memory{kind:Kind,writable:bool,size:u64}
impl Memory{
'''
tests=r'''
}
#[test]fn actual_preflight_guard_failure_and_poison_publication_order(){
 let p=Arc::new(Process);let other=Arc::new(Process);
 let make=|profile|Arc::new(Lease{owner:Arc::downgrade(&p),ready:Ready(AtomicBool::new(true)),epoch:7,profile,receipt:Receipt::TouchCold(Held(Sensor))});
 let install=|lease:Arc<Lease>|{QUARANTINED.store(false,Ordering::SeqCst);PHASE.store(0,Ordering::SeqCst);FACTORY.store(0,Ordering::SeqCst);IO.store(0,Ordering::SeqCst);FAULT.store(0,Ordering::SeqCst);CLOCK.store(0,Ordering::SeqCst);let mut leases=[None,None,None,None,None];leases[3]=Some(lease);*OWNER.lock()=Some(Owner{coordinator:Coordinator{epoch:7,bad:false},leases});};
 for mode in 0..8{let lease=make(if mode==1{TOUCH}else{TOUCH_COLD});install(lease.clone());MODE.store(0,Ordering::SeqCst);if mode==2{lease.ready.quarantine()}if mode==3{OWNER.lock().as_mut().unwrap().coordinator.epoch=8}if mode==4{OWNER.lock().as_mut().unwrap().coordinator.bad=true}if mode==5{QUARANTINED.store(true,Ordering::SeqCst)}if mode==6{OWNER.lock().as_mut().unwrap().leases[3]=None}if mode==7{*OWNER.lock()=None}let caller=if mode==0{&other}else{&p};assert!(lease.touch_discover(caller).is_err());assert_eq!(FACTORY.load(Ordering::SeqCst),0);assert_eq!(IO.load(Ordering::SeqCst),0);}
 for mode in [1,2]{let lease=make(TOUCH_COLD);install(lease.clone());MODE.store(mode,Ordering::SeqCst);let error=lease.touch_discover(&p).unwrap_err();assert_eq!(error,if mode==1{Error::ShouldWait}else{Error::TimedOut});assert_eq!(IO.load(Ordering::SeqCst),0);assert!(lease.ready.ready());assert!(!QUARANTINED.load(Ordering::SeqCst));}
 for mode in [3,4]{let lease=make(TOUCH_COLD);install(lease.clone());MODE.store(mode,Ordering::SeqCst);assert!(lease.touch_discover(&p).is_err());assert_eq!(IO.load(Ordering::SeqCst),1);assert!(!lease.ready.ready());assert!(QUARANTINED.load(Ordering::SeqCst));assert!(FAULT.load(Ordering::SeqCst)>=2);let factory=FACTORY.load(Ordering::SeqCst);assert!(lease.touch_discover(&p).is_err());assert_eq!(FACTORY.load(Ordering::SeqCst),factory);}
 let lease=make(TOUCH_COLD);install(lease.clone());MODE.store(0,Ordering::SeqCst);assert_eq!(lease.touch_discover(&p).unwrap(),[0xa5;4096]);assert_eq!(FAULT.load(Ordering::SeqCst),0);assert!(lease.ready.ready());
 let lease=make(TOUCH_COLD);install(lease.clone());MODE.store(0,Ordering::SeqCst);assert!(lease.touch_session(&p,1).is_ok());let factory=FACTORY.load(Ordering::SeqCst);assert_eq!(lease.touch_session(&p,1),Err(Error::InvalidArgs));assert_eq!(FACTORY.load(Ordering::SeqCst),factory);assert!(lease.touch_session(&p,2).is_ok());assert!(lease.ready.ready());
 let lease=make(TOUCH_COLD);install(lease.clone());MODE.store(5,Ordering::SeqCst);START.store(false,Ordering::SeqCst);GO.store(false,Ordering::SeqCst);
 let a=lease.clone();let caller=p.clone();let first=std::thread::spawn(move||a.touch_session(&caller,1));
 let until=std::time::Instant::now()+std::time::Duration::from_secs(1);while !START.load(Ordering::SeqCst){assert!(std::time::Instant::now()<until);std::thread::yield_now();}
 let a=lease.clone();let caller=p.clone();let second=std::thread::spawn(move||a.touch_session(&caller,1));GO.store(true,Ordering::SeqCst);
 assert!(first.join().unwrap().is_ok());assert_eq!(second.join().unwrap(),Err(Error::InvalidArgs));assert_eq!(FACTORY.load(Ordering::SeqCst),1);assert!(lease.ready.ready());MODE.store(0,Ordering::SeqCst);

}
#[test]fn actual_output_backing_and_runtime_gate_reject_unrelated_authority(){
 for kind in [Kind::Pages(1),Kind::Contiguous(0),Kind::Shared,Kind::Slice,Kind::View,Kind::Paged,Kind::Device,Kind::Firmware,Kind::DmaNoncached]{for writable in [false,true]{for size in [0,4095,4096,8192]{let m=Memory{kind,writable,size};assert_eq!(m.is_private_output(4096),writable&&size==4096&&matches!(kind,Kind::Pages(_)|Kind::Contiguous(_)));}}}
 for o in [0x20,0x24,0x28,0x48,0x7c,0x254,0x258,0x260,0x278,0x284,0x810,0xe18,0xe30,0xc30,0xc40]{for v in [0,1,0x21,u32::MAX]{assert!(!discovery_write_allowed(o,v,1,80));}}
 for n in 0..=513{assert_eq!(discovery_write_allowed(0x270,n,1,0),(1..=512).contains(&n));}
 for a in 0..128{assert_eq!(discovery_write_allowed(0x600,0x08000004|(a<<9),1,80),a==0x20);}
 for configure in [false,true]{for o in [0x20,0x24,0x28,0x48,0x7c,0x254,0x258,0x260,0x278,0x284,0x810,0xe18,0xe30,0xc30,0xc40]{for v in [0,1,0x21,u32::MAX]{assert!(!reporting_write_allowed(o,v,1,80,configure));}}}
 for value in [0xff,0x060e,0x840d,0xe40d]{assert!(reporting_write_allowed(0x700,value,2,80,true));}
 for value in [0x850d,0x870d,0xff1b,0xff1d,0x100ff]{assert!(!reporting_write_allowed(0x700,value,2,80,true));}
 assert!(!discovery_write_allowed(0x700,0x0184,2,80));assert!(discovery_write_allowed(0x700,0xff,2,80));
}
}
'''
text=pre+'\n'.join(owner)+'}\nimpl Lease{'+ '\n'.join(methods)+'}\n'+gate+model+memory+tests
text += '\nmod args { use dross_abi::{Error,touch};'+args+'''\n#[test]fn exact_operands_refuse_unknown_reserved_and_handle_overflow(){for op in [0,1,2]{assert_eq!(arguments([1,op,2,0,0,0]),Ok((1,2)));}for op in [3,4,u64::MAX]{assert_eq!(arguments([1,op,2,0,0,0]),Err(Error::InvalidArgs));}for i in 3..6{let mut a=[1,0,2,0,0,0];a[i]=1;assert_eq!(arguments(a),Err(Error::InvalidArgs));}for i in [0,2]{let mut a=[1,0,2,0,0,0];a[i]=u32::MAX as u64+1;assert_eq!(arguments(a),Err(Error::BadHandle));}}}\n'''
text += '\nmod actual_encode { '+encode+r'''
#[test]fn fixed_record_contains_only_bounded_initialized_layout(){
 use qcom_geni::rmi4::{Function,Functions,Item,discovery::{Descriptor,Discovery}};
 let raw=Descriptor{presence:[0;35],presence_bytes:2,structure:[0;512],structure_bytes:2};
 let d=Discovery{functions:Functions{f01:Function::default(),f12:Function::default(),irq_count:3},query0:1,status:0x81,descriptors:[raw.clone(),raw.clone(),raw],control8:Item{offset:0,size:4,subpackets:1},control8_value:[0;15],control20:None,control20_value:[0;3],data1:Item{offset:1,size:80,subpackets:1023},data15:None,max_x:1080,max_y:2280,objects:10};
 let bytes=encode_discovery(&d,7);assert_eq!(&bytes[..4],b"TCH1");assert_eq!(&bytes[8..16],&7u64.to_le_bytes());assert_eq!(&bytes[16..20],&[0x38,4,0xe8,8]);assert_eq!(bytes[20],10);assert_eq!(&bytes[52..56],&[255,255,0,0]);assert!(bytes[1736..].iter().all(|v|*v==0));
}
}
'''
text += r"""
#[test]fn actual_reporting_codec_preserves_seed_noframe_empty_lift_and_bounds(){
 use qcom_geni::rmi4::{Frame,reporting::Report};use dross_abi::touch;
 let mut contact=Frame::default();contact.count=2;contact.contacts[0]=qcom_geni::rmi4::Contact{id:0,x:1079,y:2279,pressure:9};contact.contacts[1]=qcom_geni::rmi4::Contact{id:9,x:1,y:2,pressure:0};
 for (op,frame,seed)in[(1,Some(Frame::default()),true),(2,None,false),(2,Some(Frame::default()),false),(2,Some(contact),false)]{
 let r=Report{max:(1079,2279),frame,status:1,seed};let b=actual_encode::encode_report(&r,7,op,123);let decoded=touch::Report::decode(&b,op).unwrap();assert_eq!(decoded.frame.is_some(),frame.is_some());assert_eq!(decoded.seed,seed);assert_eq!(decoded.time_ns,123);
 for (at,value)in[(31,11),(28,0x81),(28,0x40),(4095,1),(24,0)]{let mut bad=b;bad[at]=value;assert!(touch::Report::decode(&bad,op).is_err());}
 assert!(touch::Report::decode(&b[..4095],op).is_err());
 }
}
"""
(out/'src/lib.rs').write_text(text)
r=subprocess.run(['cargo','test','--offline','--manifest-path',str(out/'Cargo.toml'),'--target-dir',str(out/'cargo')]);print(json.dumps({'power_sha256':hashlib.sha256(s.encode()).hexdigest(),'touch_sha256':hashlib.sha256(t.encode()).hexdigest(),'memory_sha256':hashlib.sha256(m.encode()).hexdigest(),'scope':'actual production preflight/custody/write-gate source; process/coordinator/sensor/guard/output are explicit recording boundaries, not physical validation'},indent=2));raise SystemExit(r.returncode)
