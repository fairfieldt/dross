#!/usr/bin/env python3
"""Compile actual isolated MSS modules; instrument only SMC/MMIO boundaries on host."""
import argparse,json,re,subprocess,sys,hashlib,os
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('--out',type=Path,required=True);p.add_argument('--session-source',type=Path);a=p.parse_args();repo=Path(__file__).resolve().parents[3];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True);platform=repo/'dross/kernel/src/platform/aarch64'
# qcom-platform registration stays untouched during the parent integration freeze.
shim=out.parent/(out.name+'-platform');(shim/'src').mkdir(parents=True,exist_ok=True)
(shim/'Cargo.toml').write_text('[package]\nname="mss-platform-shim"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\nreal-platform={package="qcom-platform",path='+json.dumps(str(repo/'dross/user/qcom-platform'))+'}\n')
(shim/'src/lib.rs').write_text('#![no_std]\nextern crate alloc;\npub use real_platform::*;\n#[path='+json.dumps(str(repo/'dross/user/qcom-platform/src/mss.rs'))+'] pub mod mss;\n')
(out/'Cargo.toml').write_text('[package]\nname="kernel-mss-check"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\nspin="0.10"\nfdt="=0.1.5"\ndross-abi={path='+json.dumps(str(repo/'dross/abi'))+'}\nqcom-mdt={path='+json.dumps(str(repo/'driver/qcom-mdt'))+'}\nqcom-mss={path='+json.dumps(str(repo/'driver/qcom-mss'))+'}\nqcom-audio={path='+json.dumps(str(repo/'driver/qcom-audio'))+'}\nwcn3990={path='+json.dumps(str(repo/'driver/wcn3990'))+'}\nqcom-platform={package="mss-platform-shim",path='+json.dumps(str(shim))+'}\n[lib]\npath="lib.rs"\n')
modules=['qcom_mss_io','qcom_mss_irq','qcom_mss_assign','qcom_mss_smem','qcom_mss_staging','qcom_aop','qcom_adsp_power','qcom_mss_power','qcom_mss_session']
for name in modules:
 s=(a.session_source if name=='qcom_mss_session' and a.session_source else platform/(name+'.rs')).read_text()
 if name=='qcom_mss_assign':
  s,n=re.subn(r'unsafe\s*\{\s*core::arch::asm!\(\s*"smc #0".*?\)\s*;?\s*\}',r'#[cfg(all(target_arch="aarch64",target_os="none"))]\g<0>\n#[cfg(not(all(target_arch="aarch64",target_os="none")))]crate::monitor(&mut frame);',s,flags=re.S);assert n==1
 else:
  s=re.sub(r'unsafe\s*\{\s*core::arch::asm!\(\s*"dsb sy",\s*options\(nostack,\s*preserves_flags\)\)\s*;?\s*\}',r'#[cfg(all(target_arch="aarch64",target_os="none"))]\g<0>',s)
 if name=='qcom_mss_smem':
  start=s.index('fn kick_glink()');opening=s.index('{',start);end=opening+1;depth=1
  while depth:depth+=(s[end]=='{')-(s[end]=='}');end+=1
  original=s[start:end]
  s=s[:start]+'#[cfg(target_os="none")]'+original+'\n#[cfg(not(target_os="none"))]fn kick_glink(){crate::kick(1<<12)}'+s[end:]
 if name=='qcom_mss_session' and a.session_source:
  s+='''
#[cfg(test)]mod backend_authority_tests{
 use super::*;use crate::resource;
 #[test]fn backend_validates_exact_authority_before_any_lease_or_hardware_observation(){
  use resource::{Kind,Resource};let process=Arc::new(Process);
  for (kind,base,size,error) in [(Kind::Other,1,1,Error::WrongType),(Kind::MssStart,0,1,Error::AccessDenied),(Kind::MssStart,1,2,Error::AccessDenied),(Kind::MssStart,1,1,Error::NotSupported)]{
   let image=Arc::new(Memory::dma_noncached(4096).unwrap());
   assert_eq!(start(&process,&Resource{kind,base,size},image.clone(),image),Err(error));
  }
 }
}
'''
 (out/(name+'.rs')).write_text(s)
