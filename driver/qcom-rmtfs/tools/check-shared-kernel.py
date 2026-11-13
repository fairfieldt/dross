#!/usr/bin/env python3
"""Run actual unregistered RFSA factory under explicit CPU owners/SCM; A64 compile refuses native owners."""
import argparse,hashlib,json,os,subprocess,sys
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('--out',type=Path,required=True);p.add_argument('--dtb',type=Path,required=True);a=p.parse_args();r=Path(__file__).resolve().parents[3];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
s='''#![cfg_attr(not(test),no_std)]
#![allow(dead_code)]
extern crate alloc;
#[macro_export]macro_rules! println{($($t:tt)*)=>{{let _=core::format_args!($($t)*);}}}
use alloc::{boxed::Box,sync::Arc};use core::sync::atomic::{AtomicBool,AtomicU64,AtomicUsize,Ordering::*};use dross_abi::Error;
mod account{pub struct Account;}
mod process{pub struct Process{pub account:alloc::sync::Arc<crate::account::Account>}}
mod time{pub fn now_ns()->u64{crate::fixture::NOW.load(core::sync::atomic::Ordering::Acquire)}}
mod memory{use super::*;pub struct Memory{base:u64,bytes:u64,words:spin::Mutex<alloc::vec::Vec<u8>>}
impl Memory{
 #[cfg(not(test))]pub fn dma_noncached_in(_:u64,_:Arc<crate::account::Account>)->Result<Self,Error>{Err(Error::NotSupported)}
 #[cfg(test)]pub fn dma_noncached_in(n:u64,_:Arc<crate::account::Account>)->Result<Self,Error>{if crate::fixture::ALLOC_FAIL.load(Acquire){return Err(Error::NoMemory)}let base=0x90000000+(crate::fixture::ALLOC.fetch_add(1,AcqRel)as u64)*0x400000;Ok(Self{base,bytes:n,words:spin::Mutex::new(alloc::vec![0;n as usize])})}
 pub fn is_dma_noncached(&self)->bool{true}pub fn dma_noncached_physical(&self)->Option<u64>{Some(self.base)}pub fn size(&self)->u64{self.bytes}
 pub fn read(&self,o:u64,b:&mut[u8])->Result<(),Error>{b.copy_from_slice(&self.words.lock()[o as usize..o as usize+b.len()]);Ok(())}
 pub fn write(&self,o:u64,b:&[u8])->Result<(),Error>{if crate::fixture::WRITE_FAIL.load(Acquire){return Err(Error::AccessDenied)}self.words.lock()[o as usize..o as usize+b.len()].copy_from_slice(b);Ok(())}
}
impl Drop for Memory{fn drop(&mut self){crate::fixture::FREED.fetch_add(1,AcqRel);}}
}
mod fixture{use super::*;pub static NOW:AtomicU64=AtomicU64::new(0);pub static ALLOC:AtomicUsize=AtomicUsize::new(0);pub static FREED:AtomicUsize=AtomicUsize::new(0);pub static ALLOC_FAIL:AtomicBool=AtomicBool::new(false);pub static WRITE_FAIL:AtomicBool=AtomicBool::new(false);pub static LIVE:AtomicUsize=AtomicUsize::new(0);pub static LIVE_FAIL:AtomicUsize=AtomicUsize::new(0);pub static ISSUED:AtomicUsize=AtomicUsize::new(0);pub static MODE:AtomicUsize=AtomicUsize::new(0);
 #[cfg(test)]pub fn invoke(f:&mut[u64;8]){let n=ISSUED.fetch_add(1,AcqRel);std::thread::spawn(||{assert!(crate::board::mss::wlfw::factory::transaction_busy());let slot=crate::board::mss::RETAINED.try_lock().expect("MSS spinmutex held across SCM");assert!(slot.is_none());drop(slot);assert!(crate::board::qcom_scm::Serialization::acquire().is_err());}).join().unwrap();assert_eq!(f[1],0x1117);assert_eq!(f[2],0x90400040);assert_eq!(f[3],16);assert_eq!(f[4],0x90400000);assert_eq!(f[5],0x904000c0);if n==0{assert_eq!(f[0],0x42000c16)}else{assert_eq!(f[0],1);assert_eq!(f[6],0x1234)}let mode=MODE.load(Acquire);*f=[0;8];match mode{1=>f[1]=1,2=>f[0]=(-1i64)as u64,3=>f[0]=2,4 if n==0=>{f[0]=1;f[6]=0x1234},5=>{f[0]=1;f[6]=0x1234},6=>NOW.store(250_000_000,Release),_=>{}}}
}
mod board{
 pub mod qcom_power{pub struct Lease;pub type LeaseArc=alloc::sync::Arc<Lease>;}
 pub mod qcom_scm{
'''
s+='#[path='+json.dumps(str(r/'dross/kernel/src/platform/aarch64/qcom_scm_lock.rs'))+']mod lane;pub(crate)use lane::Serialization;\n}\n'
s+='''pub mod qcom_watchdog_runtime{use super::super::*;pub struct FiniteGuard{pub expires:u64}impl FiniteGuard{pub fn deadline(&self)->u64{self.expires}pub fn verify_deadline(&self,n:u64,d:u64)->Result<(),Error>{if n>=d||d>self.expires{Err(Error::TimedOut)}else{Ok(())}}}}
pub(crate) mod mss{use super::super::*;struct Owned{process:Arc<crate::process::Process>,epoch:u64,power:super::qcom_power::LeaseArc}struct Backend{owned:Owned}struct Startup(Backend);impl Startup{fn running_backend(&mut self)->Result<&mut Backend,Error>{Ok(&mut self.0)}}pub(crate) struct Session{startup:Startup,epoch:u64}pub(crate) static RETAINED:spin::Mutex<Option<Box<Session>>>=spin::Mutex::new(None);
pub(crate) mod wlfw{use super::{Owned,RETAINED};use super::super::super::*;use crate::process::Process;mod asset{pub struct Asset;}fn mss_error(e:Error)->Error{e}
#[cfg(not(test))]fn live(_: &mut Owned,_:&Arc<Process>)->Result<(),Error>{Err(Error::NotSupported)}
#[cfg(test)]fn live(o:&mut Owned,p:&Arc<Process>)->Result<(),Error>{let n=crate::fixture::LIVE.fetch_add(1,AcqRel)+1;if !Arc::ptr_eq(&o.process,p)||crate::fixture::LIVE_FAIL.load(Acquire)==n{Err(Error::Busy)}else{Ok(())}}
'''
s+='#[path='+json.dumps(str(r/'dross/kernel/src/platform/aarch64/qcom_rfsa_buffer.rs'))+' ]pub(crate) mod factory;\n'
s+='''#[cfg(test)]mod tests{use super::*;use crate::fixture as f;use super::super::{Session,Startup,Backend};use crate::board::{qcom_watchdog_runtime::FiniteGuard,qcom_scm::Serialization};
#[test]fn actual_factory(){let case=std::env::var("RFSA_CASE").unwrap();let p=Arc::new(Process{account:Arc::new(crate::account::Account)});let guard=FiniteGuard{expires:1_000_000_000};let data=std::fs::read(std::env::var("RFSA_DTB").unwrap()).unwrap();let meta=factory::Metadata::admit(&fdt::Fdt::new(&data).unwrap()).unwrap();let asset=Arc::new(asset::Asset);
if case=="metadata"{for path in std::fs::read_dir(std::env::var("RFSA_BAD_DTBS").unwrap()).unwrap(){let b=std::fs::read(path.unwrap().path()).unwrap();assert!(matches!(factory::Metadata::admit(&fdt::Fdt::new(&b).unwrap()),Err(Error::NotSupported)));}assert_eq!(f::ALLOC.load(Acquire),0);return}
if case!="missing"{*RETAINED.lock()=Some(Box::new(Session{epoch:1,startup:Startup(Backend{owned:Owned{process:p.clone(),epoch:1,power:Arc::new(crate::board::qcom_power::Lease)}})}));}
let (mode,live_fail)=match case.as_str(){"success"=>(0,0),"secure-reject"=>(1,0),"transport-reject"=>(2,0),"unknown"=>(3,0),"resume"=>(4,0),"resume-limit"=>(5,0),"late"=>(6,0),"pre-live"=>(0,1),"before-call"=>(0,3),"post-live"=>(0,6),_=>(0,0)};f::MODE.store(mode,Release);f::LIVE_FAIL.store(live_fail,Release);if case=="allocation"{f::ALLOC_FAIL.store(true,Release)}if case=="descriptor-write"{f::WRITE_FAIL.store(true,Release)}if case=="expired"{f::NOW.store(1_000_000_000,Release)}let lane=if case=="lane-busy"{Some(Serialization::acquire().unwrap())}else{None};let caller=if case=="foreign"{Arc::new(Process{account:p.account.clone()})}else{p.clone()};let result=factory::acquire(&meta,&caller,asset.clone(),&guard);
let success=matches!(case.as_str(),"success"|"resume"|"concurrent");assert_eq!(result.is_ok(),success);let issued=f::ISSUED.load(Acquire);if matches!(case.as_str(),"missing"|"pre-live"|"foreign"|"expired"|"allocation"|"descriptor-write"|"before-call"|"lane-busy"){assert_eq!(issued,0)}else{assert_eq!(issued,if case=="resume"{2}else if case=="resume-limit"{16}else{1});}
if let Ok(buffer)=result{assert!(buffer.verify(&p,&guard).is_ok());assert_eq!(buffer.geometry(&p,&guard).unwrap(),0x90001000);{
let mut slot=RETAINED.lock();let owned=&mut slot.as_mut().unwrap().startup.0.owned;
let data=[0x55u8;512];buffer.write_owned(owned,&p,&guard,guard.deadline(),17,&data,true).unwrap();let mut got=[0u8;512];buffer.read_owned(owned,&p,&guard,guard.deadline(),17,&mut got,true).unwrap();let mut quick=[0u8;512];buffer.read_owned(owned,&p,&guard,guard.deadline(),17,&mut quick,false).unwrap();assert_eq!(quick,data);buffer.write_owned(owned,&p,&guard,guard.deadline(),17,&data,false).unwrap();assert!(buffer.read_owned(owned,&p,&guard,0,17,&mut quick,false).is_err());assert_eq!(got,data);let receipt=buffer.receipt_owned(owned,&p,&guard,guard.deadline()).unwrap();receipt.validate(&buffer,&p).unwrap();
assert!(buffer.write_owned(owned,&p,&guard,guard.deadline(),0x200000-511,&data,true).is_err());assert!(buffer.write_owned(owned,&p,&guard,guard.deadline(),0,&[0;65537],true).is_err());let other=Arc::new(Process{account:p.account.clone()});assert!(buffer.write_owned(owned,&other,&guard,guard.deadline(),0,&data,true).is_err());assert!(buffer.write_owned(owned,&other,&guard,guard.deadline(),0,&data,false).is_err());owned.epoch=2;assert!(buffer.read_owned(owned,&p,&guard,guard.deadline(),0,&mut got,true).is_err());assert!(buffer.read_owned(owned,&p,&guard,guard.deadline(),0,&mut got,false).is_err());owned.epoch=1;
}assert!(buffer.verify(&caller,&FiniteGuard{expires:0}).is_err());RETAINED.lock().as_mut().unwrap().epoch=2;assert!(buffer.verify(&p,&guard).is_err());}
let sticky=matches!(case.as_str(),"unknown"|"resume-limit"|"lane-busy");let next=Serialization::acquire();assert_eq!(next.is_err(),sticky);if let Ok(next)=next{unsafe{next.release_definitive()}}drop(lane);if issued!=0{assert_eq!(f::FREED.load(Acquire),0)}
if success||issued!=0||matches!(case.as_str(),"before-call"|"allocation"|"descriptor-write"|"lane-busy"){assert!(factory::acquire(&meta,&p,asset,&guard).is_err());assert_eq!(f::ISSUED.load(Acquire),issued);}
}
}
}}}
'''
(out/'lib.rs').write_text(s);(out/'Cargo.toml').write_text('[package]\nname="rfsa-kernel-check"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\nspin="0.10"\nfdt="0.1.5"\ndross-abi={path='+json.dumps(str(r/'dross/abi'))+'}\nqcom-mdt={path='+json.dumps(str(r/'driver/qcom-mdt'))+'}\n[lib]\npath="lib.rs"\n')
sys.path.insert(0,str(r/'dross/phone'));import fdt
bad=out/'bad-dtbs';bad.mkdir(exist_ok=True)
for key,value in [('compatible',b'bad\0'),('reg',bytes(8)),('reg-names',b'other\0'),('qcom,client-id',bytes(4)),('qcom,guard-memory',b'x')]:
 t=fdt.parse(a.dtb.read_bytes());t.find('/soc/qcom,rmtfs_sharedmem@0').set(key,value);(bad/(key.replace(',','-')+'.dtb')).write_bytes(t.pack())
