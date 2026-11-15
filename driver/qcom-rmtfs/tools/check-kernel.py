#!/usr/bin/env python3
"""Actual bind/seal, handle-table and publication algorithms on synthetic CPU owners.

No native owner/provider is installed. The hardware boundary is modeled and
native admission is separately compiled/qualified; this is no per-CDB proof.
"""
import argparse,hashlib,json,re,subprocess,os
import sys as python_sys
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('--out',type=Path,required=True);p.add_argument('--dtb',type=Path,required=True);a=p.parse_args();r=Path(__file__).resolve().parents[3];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True);k=r/'dross/kernel/src';board=k/'platform/aarch64'
def function(text,marker):
 start=text.index(marker);at=text.index('{',start);end=at+1;depth=1
 while depth:depth+=(text[end]=='{')-(text[end]=='}');end+=1
 return text[start:end]
power=(board/'qcom_power.rs').read_text();bound=function(power,'    fn bound(');verify=function(power,'    pub(crate) fn verify_rmtfs_source(')
smmu=(board/'smmu.rs').read_text();scope=function(smmu,'    pub(super) fn rmtfs_source_scope(');domain_verify=function(smmu,'    pub(super) fn verify_rmtfs_source(')
obj=(k/'object.rs').read_text();obj=re.sub(r'\s*#\[cfg\(target_arch\s*=\s*"aarch64"\)\]', '',obj);(out/'object.rs').write_text(obj)
attachment=(board/'qcom_rmtfs_attachment.rs').read_text()+'''\n#[cfg(test)]pub(crate) fn fixture_poisoned(claim:&Claim)->bool{claim.phase.load(Ordering::Acquire)==POISONED}\n'''
(out/'attachment.rs').write_text(attachment)
back=(board/'qcom_rmtfs.rs').read_text().replace('#[path="qcom_rmtfs_attachment.rs"]','#[path='+json.dumps(str(out/'attachment.rs'))+']')+'''\n#[cfg(test)]pub(crate) fn fixture_register(tree:&fdt::Fdt<'_>)->Result<(),Error>{register(tree)}\n#[cfg(test)]pub(crate) fn fixture_byte(b:&Backing,index:usize)->u8{let mut v=[0];b.images[index].read(0,&mut v).unwrap();v[0]}\n''';back+='''\n#[cfg(test)]pub(crate) fn fixture_ready(b:&Backing,v:bool){b.ready.store(v,Ordering::Release)}\n#[cfg(test)]pub(crate) fn fixture_unsealed(b:&Backing){b._issuer.inner.lock().phase=Phase::Bound;}\n'''
(out/'qcom_rmtfs.rs').write_text(back)
sys=(k/'syscall.rs').read_text();incoming=sys[sys.index('struct IncomingHandles {'):sys.index('fn insert(incoming:')];incoming=re.sub(r'\s*#\[cfg\(target_arch\s*=\s*"aarch64"\)\]', '',incoming)
source='''#![allow(dead_code)]
extern crate alloc;
use alloc::sync::Arc;use dross_abi::Error;
#[macro_export]macro_rules! println{($($t:tt)*)=>{{let _=format_args!($($t)*);}}}
mod time{pub static NOW:core::sync::atomic::AtomicU64=core::sync::atomic::AtomicU64::new(0);pub fn now_ns()->u64{NOW.load(core::sync::atomic::Ordering::Acquire)}}
mod sched{pub struct Thread;pub fn try_current_process()->Option<alloc::sync::Arc<crate::process::Process>>{None}}
mod control{pub struct Execution;}mod timer{pub struct Timer;}mod events{pub struct EventQueue;#[derive(Clone)]pub struct HandleLease;impl HandleLease{pub fn new()->Self{Self}}}
mod ipc{pub struct ChannelEnd;pub struct Notification;}mod irq{pub struct Interrupt;}
mod fixture{#[cfg(test)]pub fn invoke(frame:&mut[u64;8]){assert_eq!(frame[0],0x42000c16);assert_eq!(frame[1],0x1117);*frame=[0;8];}}
'''
source+='#[path='+json.dumps(str(k/'account.rs'))+']mod account;\n#[path='+json.dumps(str(k/'resource.rs'))+']mod resource;\n#[path='+json.dumps(str(out/'object.rs'))+']mod object;\n'
source+='''mod process{use super::*;pub struct Process{pub account:Arc<crate::account::Account>,pub handles:spin::Mutex<crate::object::HandleTable>}impl Process{pub fn fixture(limit:u64)->Arc<Self>{let account=crate::account::Account::new(limit);Arc::new(Self{account:account.clone(),handles:spin::Mutex::new(crate::object::HandleTable::new(account))})}}}
mod memory{
 use super::*;use alloc::vec::Vec;use crate::account::{Account,Charge};use core::sync::atomic::{AtomicUsize,AtomicU64,Ordering::*};
 pub static READS:AtomicUsize=AtomicUsize::new(0);pub static BACK_READS:AtomicUsize=AtomicUsize::new(0);pub static STEP:AtomicU64=AtomicU64::new(0);pub static DIRTY_FREES:AtomicUsize=AtomicUsize::new(0);
 pub struct Memory{bytes:spin::Mutex<Vec<u8>>,private:bool,copy:bool,immutable:bool,physical:Option<u64>,_charge:Option<Charge>}
 impl Memory{
  pub fn fixture(n:u64,value:u8,private:bool)->Arc<Self>{Arc::new(Self{bytes:spin::Mutex::new(alloc::vec![value;n as usize]),private,copy:false,immutable:false,physical:None,_charge:None})}
  pub fn anonymous_preemptible(n:u64,_:bool,_:bool,account:Arc<Account>)->Result<Self,Error>{let charge=account.reserve(n)?;Ok(Self{bytes:spin::Mutex::new(alloc::vec![0;n as usize]),private:true,copy:true,immutable:false,physical:None,_charge:Some(charge)})}
  pub fn fixture_module(n:u64)->Arc<Self>{Arc::new(Self{bytes:spin::Mutex::new(alloc::vec![0;n as usize]),private:false,copy:false,immutable:true,physical:None,_charge:None})}
  #[cfg(not(test))]pub fn dma_noncached_in(_:u64,_:Arc<Account>)->Result<Self,Error>{Err(Error::NotSupported)}
  #[cfg(test)]pub fn dma_noncached_in(n:u64,account:Arc<Account>)->Result<Self,Error>{static NEXT:AtomicU64=AtomicU64::new(0x90000000);let charge=account.reserve(n)?;Ok(Self{bytes:spin::Mutex::new(alloc::vec![0;n as usize]),private:false,copy:false,immutable:false,physical:Some(NEXT.fetch_add(0x400000,AcqRel)),_charge:Some(charge)})}
  pub fn is_dma_noncached(&self)->bool{self.physical.is_some()}pub fn dma_noncached_physical(&self)->Option<u64>{self.physical}pub fn is_immutable(&self)->bool{self.immutable}pub fn is_ram(&self)->bool{true}
  pub fn size(&self)->u64{self.bytes.lock().len()as u64}pub fn is_normal_noncached(&self)->bool{false}pub fn writable(&self)->bool{!self.immutable}
  pub fn is_private_output(&self,n:u64)->bool{self.private&&self.size()==n}
  pub fn read(&self,o:u64,b:&mut[u8])->Result<(),Error>{if self.copy&&self.physical.is_none(){BACK_READS.fetch_add(1,AcqRel);}if !self.copy&&self.physical.is_none(){READS.fetch_add(1,AcqRel);crate::time::NOW.fetch_add(STEP.load(Acquire),AcqRel);}b.copy_from_slice(&self.bytes.lock()[o as usize..o as usize+b.len()]);Ok(())}
  pub fn write(&self,o:u64,b:&[u8])->Result<(),Error>{self.bytes.lock()[o as usize..o as usize+b.len()].copy_from_slice(b);Ok(())}
 }
 impl Drop for Memory{fn drop(&mut self){if self.copy&&self.physical.is_none()&&self.bytes.lock().iter().any(|b|*b!=0){DIRTY_FREES.fetch_add(1,AcqRel);}}}
}
mod iommu{
 use super::*;use core::sync::atomic::{AtomicBool,Ordering};
 #[derive(Clone,Copy,Eq,PartialEq)]pub struct UfsScope{controller:u64,gcc:u64,smmu:u64,smmu_size:u64,stream:u32,mask:u32,irq:u32}
 #[derive(Clone,Copy,Eq,PartialEq)]enum Master{Ufs,Gpu}
 struct Group{master:Master,scope:UfsScope,words:[u32;4],failed:bool}
 pub static HEALTH_FAIL:AtomicBool=AtomicBool::new(false);pub struct Domain{group:Group,installed:AtomicBool}
 fn master_quiescent(g:&Group)->Result<(),Error>{if g.words.iter().any(|w|*w!=0){Err(Error::Busy)}else{Ok(())}}
 impl Domain{
  pub fn fixture(gpu:bool,busy:bool)->Arc<Self>{Arc::new(Self{group:Group{master:if gpu{Master::Gpu}else{Master::Ufs},scope:UfsScope{controller:0x1d84000,gcc:0x100000,smmu:0x15000000,smmu_size:0x80000,stream:0x100,mask:15,irq:128},words:[busy as u32,0,0,0],failed:false},installed:AtomicBool::new(true)})}
  fn healthy(&self)->Result<(),Error>{if self.group.failed||HEALTH_FAIL.load(Ordering::Acquire){Err(Error::AccessDenied)}else{Ok(())}}
  // The kernel's Apps/UFS domain answers for its holder (smmu.rs held_by); the fixtures' processes all hold theirs.
  pub fn held_by(&self,_:&crate::process::Process)->bool{true}
'''+scope.replace('pub(super)','pub(crate)')+'\n'+domain_verify.replace('pub(super)','pub(crate)')+'''\n }
}
mod board{
 pub mod qcom_adsp_prepare{pub struct InitializedSession;}
 pub mod qcom_adsp_start{pub struct RunningSession;}
 @MSS_MODELS@
 pub mod qcom_power{
  use super::super::*;use alloc::sync::Weak;use crate::process::Process;
  pub type LeaseArc=Arc<Lease>;const UFS:u64=1;struct After{transfer_run:u32,task_run:u32}struct Stop{after:After}impl Stop{fn after(&self)->&After{&self.after}}struct Held(Stop);impl Held{fn receipt(&self)->&Stop{&self.0}}
  enum Receipt{Ufs(Held),Other}pub struct Lease{owner:spin::Mutex<Weak<Process>>,profile:u64,receipt:Receipt,current:bool}
  struct Owner;impl Owner{fn verify(&self,l:&Lease)->Result<(),Error>{if l.current{Ok(())}else{Err(Error::Busy)}}}
  fn with_existing_owner<T>(f:impl FnOnce(&Owner)->Result<T,Error>)->Result<T,Error>{f(&Owner)}
  impl Lease{pub fn fixture(p:&Arc<Process>,profile:u64,current:bool)->Arc<Self>{Arc::new(Self{owner:spin::Mutex::new(Arc::downgrade(p)),profile,receipt:Receipt::Ufs(Held(Stop{after:After{transfer_run:0,task_run:0}})),current})}
'''+bound+'\n'+verify+'''\n }
 }
 pub mod qcom_watchdog_runtime{
  use super::super::*;use core::sync::atomic::{AtomicUsize,AtomicBool,Ordering::*};pub static BORROW_FAIL:AtomicBool=AtomicBool::new(false);pub static BORROWS:AtomicUsize=AtomicUsize::new(0);pub static FAULTS:AtomicUsize=AtomicUsize::new(0);pub static COMPLETE_FAIL:AtomicBool=AtomicBool::new(false);
  pub struct FiniteGuard{expires:u64,complete:bool}
  #[cfg(test)]pub fn fixture_discovery()->FiniteGuard{FiniteGuard{expires:crate::time::now_ns()+6_000_000_000,complete:false}}
  pub fn borrow_rmtfs_snapshot()->Result<FiniteGuard,Error>{BORROWS.fetch_add(1,AcqRel);if BORROW_FAIL.load(Acquire){return Err(Error::NotSupported)}Ok(FiniteGuard{expires:crate::time::now_ns()+4_000_000_000,complete:false})}
  impl FiniteGuard{pub fn deadline(&self)->u64{self.expires}pub fn verify_deadline(&self,now:u64,deadline:u64)->Result<(),Error>{if now>=deadline||deadline>self.expires{Err(Error::TimedOut)}else{Ok(())}}pub fn complete_after_healthy_operation(&mut self)->Result<(),Error>{if COMPLETE_FAIL.load(Acquire){return Err(Error::AccessDenied)}self.verify_deadline(crate::time::now_ns(),self.expires)?;self.complete=true;Ok(())}}
  impl Drop for FiniteGuard{fn drop(&mut self){if !self.complete{FAULTS.fetch_add(1,AcqRel);}}}
 }
'''
models=(r/'driver/qcom-rmtfs/fixtures/mss_models.rs').read_text().replace('@RFSA_PATH@',str(board/'qcom_rfsa_buffer.rs')).replace('@SCM_LOCK_PATH@',str(board/'qcom_scm_lock.rs')).replace('@ACQUISITION_DROP@',function((board/'qcom_wlfw.rs').read_text(),'impl Drop for Acquisition'))
source=source.replace('@MSS_MODELS@',models)
source+='#[path='+json.dumps(str(out/'qcom_rmtfs.rs'))+']pub mod qcom_rmtfs;\n}\n'
source+='''mod syscall{use super::*;use crate::process::Process;use crate::object::Entry;type R=Result<u64,Error>;const MSG_HANDLES:usize=dross_abi::MSG_HANDLES;
'''+incoming+'\n#[path='+json.dumps(str(k/'syscall/rmtfs.rs'))+']mod rmtfs;\n#[cfg(test)]#[path='+json.dumps(str(r/'driver/qcom-rmtfs/fixtures/kernel_models.rs'))+']mod tests;\n}\n'
wlfw=(k/'syscall/wlfw.rs').read_text();wlfw=wlfw.replace(function(wlfw,'pub(super) fn inputs('),'',1);wlfw=re.sub(r'#\[cfg\(not\(target_arch\s*=\s*"aarch64"\)\)\]','',wlfw);wlfw=re.sub(r'pub\(super\) struct Inputs;','',wlfw);wlfw=re.sub(r'#\[cfg\(target_arch\s*=\s*"aarch64"\)\]','',wlfw);(out/'wlfw.rs').write_text(wlfw)
source=source.replace('mod syscall{use super::*;','mod syscall{#[path='+json.dumps(str(out/'wlfw.rs'))+']mod wlfw;use super::*;')
(out/'lib.rs').write_text(source);(out/'Cargo.toml').write_text('[package]\nname="rmtfs-kernel-models"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[features]\naudit-test=[]\n[dependencies]\nspin="0.10"\nfdt="0.1.5"\ndross-abi={path='+json.dumps(str(r/'dross/abi'))+'}\nwcn3990={path='+json.dumps(str(r/'driver/wcn3990'))+'}\nqcom-mdt={path='+json.dumps(str(r/'driver/qcom-mdt'))+'}\nqcom-platform={path='+json.dumps(str(r/'dross/user/qcom-platform'))+',default-features=false}\nqcom-rmtfs={path='+json.dumps(str(r/'driver/qcom-rmtfs'))+'}\n[lib]\npath="lib.rs"\n')
# ABL runtime board8/0 is directly observed in cold-metadata-1. Keep the
# preloader fixture as a refusal, and change only board-id for CPU owners.
python_sys.path.insert(0,str(r/'dross/phone'));import fdt
preloader=a.dtb.read_bytes();tree=fdt.parse(preloader)
assert tree.find('/').props['qcom,board-id']==bytes(8)
tree.find('/').set('qcom,board-id',b'\0\0\0\x08'+bytes(4))
runtime=out/'runtime-board8.dtb';runtime.write_bytes(tree.pack())
env=dict(os.environ,RMTFS_DTB=str(runtime),RMTFS_PRELOADER_DTB=str(a.dtb.resolve()))
for case in ['normal','bind-boundary','domain-busy','source-shape','guard-admission-fail','publish-timeout','rights','duplicates','cross-process','wrong-lease','wrong-domain','copy-timeout','too-late','allocation','guard-failure','foreign-publication','stale','observer','observer-failure','wlfw-boundary','claim-unready','claim-unsealed','claim-other-process','claim-no-budget','claim-once','claim-publish','claim-publish-fail','claim-cancel','claim-observer']:
 subprocess.run(['cargo','test','--manifest-path',str(out/'Cargo.toml'),'--target-dir',str(out/'cargo'),'--','syscall::tests::model','--exact','--test-threads=1'],env=dict(env,RMTFS_CASE=case),check=True)
 print('PASS',case,flush=True)
inputs=[board/'qcom_rmtfs.rs',k/'syscall/rmtfs.rs',k/'syscall.rs',k/'object.rs',k/'resource.rs',k/'account.rs',board/'qcom_power.rs',board/'smmu.rs',r/'driver/qcom-rmtfs/fixtures/kernel_models.rs',Path(__file__).resolve()]
print(json.dumps({'hardware_operations':0,'cases':29,'runtime_board_fixture':'Observed8/0, all other properties retain preloader input','preloader_dtb_sha256':hashlib.sha256(preloader).hexdigest(),'runtime_fixture_sha256':hashlib.sha256(runtime.read_bytes()).hexdigest(),'boundary':__doc__,'source_sha256':{str(p.relative_to(r)):hashlib.sha256(p.read_bytes()).hexdigest()for p in inputs}},indent=2))