# The registered child is compiled unchanged; only its device boundaries use
# the same refusal-only host owners as the parent MSS module.
(out/'qcom_aop_tests.rs').write_text((platform/'qcom_aop_tests.rs').read_text())
(out/'qcom_adsp_inventory_tests.rs').write_text((platform/'qcom_adsp_inventory_tests.rs').read_text())
(out/'qcom_wlan_asset.rs').write_text((platform/'qcom_wlan_asset.rs').read_text())
(out/'qcom_wlfw.rs').write_text((platform/'qcom_wlfw.rs').read_text()+r'''
#[cfg(test)]mod wlfw_refusal_tests{
 use super::*;
 #[test]fn actual_fdt_metadata_and_no_mss_receipt_never_create_a_session(){
  let tree=fdt::Fdt::new(include_bytes!("current.dtb")).unwrap();assert!(admit(&tree).is_ok());
  let bad=fdt::Fdt::new(include_bytes!("bad-glink.dtb")).unwrap();assert!(admit(&bad).is_err());
  let p=Arc::new(Process);
  for (kind,base,size,error) in [(Kind::Other,1,1,Error::WrongType),(Kind::WlfwDiscovery,0,1,Error::AccessDenied),(Kind::WlfwDiscovery,1,2,Error::AccessDenied)]{
   assert!(matches!(acquire(&p,&Resource{kind,base,size},Arc::new(crate::memory::Memory::dma_noncached(4096).unwrap())),Err(e)if e==error));
  }
  let a=Resource{kind:Kind::WlfwDiscovery,base:1,size:1};
  assert!(matches!(acquire(&p,&a,Arc::new(crate::memory::Memory::dma_noncached(4096).unwrap())),Err(Error::NotSupported)));
  register(&tree).unwrap();assert!(matches!(acquire(&p,&a,Arc::new(crate::memory::Memory::dma_noncached(4096).unwrap())),Err(Error::AccessDenied)));
  assert!(!USED.load(Ordering::Acquire));assert!(LINK.lock().is_none());
 }
}
''')
source='''#![no_std]
#![allow(dead_code)]
extern crate alloc;
#[cfg(test)]extern crate std;
#[macro_export] macro_rules! println {($($arg:tt)*)=>{{let _=core::hint::black_box(format_args!($($arg)*));}}}
use dross_abi::Error;
pub mod memory {
 use super::*;use alloc::vec::Vec;use spin::Mutex;
 pub struct Memory{bytes:Mutex<Vec<u8>>,pa:u64}
 impl Memory{
  pub fn dma_noncached(n:u64)->Result<Self,Error>{Ok(Self{bytes:Mutex::new(alloc::vec![0;n as usize]),pa:if n==4096{0x88010000}else{0x88000000}})}
  pub fn size(&self)->u64{self.bytes.lock().len()as u64}
  pub fn is_dma_noncached(&self)->bool{true}
  pub fn dma_noncached_physical(&self)->Option<u64>{Some(self.pa)}
  pub fn is_ram(&self)->bool{true}
  pub fn is_immutable(&self)->bool{true}
  pub fn writable(&self)->bool{false}
  pub fn page_phys(&self,index:usize)->u64{self.pa+index as u64*4096}
  pub fn write(&self,o:u64,b:&[u8])->Result<(),Error>{self.bytes.lock()[o as usize..o as usize+b.len()].copy_from_slice(b);Ok(())}
  pub fn read(&self,o:u64,b:&mut[u8])->Result<(),Error>{b.copy_from_slice(&self.bytes.lock()[o as usize..o as usize+b.len()]);Ok(())}
 }
}
pub mod ipc{
 pub struct Notification{bits:core::sync::atomic::AtomicU64}
 impl Notification{pub fn new()->Result<Self,dross_abi::Error>{Ok(Self{bits:core::sync::atomic::AtomicU64::new(0)})}pub fn pending_bits(&self)->u64{self.bits.load(core::sync::atomic::Ordering::Acquire)}pub fn take_pending_bits(&self)->u64{self.bits.swap(0,core::sync::atomic::Ordering::AcqRel)}pub fn signal(&self,b:u64){self.bits.fetch_or(b,core::sync::atomic::Ordering::AcqRel);}}
}
pub mod irq{
 use super::*;use alloc::sync::Arc;use core::sync::atomic::{AtomicU64,Ordering::*};
 pub static FAIL:AtomicU64=AtomicU64::new(0);pub static HARDWARE:AtomicU64=AtomicU64::new(0);pub static ACTIVE:AtomicU64=AtomicU64::new(0);pub static PENDING_READS:AtomicU64=AtomicU64::new(0);pub static MASKED:AtomicU64=AtomicU64::new(0);pub static CONFIGURED:AtomicU64=AtomicU64::new(0);pub static DROPS:AtomicU64=AtomicU64::new(0);pub static NOTIFICATION:spin::Mutex<Option<Arc<crate::ipc::Notification>>>=spin::Mutex::new(None);
 pub struct Interrupt;
 impl Interrupt{pub fn ack(&self){}pub(crate) fn pending(&self)->Result<bool,Error>{PENDING_READS.fetch_add(1,AcqRel);Ok(HARDWARE.load(Acquire)!=0||ACTIVE.load(Acquire)!=0||MASKED.load(Acquire)!=0)}pub fn bind(source:u32,cpu:u32,n:Arc<crate::ipc::Notification>,bits:u64)->Result<Self,Error>{assert!([298,481].contains(&source));assert_eq!((cpu,bits),(0,1));if FAIL.load(Acquire)!=0{return Err(Error::Busy)}*NOTIFICATION.lock()=Some(n);Ok(Self)}}
 impl Drop for Interrupt{fn drop(&mut self){DROPS.fetch_add(1,AcqRel);}}
 pub fn configure(source:u32,edge:bool){assert_eq!((source,edge),(298,true));CONFIGURED.fetch_add(1,AcqRel);}
}
pub mod process{pub struct Process;}
pub mod resource{#[derive(PartialEq)]pub enum Kind{MssStart,WlfwDiscovery,Other}pub struct Resource{pub kind:Kind,pub base:u64,pub size:u64}}
pub mod time{pub static TIME:core::sync::atomic::AtomicU64=core::sync::atomic::AtomicU64::new(0);pub fn now_ns()->u64{TIME.load(core::sync::atomic::Ordering::Acquire)}}
pub mod mem{pub fn map_mmio(_:u64,_:u64)->u64{panic!("Physical MMIO prohibited in harness")}}
pub mod paging {pub mod smem_readonly {pub struct Mapping {base:u64}impl Mapping {pub fn base(&self)->u64{self.base}#[cfg(test)]pub unsafe fn fixture(base:u64)->Self{Self{base}}}}pub const DEVICE_MAP:u64=0xffff808000000000;pub mod mss{include!("reservations.rs");pub unsafe fn map_mss(_:MssRange,_:&Reservations)->Result<u64,Error>{panic!("Physical map prohibited in harness")}}}
static MODE:core::sync::atomic::AtomicU64=core::sync::atomic::AtomicU64::new(0);
static CALLS:core::sync::atomic::AtomicU64=core::sync::atomic::AtomicU64::new(0);
fn kick(mask:u32){assert_eq!(mask,1<<12)}
fn monitor(frame:&mut[u64;8]){use core::sync::atomic::Ordering::*;let n=CALLS.fetch_add(1,AcqRel);assert_eq!(frame[1],0x1117);assert_eq!(frame[2],0x88010040);assert_eq!(frame[3],16);assert_eq!(frame[4],0x88010000);assert_eq!(frame[5],0x880100c0);
 match MODE.load(Acquire){1=>{assert_eq!(frame[0],0x42000c16);frame[0]=0;frame[1]=0},2=>{if n==0{frame[0]=1;frame[6]=0xabc;}else{assert_eq!(frame[0],1);assert_eq!(frame[6],0xabc);frame[0]=0;frame[1]=0}},3=>{frame[0]=0;frame[1]=0x22},4=>{frame[0]=0x123},6=>{frame[0]=0;frame[1]=if n==1{0x22}else{0}},_=>panic!("SMC prohibited unless explicit test fixture")}}

pub mod platform{
 pub mod qcom_power{
  use super::super::*;use alloc::sync::Arc;use crate::process::Process;
  pub struct Lease;pub type LeaseArc=Arc<Lease>;
  impl Lease{pub fn verify_mss_owner(&self,_:&Arc<Process>)->Result<(),Error>{Err(Error::NotSupported)}}
  pub fn mss_lease_for(_:&Arc<Process>)->Result<LeaseArc,Error>{Err(Error::NotSupported)}
  pub(super) fn mss_resources(_:&Arc<Process>,_:&LeaseArc)->Result<super::qcom_mss_io::Resources,Error>{Err(Error::NotSupported)}
  pub fn mss_proxy_clocks(_:&Arc<Process>,_:&LeaseArc)->Result<(),Error>{Err(Error::NotSupported)}
  pub fn mss_reset_clocks(_:&Arc<Process>,_:&LeaseArc)->Result<(),Error>{Err(Error::NotSupported)}
  pub unsafe fn mss_reset_completed(_:&Arc<Process>,_:&LeaseArc)->Result<(),Error>{Err(Error::NotSupported)}
  pub fn mss_active_clocks(_:&Arc<Process>,_:&LeaseArc)->Result<(),Error>{Err(Error::NotSupported)}
  pub unsafe fn mss_transfer_proxy(_:&Arc<Process>,_:&LeaseArc)->Result<(),Error>{Err(Error::NotSupported)}
 }
 pub mod qcom_watchdog_runtime{use super::super::*;pub struct FiniteGuard;pub fn borrow_mss()->Result<FiniteGuard,Error>{Err(Error::NotSupported)}pub fn borrow_wlfw_discovery()->Result<FiniteGuard,Error>{Err(Error::NotSupported)}impl FiniteGuard{pub fn deadline(&self)->u64{0}pub fn verify_deadline(&self,_:u64,_:u64)->Result<(),Error>{Err(Error::NotSupported)}pub fn complete_after_healthy_operation(&mut self)->Result<(),Error>{Err(Error::NotSupported)}}}
'''
source+='#[path='+json.dumps(str(platform/'qcom_scm_lock.rs'))+'] pub mod qcom_scm;\n'
source+='#[path='+json.dumps(str(platform/'qcom_adsp_inventory_model.rs'))+'] mod qcom_adsp_inventory_model;\n'
for name in modules:source+='#[path='+json.dumps(str(out/(name+'.rs')))+'] mod '+name+';\n'
source+='''#[cfg(test)] mod tests{use super::*;
 #[test]fn actual_adapted_fdt_admits_but_stock_without_smem_nomap_does_not(){let current=include_bytes!("current.dtb");let stock=include_bytes!("stock.dtb");assert!(qcom_mss_io::admit(&fdt::Fdt::new(current).unwrap()).is_ok());assert!(qcom_mss_io::admit(&fdt::Fdt::new(stock).unwrap()).is_err());}
 #[test]fn actual_assign_backend_rebuilds_frame_resumes_a6_and_quarantines_unknown(){
  use alloc::sync::Arc;use core::sync::atomic::Ordering::*;use qcom_mss::assign::*;use crate::{MODE,CALLS};
  let mut owner=unsafe{qcom_mss_assign::Assignments::new(Arc::new(crate::memory::Memory::dma_noncached(8192).unwrap()),Arc::new(qcom_power::Lease))}.unwrap();
  let p=Assignment::new(Range::MBA,Owners::Hlos,Owners::Q6).unwrap();MODE.store(1,Release);CALLS.store(0,Release);owner.apply(&p,1000000).unwrap();assert_eq!(CALLS.load(Acquire),1);
  let p=Assignment::new(Range::MBA,Owners::Q6,Owners::Hlos).unwrap();MODE.store(2,Release);CALLS.store(0,Release);owner.apply(&p,1000000).unwrap();assert_eq!(CALLS.load(Acquire),2);
  let p=Assignment::new(Range::MPSS,Owners::Q6,Owners::Hlos).unwrap();CALLS.store(0,Release);assert!(owner.apply(&p,1000000).is_err());assert_eq!(CALLS.load(Acquire),0);
  let p=Assignment::new(Range::MBA,Owners::Hlos,Owners::Q6).unwrap();MODE.store(3,Release);assert!(owner.apply(&p,1000000).is_err());assert_eq!(owner.owners(Kind::Mba),Owners::Quarantined);
  for failure in [1,2,0]{
   let mut owner=unsafe{qcom_mss_assign::Assignments::new(Arc::new(crate::memory::Memory::dma_noncached(8192).unwrap()),Arc::new(qcom_power::Lease))}.unwrap();
   let mut bytes=alloc::vec![0xcc;64];let mut staging=unsafe{qcom_mss_staging::Staging::fixture(bytes.as_mut_ptr(),core::ptr::null_mut())};
   assert!(staging.mba(&owner,&[0x5a;16]).is_err());assert!(bytes.iter().all(|b|*b==0xcc));
   MODE.store(if failure==1{3}else if failure==2{6}else{1},Release);CALLS.store(0,Release);
   let first=unsafe{owner.confirm_mba_to_q6(1000000)};
   if failure==1{assert!(first.is_err());assert_eq!(CALLS.load(Acquire),1);assert!(staging.mba(&owner,&[0x5a;16]).is_err());assert!(bytes.iter().all(|b|*b==0xcc));assert!(unsafe{owner.confirm_mba_to_q6(1000000)}.is_err());continue}first.unwrap();
   assert!(staging.mba(&owner,&[0x5a;16]).is_err());let second=unsafe{owner.confirm_mba_to_hlos(1000000)};
   if failure==2{assert!(second.is_err());assert!(staging.mba(&owner,&[0x5a;16]).is_err());assert!(bytes.iter().all(|b|*b==0xcc));assert!(unsafe{owner.confirm_mba_to_hlos(1000000)}.is_err());}else{second.unwrap();staging.mba(&owner,&[0x5a;16]).unwrap();assert_eq!(&bytes[..16],&[0x5a;16]);assert!(bytes[16..].iter().all(|b|*b==0xcc));}
   assert_eq!(CALLS.load(Acquire),2);
  }
  let mut owner=unsafe{qcom_mss_assign::Assignments::new(Arc::new(crate::memory::Memory::dma_noncached(8192).unwrap()),Arc::new(qcom_power::Lease))}.unwrap();MODE.store(4,Release);assert!(owner.apply(&p,1000000).is_err());assert!(qcom_scm::Serialization::acquire().is_err());assert!(owner.apply(&p,1000000).is_err());
 }
 #[test]fn owned_watchdog_claims_before_configuration_and_retains_latched_fault(){
  use crate::irq;use core::sync::atomic::Ordering::*;
  let tree=fdt::Fdt::new(include_bytes!("current.dtb")).unwrap();let resources=qcom_mss_io::admit(&tree).unwrap();irq::FAIL.store(1,Release);
  assert!(unsafe{qcom_mss_irq::Watchdog::bind(&resources)}.is_err());assert_eq!(irq::CONFIGURED.load(Acquire),0);
  irq::FAIL.store(0,Release);let watchdog=unsafe{qcom_mss_irq::Watchdog::bind(&resources)}.unwrap();assert_eq!(irq::CONFIGURED.load(Acquire),1);assert!(!watchdog.seen());watchdog.verify_quiet().unwrap();
  irq::HARDWARE.store(1,Release);assert!(watchdog.seen());irq::ACTIVE.store(1,Release);irq::HARDWARE.store(0,Release);assert!(watchdog.seen());irq::MASKED.store(1,Release);irq::ACTIVE.store(0,Release);assert!(watchdog.seen());irq::MASKED.store(0,Release);
  irq::NOTIFICATION.lock().as_ref().unwrap().signal(2);assert!(!watchdog.seen());irq::NOTIFICATION.lock().as_ref().unwrap().signal(1);irq::PENDING_READS.store(0,Release);assert!(watchdog.seen());assert_eq!(irq::PENDING_READS.load(Acquire),0);assert!(watchdog.verify_quiet().is_err());assert!(watchdog.seen());drop(watchdog);assert_eq!(irq::DROPS.load(Acquire),0);
 }
 #[test]fn bad_resources_refuse_before_mmio(){for file in [include_bytes!("bad-mask.dtb").as_slice(),include_bytes!("bad-mba.dtb").as_slice(),include_bytes!("bad-moved.dtb").as_slice()]{assert!(qcom_mss_io::admit(&fdt::Fdt::new(file).unwrap()).is_err())}}
 }}
'''
proof=(repo/'dross/kernel/src/arch/aarch64/paging_mss.rs').read_text().split('/// # Safety',1)[0]
proof='use crate::Error;\n'+proof[proof.index('#[derive'):].replace('use super::*;','')
(out/'reservations.rs').write_text(proof)
guard_match=re.search(r'pub unsafe trait OperationGuard: Send \{.*?\n\}',(platform/'qcom_power.rs').read_text(),re.S);assert guard_match
source=source.replace('  pub struct Lease;',guard_match[0]+'\n  pub struct Lease;')
(out/'lib.rs').write_text(source)
sys.path.insert(0,str(repo/'dross/phone'));import fdt
current=(repo/'dross/target/port-integration/dross-enchilada.dtb').read_bytes();(out/'current.dtb').write_bytes(current);(out/'stock.dtb').write_bytes((repo/'dross/target/phone-bringup/stock-merged.dtb').read_bytes())
t=fdt.parse(current);t.find('/soc/qcom,qmp-aop@c300000').set('qcom,irq-mask',(2).to_bytes(4,'big'));(out/'bad-mask.dtb').write_bytes(t.pack())
t=fdt.parse(current);t.find('/soc/qcom,glink-smem-native-xprt-modem@86000000').set('interrupts',b'\0'*12);(out/'bad-glink.dtb').write_bytes(t.pack())
t=fdt.parse(current);t.find('/soc/qcom,mss@4080000/qcom,mba-mem@0').set('memory-region',(175).to_bytes(4,'big'));(out/'bad-mba.dtb').write_bytes(t.pack())

