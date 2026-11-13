#!/usr/bin/env python3
"""Run actual fixed123 boundary, handle publication and nonblocking IRQ drain code."""
import argparse,json,subprocess,re,hashlib
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('--out',type=Path,required=True);a=p.parse_args();root=Path(__file__).resolve().parents[3];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
obj=(root/'dross/kernel/src/object.rs').read_text();sys=(root/'dross/kernel/src/syscall.rs').read_text();ipc=(root/'dross/kernel/src/ipc.rs').read_text()
macro=obj.split('macro_rules! get_obj {',1)[1].split('pub(crate) use get_obj;',1)[0]
table=obj[obj.index('pub struct HandleTable {'):obj.index('#[cfg(feature = "audit-test")]')]
incoming=sys[sys.index('struct IncomingHandles {'):sys.index('fn publish_dma_allocation(')]
branch=sys.split('sys::WLFW_DISCOVER => {',1)[1].split('        sys::MSS_START => {',1)[0]
branch=branch.split('#[cfg(target_arch="aarch64")]',1)[1].split('#[cfg(not(target_arch="aarch64"))]',1)[0].strip()
assert branch.startswith('{') and branch.endswith('}')
def function(s,name):
 start=s.index('    pub(crate) fn '+name);end=s.index('{',start)+1;depth=1
 while depth:depth+=(s[end]=='{')-(s[end]=='}');end+=1
 return s[start:end]
