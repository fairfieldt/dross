#!/usr/bin/env python3
"""Compile actual GIC masked-owner source against explicit host register/guard boundaries."""
import argparse,pathlib,hashlib,json,subprocess,re
p=argparse.ArgumentParser();p.add_argument('--out',type=pathlib.Path,required=True);a=p.parse_args();root=pathlib.Path(__file__).resolve().parents[3];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
s=(root/'dross/kernel/src/platform/aarch64/gic.rs').read_text()
def extract(needle):
 start=s.index(needle);at=s.index('{',start);depth=1;end=at+1
 while depth:depth+=(s[end]=='{')-(s[end]=='}');end+=1
 return s[start:end]
dispatch=extract('pub fn dispatch()')
dispatch,n=re.subn(r'let id: u64;\s*unsafe \{\s*asm!\("mrs \{\}, s3_0_c12_c12_0", out\(reg\) id\);\s*\}', 'let id:u64=crate::model_iar();',dispatch);assert n==1
parts=[extract('struct Binding {'),extract('pub(super) struct MaskedInterrupt {'),extract('impl MaskedInterrupt {'),extract('fn wait_dist()'),extract('fn enable('),extract('pub struct Interrupt {'),extract('impl Interrupt {'),extract('impl Drop for Interrupt {'),dispatch]
consts='\n'.join(re.search(r'^const '+n+r':[^\n]+',s,re.M)[0] for n in ['SOURCES_MAX','FIRST_SPI','GICD_CTLR','GICD_ISENABLER','GICD_ICENABLER','GICD_ISACTIVER','GICD_ISPENDR','GICD_IROUTER','GICD_RWP','GICD_ICFGR'])
(out/'Cargo.toml').write_text(f'''[package]\nname="geni-masked-irq-host"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\nspin="=0.10.1"\ndross-abi={{path={json.dumps(str(root/'dross/abi'))}}}\n''');(out/'src').mkdir(exist_ok=True)
pre=r'''
extern crate alloc;
use std::sync::atomic::{AtomicU64,AtomicUsize,Ordering};
use std::sync::Mutex;
use std::collections::{BTreeMap,VecDeque};
use dross_abi::Error;
static DIST:AtomicU64=AtomicU64::new(0x1000);
static CLOCK:AtomicU64=AtomicU64::new(0);
static MODE:AtomicUsize=AtomicUsize::new(0);
static REGS:Mutex<BTreeMap<u64,u32>>=Mutex::new(BTreeMap::new());
static READS:Mutex<Vec<u64>>=Mutex::new(Vec::new());
static EVENTS:Mutex<Vec<String>>=Mutex::new(Vec::new());
static IARS:Mutex<VecDeque<u64>>=Mutex::new(VecDeque::new());
static WRITES:Mutex<Vec<(u64,u32)>>=Mutex::new(Vec::new());
mod time {pub fn now_ns()->u64 {super::CLOCK.fetch_add(1_000_000,super::Ordering::SeqCst)}pub fn tick_hz()->u64{1_000_000_000}}
mod platform {pub fn ticks()->u64{super::time::now_ns()}}
mod cpu {pub struct Cpu{pub hw_id:u32}static CPU:Cpu=Cpu{hw_id:0};pub fn get(i:usize)->Option<&'static Cpu>{if i==0{Some(&CPU)}else{None}}}
mod barrier {pub fn acknowledge(){}}
mod sched {pub fn request_resched(){}pub fn timer_interrupt(){}}
mod generic_timer {pub fn fired(){}}
mod iommu {pub fn owns_irq(source:u32)->bool {source==131}pub fn handle_fault(_:u32){}}
mod io {
 pub fn read32(a:u64)->u32 {super::READS.lock().unwrap().push(a);*super::REGS.lock().unwrap().get(&a).unwrap_or(&0)}
 pub fn write32(a:u64,v:u32){super::WRITES.lock().unwrap().push((a,v));super::EVENTS.lock().unwrap().push(format!("write:{a:x}:{v:x}"));let mut regs=super::REGS.lock().unwrap();if (0x1180..0x1200).contains(&a){let enable=a-0x80;let old=*regs.get(&enable).unwrap_or(&0);regs.insert(enable,old&!v);}else if (0x1100..0x1180).contains(&a){let old=*regs.get(&a).unwrap_or(&0);regs.insert(a,old|v);}else if (0x1c00..0x1d00).contains(&a){regs.insert(a,v);}else{panic!("unexpected register write {a:x}")}if super::MODE.load(super::Ordering::SeqCst)==1 {regs.insert(0x1130,0x20);}if super::MODE.load(super::Ordering::SeqCst)==2 {regs.insert(0x1330,0x20);}}
 pub fn write64(a:u64,v:u64){assert_eq!((a,v),(0x7c80,0));super::EVENTS.lock().unwrap().push(format!("route:{a:x}:{v:x}"));}

}
struct Notification(AtomicU64);
impl Notification {
 fn new()->Result<Self,Error>{Ok(Self(AtomicU64::new(0)))}
 fn pending_bits(&self)->u64 {self.0.load(Ordering::SeqCst)}
 fn signal(&self,b:u64){self.0.fetch_or(b,Ordering::SeqCst);EVENTS.lock().unwrap().push(format!("signal:{b}"));}
}
fn model_iar()->u64{let id=IARS.lock().unwrap().pop_front().unwrap_or(1023);if id<1020{REGS.lock().unwrap().insert(0x1300+id/32*4,1<<(id%32));}id}
mod actual {
use super::{Notification,io,Error,Ordering,AtomicU64};use alloc::sync::Arc;use spin::Mutex;
fn dist()->u64 {super::DIST.load(super::Ordering::SeqCst)}
static TIMER:AtomicU64=AtomicU64::new(27);
fn eoi(id:u64){super::EVENTS.lock().unwrap().push(format!("eoi:{id}"));super::REGS.lock().unwrap().insert(0x1300+id/32*4,0);}
'''
helpers=r'''
static SOURCES:Mutex<[Option<Binding>;SOURCES_MAX]>=Mutex::new([const{None};SOURCES_MAX]);
pub(super) fn reset(){SOURCES.lock()[389]=None;SOURCES.lock()[400]=None;super::EVENTS.lock().unwrap().clear();super::IARS.lock().unwrap().clear();super::REGS.lock().unwrap().clear();super::WRITES.lock().unwrap().clear();super::READS.lock().unwrap().clear();super::CLOCK.store(0,super::Ordering::SeqCst);super::MODE.store(0,super::Ordering::SeqCst);super::DIST.store(0x1000,super::Ordering::SeqCst);}
pub(super) fn retained()->bool {SOURCES.lock()[389].is_some()}
pub(super) fn signal(){SOURCES.lock()[389].as_ref().unwrap().notification.0.store(1,super::Ordering::SeqCst)}
}
#[test]fn actual_masked_claim_never_enables_and_retains_every_uncertainty(){
 actual::reset();
 let notification=alloc::sync::Arc::new(Notification::new().unwrap());
 let irq=actual::Interrupt::bind(400,0,notification.clone(),4).unwrap();
 assert_eq!(REGS.lock().unwrap().get(&0x1130),Some(&(1<<16)));assert!(!irq.pending().unwrap());
 REGS.lock().unwrap().insert(0x1230,1<<16);assert!(irq.pending().unwrap());REGS.lock().unwrap().remove(&0x1230);
 REGS.lock().unwrap().insert(0x1330,1<<16);assert!(irq.pending().unwrap());REGS.lock().unwrap().remove(&0x1330);
 let before=WRITES.lock().unwrap().len();assert!(actual::Interrupt::bind(400,0,notification.clone(),4).is_err());assert_eq!(WRITES.lock().unwrap().len(),before);
 EVENTS.lock().unwrap().clear();IARS.lock().unwrap().extend([400,1023]);actual::dispatch();
 assert_eq!(*EVENTS.lock().unwrap(),["write:11b0:10000","eoi:400","signal:4"]);
 assert_eq!(notification.pending_bits(),4);assert!(irq.pending().unwrap());
 irq.ack();notification.0.store(0,Ordering::SeqCst);assert_eq!(REGS.lock().unwrap().get(&0x1130),Some(&(1<<16)));assert!(!irq.pending().unwrap());
 drop(irq);assert_eq!(REGS.lock().unwrap().get(&0x1130),Some(&0));let second=actual::Interrupt::bind(400,0,notification,4).unwrap();drop(second);
 actual::reset();
 for n in [0,31,1020,u32::MAX] {assert!(matches!(actual::MaskedInterrupt::claim(n,||Ok(())),Err(Error::InvalidArgs)));}
 assert!(matches!(actual::MaskedInterrupt::claim(131,||Ok(())),Err(Error::AccessDenied)));
 assert!(READS.lock().unwrap().is_empty()&&WRITES.lock().unwrap().is_empty());
 for a in [0x1130,0x1330] {actual::reset();REGS.lock().unwrap().insert(a,0x20);assert!(matches!(actual::MaskedInterrupt::claim(389,||Ok(())),Err(Error::Busy)));assert!(!actual::retained()&&WRITES.lock().unwrap().is_empty());}
 actual::reset();REGS.lock().unwrap().insert(0x1230,0x20);
 assert!(matches!(actual::MaskedInterrupt::claim_quiet(389,||Ok(())),Err(Error::Busy)));
 assert!(!actual::retained()&&WRITES.lock().unwrap().is_empty());
 // Touch's original masked poll owner still permits a pending peripheral.
 let touch=actual::MaskedInterrupt::claim(389,||Ok(())).unwrap();assert!(touch.pending().unwrap());drop(touch);
 actual::reset();let adsp=actual::MaskedInterrupt::claim_quiet(389,||Ok(())).unwrap();
 adsp.configure_owned_edge().unwrap();assert!(!adsp.pending().unwrap());
 assert_eq!(REGS.lock().unwrap().get(&0x1c60),Some(&(1<<11)));
 assert_eq!(*WRITES.lock().unwrap(),[(0x11b0,0x20),(0x1c60,1<<11)]);
 REGS.lock().unwrap().insert(0x1230,0x20);assert!(adsp.pending().unwrap());
 assert!(!WRITES.lock().unwrap().iter().any(|(a,_)|*a==0x1230||*a==0x12b0));
 actual::reset();let owner=actual::MaskedInterrupt::claim(389,||Ok(())).unwrap();owner.verify_disabled().unwrap();
 assert_eq!(*WRITES.lock().unwrap(),[(0x11b0,0x20)]);
 assert!(READS.lock().unwrap().iter().all(|a|[0x1000,0x1130,0x1330].contains(a)));
 assert!(actual::MaskedInterrupt::claim(389,||Ok(())).is_err());assert!(actual::Interrupt::bind(389,0,alloc::sync::Arc::new(Notification::new().unwrap()),1).is_err());drop(owner);
 assert!(actual::retained());assert!(actual::MaskedInterrupt::claim(389,||Ok(())).is_err());assert_eq!(WRITES.lock().unwrap().len(),1);
 for fail in 1..=3 {actual::reset();let calls=std::cell::Cell::new(0);let r=actual::MaskedInterrupt::claim(389,||{let n=calls.get()+1;calls.set(n);if n==fail {Err(Error::TimedOut)}else{Ok(())}});assert!(r.is_err());assert_eq!(actual::retained(),fail!=1);assert_eq!(WRITES.lock().unwrap().len(),usize::from(fail==3));}
 for mode in [1,2] {actual::reset();MODE.store(mode,Ordering::SeqCst);assert!(matches!(actual::MaskedInterrupt::claim(389,||Ok(())),Err(Error::Busy)));assert!(actual::retained());assert_eq!(WRITES.lock().unwrap().len(),1);}
 actual::reset();REGS.lock().unwrap().insert(0x1000,1<<31);assert!(matches!(actual::MaskedInterrupt::claim(389,||Ok(())),Err(Error::TimedOut)));assert!(actual::retained());assert_eq!(WRITES.lock().unwrap().len(),1);
 actual::reset();REGS.lock().unwrap().insert(0x1230,0x20);
 assert!(matches!(actual::MaskedInterrupt::claim_quiet(389,||Ok(())),Err(Error::Busy)));
 assert!(!actual::retained()&&WRITES.lock().unwrap().is_empty());
 // Touch's original masked poll owner still permits a pending peripheral.
 let touch=actual::MaskedInterrupt::claim(389,||Ok(())).unwrap();assert!(touch.pending().unwrap());drop(touch);
 actual::reset();let adsp=actual::MaskedInterrupt::claim_quiet(389,||Ok(())).unwrap();
 adsp.configure_owned_edge().unwrap();assert!(!adsp.pending().unwrap());
 assert_eq!(REGS.lock().unwrap().get(&0x1c60),Some(&(1<<11)));
 assert_eq!(*WRITES.lock().unwrap(),[(0x11b0,0x20),(0x1c60,1<<11)]);
 REGS.lock().unwrap().insert(0x1230,0x20);assert!(adsp.pending().unwrap());
 assert!(!WRITES.lock().unwrap().iter().any(|(a,_)|*a==0x1230||*a==0x12b0));
 actual::reset();let owner=actual::MaskedInterrupt::claim(389,||Ok(())).unwrap();REGS.lock().unwrap().insert(0x1230,0x20);owner.verify_disabled().unwrap(); // pending is never read/cleared
 IARS.lock().unwrap().extend([389,1023]);actual::dispatch();assert!(matches!(owner.verify_disabled(),Err(Error::Busy)));assert_eq!(WRITES.lock().unwrap().len(),2);
 actual::reset();REGS.lock().unwrap().insert(0x1230,0x20);
 assert!(matches!(actual::MaskedInterrupt::claim_quiet(389,||Ok(())),Err(Error::Busy)));
 assert!(!actual::retained()&&WRITES.lock().unwrap().is_empty());
 // Touch's original masked poll owner still permits a pending peripheral.
 let touch=actual::MaskedInterrupt::claim(389,||Ok(())).unwrap();assert!(touch.pending().unwrap());drop(touch);
 actual::reset();let adsp=actual::MaskedInterrupt::claim_quiet(389,||Ok(())).unwrap();
 adsp.configure_owned_edge().unwrap();assert!(!adsp.pending().unwrap());
 assert_eq!(REGS.lock().unwrap().get(&0x1c60),Some(&(1<<11)));
 assert_eq!(*WRITES.lock().unwrap(),[(0x11b0,0x20),(0x1c60,1<<11)]);
 REGS.lock().unwrap().insert(0x1230,0x20);assert!(adsp.pending().unwrap());
 assert!(!WRITES.lock().unwrap().iter().any(|(a,_)|*a==0x1230||*a==0x12b0));
 actual::reset();let owner=actual::MaskedInterrupt::claim(389,||Ok(())).unwrap();REGS.lock().unwrap().insert(0x1130,0x20);assert!(owner.verify_disabled().is_err());
}
'''
(out/'src/lib.rs').write_text(pre+consts+'\n'+'\n'.join(parts)+helpers)
r=subprocess.run(['cargo','test','--offline','--manifest-path',str(out/'Cargo.toml'),'--target-dir',str(out/'cargo')]);print(json.dumps({'source_path':'dross/kernel/src/platform/aarch64/gic.rs','source_sha256':hashlib.sha256(s.encode()).hexdigest(),'extracted_sha256':[hashlib.sha256(p.encode()).hexdigest() for p in parts],'scope':'Actual source against host boundary models; no GIC physical operation'},indent=2));raise SystemExit(r.returncode)
