#!/usr/bin/env python3
"""Compare actual previous/current WLFW live branches and exact owner-call traces."""
import argparse,hashlib,json,subprocess
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('--out',type=Path,required=True);a=p.parse_args();r=Path(__file__).resolve().parents[3];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True);path='dross/kernel/src/platform/aarch64/qcom_wlfw.rs';old=subprocess.check_output(['git','-C',str(r),'show','HEAD:'+path],text=True);new=(r/path).read_text()
def function(s,mark):
 a=s.index(mark);i=s.index('{',a)+1;depth=1
 while depth:depth+=(s[i]=='{')-(s[i]=='}');i+=1
 return s[a:i]
s='''#![allow(dead_code)]
extern crate alloc;
use std::sync::{Arc,Mutex};use dross_abi::Error;
static TRACE:Mutex<Vec<&'static str>>=Mutex::new(Vec::new());static LOG:Mutex<Vec<String>>=Mutex::new(Vec::new());
#[macro_export]macro_rules! println{($($t:tt)*)=>{crate::LOG.lock().unwrap().push(format!($($t)*))};}
struct Process;#[derive(Clone,Copy)]struct Effects{restart:bool,rising:u32,qualified:bool}
struct Power{error:bool,proxy_error:bool}impl Power{fn verify_mss_owner(&self,_:&Arc<Process>)->Result<(),Error>{TRACE.lock().unwrap().push("power");if self.error{Err(Error::AccessDenied)}else{Ok(())}}}
struct Watchdog(bool);impl Watchdog{fn verify_quiet(&self)->Result<(),Error>{TRACE.lock().unwrap().push("watchdog");if self.0{Err(Error::Busy)}else{Ok(())}}}
struct Receiver(bool);impl Receiver{fn qualified_ready(&self)->bool{TRACE.lock().unwrap().push("cached ready");self.0}}
struct CrashReason{text:Option<Vec<u8>>,place:&'static str,ids:Vec<(&'static str,Vec<u16>)>}
struct Smem;impl Smem{fn crash_reason(&self,_:usize)->Result<CrashReason,Error>{TRACE.lock().unwrap().push("crash reason");Ok(CrashReason{text:Some(b"err_fatal".to_vec()),place:"global",ids:Vec::new()})}}
struct Smp{effects:Effects,error:bool}impl Smp{fn observe(&mut self,_:&Smem,_:&mut Receiver)->Result<Effects,Error>{TRACE.lock().unwrap().push("observe");if self.error{Err(Error::Busy)}else{Ok(self.effects)}}}
struct Owned{process:Arc<Process>,power:Power,watchdog:Watchdog,smp:Option<Smp>,smem:Smem,receiver:Option<Receiver>,proxy_transferred:bool}
fn mss_error(e:Error)->Error{e}
'''+function(new,'fn at<')+'''
mod board{pub mod qcom_power{use super::super::*;pub fn mss_transfer_proxy(_:&Arc<Process>,p:&Power)->Result<(),Error>{TRACE.lock().unwrap().push("proxy");if p.proxy_error{Err(Error::Busy)}else{Ok(())}}}
pub mod mss{
'''
for label,src in [('old',old),('new',new)]:s+='pub mod '+label+'{use super::super::super::*;'+function(src,'fn live(').replace('fn live(','pub fn run(',1)+'}\n'
s+='''}}
fn owned(p:&Arc<Process>,case:usize)->Owned{Owned{process:if case==1{Arc::new(Process)}else{p.clone()},power:Power{error:case==2,proxy_error:case==11},watchdog:Watchdog(case==3),smp:if case==4{None}else{Some(Smp{effects:Effects{restart:case==7,rising:if case==8{1}else if case==11||case==12||case==13{4}else{0},qualified:case!=9},error:case==6})},smem:Smem,receiver:if case==5{None}else{Some(Receiver(case!=10))},proxy_transferred:case==13}}
#[test]fn actual_old_new_trace(){let p=Arc::new(Process);for case in 0..14{let mut left=owned(&p,case);let mut right=owned(&p,case);TRACE.lock().unwrap().clear();LOG.lock().unwrap().clear();let a=board::mss::old::run(&mut left,&p);let trace=TRACE.lock().unwrap().clone();TRACE.lock().unwrap().clear();LOG.lock().unwrap().clear();let b=board::mss::new::run(&mut right,&p);assert_eq!(a,b,"case{case}");assert_eq!(trace,*TRACE.lock().unwrap(),"extra owner/MMIO-like call case{case}");assert_eq!(left.proxy_transferred,right.proxy_transferred);let log=LOG.lock().unwrap();assert!(log.len()<=if case==8{3}else{2},"{log:?}");if b.is_err(){assert!(!log.is_empty(),"no branch label case{case}")}else{assert!(log.is_empty(),"successful path gained diagnostics case{case}")}}}
'''
(out/'lib.rs').write_text(s);(out/'Cargo.toml').write_text('[package]\nname="wlfw-live-check"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\ndross-abi={path='+json.dumps(str(r/'dross/abi'))+'}\n[lib]\npath="lib.rs"\n')
subprocess.run(['cargo','test','--manifest-path',str(out/'Cargo.toml'),'--target-dir',str(out/'cargo')],check=True)
print(json.dumps({'scope':__doc__,'cases':14,'baseline_commit':subprocess.check_output(['git','-C',str(r),'rev-parse','HEAD'],text=True).strip(),'old_sha256':hashlib.sha256(old.encode()).hexdigest(),'new_sha256':hashlib.sha256(new.encode()).hexdigest(),'boundary':'Returned owner and SMP2P effects modeled; actual old/new branch bodies execute with exact call trace comparison. No physical read/secure call.','hardware_operations':0},indent=2))