drain=function(ipc,'take_pending_bits')
(out/'Cargo.toml').write_text('[package]\nname="wlfw-boundary"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\nspin="0.10"\ndross-abi={path='+json.dumps(str(root/'dross/abi'))+'}\nqcom-platform={path='+json.dumps(str(root/'dross/user/qcom-platform'))+'}\n[lib]\npath="lib.rs"\n')
s=r'''#![allow(dead_code)]
extern crate alloc;
use alloc::{sync::Arc,vec::Vec};use dross_abi::{Error,rights,MSG_HANDLES};type R=Result<u64,Error>;
mod account{use super::*;pub struct Account;pub struct Charge;impl Account{pub fn reserve(&self,_:u64)->Result<Charge,Error>{Ok(Charge)}}impl Charge{pub fn absorb(&mut self,_:Charge){}pub fn split(&mut self,_:u64)->Charge{Charge}}}
mod resource{#[derive(Clone,Copy,PartialEq)]pub enum Kind{WlfwDiscovery,RmtfsPublisher,Other}pub struct Resource{pub kind:Kind,pub base:u64,pub size:u64}}
mod memory{pub struct Memory;impl Memory{pub fn size(&self)->u64{3039232}pub fn is_immutable(&self)->bool{true}pub fn writable(&self)->bool{false}pub fn is_private_output(&self,_:u64)->bool{false}}}
mod iommu{pub struct Domain;}
mod object{use super::*;
 #[derive(Clone)]pub enum Object{Resource(Arc<resource::Resource>),Memory(Arc<memory::Memory>),WlfwSession(Arc<board::qcom_wlfw::Session>),RmtfsBacking(Arc<board::qcom_rmtfs::Backing>),RmtfsIssuer(Arc<board::qcom_rmtfs::Issuer>),PowerLease(Arc<board::qcom_power::Lease>),Domain(Arc<iommu::Domain>),Other}
 #[derive(Clone)]pub struct Entry{pub object:Object,pub rights:u32}
 impl Entry{pub fn new(object:Object)->Self{let rights=match object{Object::WlfwSession(_)=>rights::READ|rights::WRITE|rights::DUPLICATE,_=>rights::ALL};Self{object,rights}}}
'''+table+'macro_rules! get_obj {'+macro+'pub(crate) use get_obj;\n}\n'+r'''
mod process{pub struct Process{pub handles:spin::Mutex<super::object::HandleTable>}}
use process::Process;use object::{Entry,Object};
'''+incoming+'#[path='+json.dumps(str(root/'dross/kernel/src/syscall/wlfw.rs'))+']mod wlfw;\n'+'#[path='+json.dumps(str(root/'dross/kernel/src/syscall/rmtfs.rs'))+']mod rmtfs;\n'
s+=r'''
mod board{
pub mod qcom_rmtfs{pub struct Backing;pub struct Issuer;pub const IMAGE_BYTES:[u64;4]=[0;4];}
pub mod qcom_power{pub struct Lease;}
pub mod qcom_wlfw{
 use super::super::*;use qcom_platform::publication::{Publication,Attempt,Owner};use core::sync::atomic::{AtomicUsize,Ordering::*};
 pub static MODE:AtomicUsize=AtomicUsize::new(0);pub static CALLS:AtomicUsize=AtomicUsize::new(0);pub static LAST:spin::Mutex<Option<Arc<Session>>>=spin::Mutex::new(None);
 pub struct Session{pub publication:Publication,pub process:Arc<Process>,pub _wlan:Arc<memory::Memory>,pub _board:Arc<memory::Memory>,pub _backing:Arc<super::qcom_rmtfs::Backing>}
 pub struct Held(Arc<Session>);impl Owner for Held{fn publication(&self)->&Publication{&self.0.publication}}
 pub struct Acquisition{attempt:Attempt<Held>}
 pub fn acquire(p:&Arc<Process>,a:&resource::Resource,wlan:Arc<memory::Memory>,board:Arc<memory::Memory>,backing:Arc<super::qcom_rmtfs::Backing>)->Result<Acquisition,Error>{
  assert!(a.kind==resource::Kind::WlfwDiscovery&&a.base==1&&a.size==1);assert!(p.handles.try_lock().is_some());CALLS.fetch_add(1,AcqRel);
  if MODE.load(Acquire)==1{return Err(Error::TimedOut)}
  let session=Arc::new(Session{publication:Publication::new(),process:p.clone(),_wlan:wlan,_board:board,_backing:backing});*LAST.lock()=Some(session.clone());
  if MODE.load(Acquire)==3{drop(p.handles.lock().clear());}
  Ok(Acquisition{attempt:Attempt::new(Held(session),true)})
 }
 impl Acquisition{
  pub fn session(&self)->Arc<Session>{self.attempt.owner().0.clone()}
  // one_guarded_consuming calls this with the handle table locked (it consumes the backing in the same critical
  // section), so it can only see that the lock is held, not scan the table.
  pub fn complete_after_install(mut self)->Result<(),Error>{let s=self.session();
   assert!(s.process.handles.try_lock().is_none(),"completion runs under the consuming table lock");assert!(!s.publication.ready());
   if MODE.load(Acquire)==2{return Err(Error::TimedOut)}
   unsafe{self.attempt.finish_after_guard_and_install()}.map_err(|_|Error::Busy)
  }
 }
}}
'''
s+='fn dispatch(p:Arc<Process>,a:[u64;6])->R{let mut incoming=IncomingHandles::new(p.clone(),1)?;let mut inputs=wlfw::inputs(&p,a)?;'+branch+'}\n'
s+=r'''
struct WaitCell(spin::Mutex<u64>);impl WaitCell{fn with<T>(&self,f:impl FnOnce(&mut u64)->T)->T{f(&mut*self.0.lock())}}
struct Signals;impl Signals{fn set(&self,_:u64,_:u64){}}
struct Notification{bits:WaitCell,signals:Signals}
impl Notification{
'''+drain+r'''
}
#[cfg(test)]mod tests{
 use super::*;use board::qcom_wlfw::*;use core::sync::atomic::Ordering::*;
 fn fixture()->Arc<Process>{let mut h=object::HandleTable::new(Arc::new(account::Account));h.insert(Entry::new(Object::Resource(Arc::new(resource::Resource{kind:resource::Kind::WlfwDiscovery,base:1,size:1})))).unwrap();h.insert(Entry{object:Object::Memory(Arc::new(memory::Memory)),rights:rights::READ}).unwrap();h.insert(Entry{object:Object::RmtfsBacking(Arc::new(board::qcom_rmtfs::Backing)),rights:rights::READ|rights::WRITE}).unwrap();h.insert(Entry{object:Object::Memory(Arc::new(memory::Memory)),rights:rights::READ}).unwrap();Arc::new(Process{handles:spin::Mutex::new(h)})}
 #[test]fn actual_boundary_and_dispatch_transaction(){
  for i in 4..6{let p=fixture();let mut a=[1,2,3,4,0,0];a[i]=1;assert_eq!(dispatch(p,a),Err(Error::InvalidArgs));}
  for a in [[1,2,3,3,0,0],[1,2,2,4,0,0],[1,1,3,4,0,0]]{assert_eq!(dispatch(fixture(),a),Err(Error::InvalidArgs));}
  for bad in [0,5,u32::MAX as u64+1,u64::MAX]{assert_eq!(dispatch(fixture(),[bad,2,3,4,0,0]),Err(Error::BadHandle));}
  // The backing must be a sealed RMTFS backing, and the board data a memory.
  assert_eq!(dispatch(fixture(),[1,2,4,3,0,0]),Err(Error::WrongType));
  for (kind,base,size,error)in[(resource::Kind::Other,1,1,Error::WrongType),(resource::Kind::WlfwDiscovery,0,1,Error::AccessDenied),(resource::Kind::WlfwDiscovery,1,2,Error::AccessDenied)]{
   let p=fixture();p.handles.lock().remove(1).unwrap();p.handles.lock().insert(Entry::new(Object::Resource(Arc::new(resource::Resource{kind,base,size})))).unwrap();assert_eq!(dispatch(p,[1,2,3,4,0,0]),Err(error));
  }
  let p=fixture();p.handles.lock().remove(1).unwrap();p.handles.lock().insert(Entry{object:Object::Other,rights:rights::ALL}).unwrap();assert_eq!(dispatch(p,[1,2,3,4,0,0]),Err(Error::WrongType));
  let p=fixture();let mut e=p.handles.lock().remove(1).unwrap();e.rights=rights::READ;p.handles.lock().insert(e).unwrap();assert_eq!(dispatch(p,[1,2,3,4,0,0]),Err(Error::AccessDenied));assert_eq!(CALLS.load(Acquire),0);
  MODE.store(1,Release);let p=fixture();assert_eq!(dispatch(p.clone(),[1,2,3,4,0,0]),Err(Error::TimedOut));assert_eq!(p.handles.lock().entries().count(),4);
  MODE.store(2,Release);let p=fixture();assert_eq!(dispatch(p.clone(),[1,2,3,4,0,0]),Err(Error::TimedOut));assert_eq!(p.handles.lock().entries().count(),4);assert!(LAST.lock().as_ref().unwrap().publication.quarantined());
  MODE.store(3,Release);let p=fixture();assert_eq!(dispatch(p.clone(),[1,2,3,4,0,0]),Err(Error::PeerClosed));assert!(LAST.lock().as_ref().unwrap().publication.quarantined());assert_eq!(p.handles.lock().entries().count(),0);
  MODE.store(0,Release);let p=fixture();let h=dispatch(p.clone(),[1,2,3,4,0,0]).unwrap();let session=LAST.lock().as_ref().unwrap().clone();assert!(session.publication.ready());let table=p.handles.lock();assert_eq!(table.get(h as u32).unwrap().rights&rights::TRANSFER,0);drop(table);p.handles.lock().remove(h as u32).unwrap();assert!(session.publication.ready());
 }
 #[test]fn actual_nonblocking_drain_retains_racing_notification(){
  let n=Arc::new(Notification{bits:WaitCell(spin::Mutex::new(3)),signals:Signals});assert_eq!(n.take_pending_bits(),3);assert_eq!(n.take_pending_bits(),0);
  for _ in 0..128{let other=n.clone();let worker=std::thread::spawn(move||other.bits.with(|bits|*bits|=1));let first=n.take_pending_bits();worker.join().unwrap();assert_eq!(first|n.take_pending_bits(),1);}
 }
}
'''
# Use the actual production rights arm rather than a mirrored expected value.
rights_arm=re.search(r'Object::WlfwSession\(_\) => [^,]+,',obj).group(0)
s=s.replace('Object::WlfwSession(_)=>rights::READ|rights::WRITE|rights::DUPLICATE,',rights_arm)
(out/'lib.rs').write_text(s);subprocess.run(['cargo','test','--manifest-path',str(out/'Cargo.toml'),'--target-dir',str(out/'cargo'),'--','--test-threads=1'],check=True)
print(json.dumps({'actual_source':['syscall/wlfw.rs','get_obj macro','HandleTable','IncomingHandles','fixed123 AArch64 dispatcher body','Notification.take_pending_bits','publication::Attempt'],'boundary':'Hardware acquisition/guard outcomes, Process and account charges instrumented. Actual production backend separately compiled/tested with refusal-only owners; no manufactured hardware-ready claim.','sha256':{n:hashlib.sha256((root/n).read_bytes()).hexdigest()for n in ['dross/kernel/src/syscall/wlfw.rs','dross/kernel/src/platform/aarch64/qcom_wlfw.rs','dross/kernel/src/syscall.rs','dross/kernel/src/ipc.rs']}},indent=2))