t=fdt.parse(current);parent=t.find('/reserved-memory');mba=next(n for n in parent.children if n.props.get('reg')==(0x96600000).to_bytes(8,'big')+(0x200000).to_bytes(8,'big'));parent.children.remove(mba);t.find('/soc').children.append(mba)
replacement=fdt.Node('test-unreferenced-mba@96600000');replacement.set('reg',(0x96600000).to_bytes(8,'big')+(0x200000).to_bytes(8,'big'));replacement.set('no-map',b'');parent.children.append(replacement);(out/'bad-moved.dtb').write_bytes(t.pack())
env=dict(os.environ,ADSP_TEST_DTB=str(out/'current.dtb'))
subprocess.run(['cargo','test','--manifest-path',str(out/'Cargo.toml'),'--target-dir',str(out/'host'),'--','--test-threads=1'],check=True,env=env)
subprocess.run(['cargo','check','--manifest-path',str(out/'Cargo.toml'),'--target','aarch64-unknown-none','--target-dir',str(out/'aarch64')],check=True)
print(json.dumps({'source_sha256':{n:hashlib.sha256((a.session_source if n=='qcom_mss_session' and a.session_source else platform/(n+'.rs')).read_bytes()).hexdigest()for n in modules+['qcom_aop_tests','qcom_wlfw','qcom_wlan_asset']},'actual_operation_guard_trait_sha256':hashlib.sha256(guard_match[0].encode()).hexdigest(),'physical_calls':0,'boundary':'Actual ADSP read-only model and shared-lock CPU-fixture tests also execute;synthetic test-only Mapping is not native no-WB/admission proof. Actual new kernel modules compiled on host and AArch64; shared owner/guard APIs are refusal-only harness stubs, not production implementations. Actual FDT admission cases execute. The host never admits physical effects; actual registered production owner is compiled separately.'},indent=2))