env=dict(os.environ,RFSA_DTB=str(a.dtb.resolve()),RFSA_BAD_DTBS=str(bad))
cases=['metadata','missing','pre-live','foreign','expired','allocation','descriptor-write','before-call','post-live','lane-busy','success','concurrent','secure-reject','transport-reject','unknown','resume','resume-limit','late']
for case in cases:
 subprocess.run(['cargo','test','--manifest-path',str(out/'Cargo.toml'),'--target-dir',str(out/'cargo'),'--','actual_factory','--test-threads=1'],env=dict(env,RFSA_CASE=case),check=True);print('PASS',case,flush=True)
subprocess.run(['cargo','build','--release','--manifest-path',str(out/'Cargo.toml'),'--target-dir',str(out/'cargo'),'--target','aarch64-unknown-none-softfloat'],check=True)
inputs=[r/'dross/kernel/src/platform/aarch64/qcom_rfsa_buffer.rs',r/'driver/qcom-rmtfs/src/shared.rs',r/'dross/kernel/src/platform/aarch64/qcom_rfsa_transaction.rs',Path(__file__).resolve()]
print(json.dumps({'scope':__doc__,'cases':len(cases),'aarch64_non_test_backend':'compile PASS; native owner/allocation boundaries refuse, no physical call','source_sha256':{str(p.relative_to(r)):hashlib.sha256(p.read_bytes()).hexdigest()for p in inputs},'hardware_operations':0},indent=2))
