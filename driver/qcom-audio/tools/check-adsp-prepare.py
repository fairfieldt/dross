#!/usr/bin/env python3
"""Run actual fixed-call/session/backend source on CPU decision boundaries.

The real serialization, account, object/resource, fixed dispatcher and guarded
handle publication execute. Process/power/finite-guard and SMC-return fixtures
are explicit CPU boundaries. No native provider is installed by this harness.
Each scenario is a fresh process so an uncertain lane is never reset by a test.
"""
import argparse,copy,hashlib,importlib.util,json,os,re
from pathlib import Path
import subprocess
p=argparse.ArgumentParser(description=__doc__)
p.add_argument('--out',type=Path,required=True);p.add_argument('--dtb',type=Path,required=True);p.add_argument('--reference',type=Path,required=True)
p.add_argument('--fajita-q-overlay',type=Path,help='use the matching Fajita 10.3.12 base and stock overlay entry 21')
p.add_argument('--other-metadata',type=Path,help='a pinned signed MDT for the opposite board policy')
p.add_argument('--metadata',type=Path,required=True);a=p.parse_args();root=Path(__file__).resolve().parents[3];out=a.out.resolve();(out/'src').mkdir(parents=True,exist_ok=True)
spec=importlib.util.spec_from_file_location('phone_fdt',root/'dross/phone/fdt.py');fdt=importlib.util.module_from_spec(spec);spec.loader.exec_module(fdt)
input_bytes=a.dtb.read_bytes()
if a.fajita_q_overlay:
    overlay=a.fajita_q_overlay.read_bytes()
    assert hashlib.sha256(input_bytes).hexdigest()=='52d7ff0ac89faad5af73924fe97e09fea609914cbb161ebfbdb7d0bbc2a4f5a2'
    assert hashlib.sha256(overlay).hexdigest()=='ebbb35920224aed1e3132c29a51ea702e6db9340e5f105397cc4f323acd2b8d8'
    merged=out/'merged.dtb'
    subprocess.run(['fdtoverlay','-i',str(a.dtb),'-o',str(merged),str(a.fajita_q_overlay)],check=True)
    runtime=fdt.parse(merged.read_bytes())
    # ABL copies these root properties from the selected stock board overlay.
    for name in ('compatible','qcom,board-id','qcom,msm-id','model'):
        runtime.root.set(name,fdt.parse(overlay).root.props[name])
else:
    runtime=fdt.parse(input_bytes)
    runtime.root.set('qcom,board-id',(8).to_bytes(4,'big')+bytes(4))
raw=runtime.pack()
(out/'board.dtb').write_bytes(raw)
if a.fajita_q_overlay:
    for name,path,key,value in [
        ('bad-project','/','qcom,board-id',bytes.fromhex('00000008000000000000497000000029')),
        ('bad-revision','/','qcom,board-id',bytes.fromhex('00000008000000000000497100000028')),
        ('extra-cell','/','qcom,board-id',runtime.root.props['qcom,board-id']+bytes(4)),
        ('wrong-layout','/reserved-memory/mba_region@0x96500000','reg',bytes.fromhex('00000000966000000000000000200000')),
        ('wrong-reset','/soc/i2c@890000/tfa98xx@34','reset-gpio',bytes(12)),
        ('unknown-amp-status','/soc/i2c@890000/max98927@3a','status',b'unknown\0'),
        ('invalid-amp-status','/soc/i2c@890000/tfa98xx@34','status',b'ok\0extra\0')]:
        tree=fdt.parse(raw)
        tree.find(path).set(key,value)
        (out/('reject-'+name+'.dtb')).write_bytes(tree.pack())
preloader=fdt.parse(raw);preloader.find('/').set('qcom,board-id',bytes(8));(out/'preloader-board.dtb').write_bytes(preloader.pack())
for name,key,value in [('no-auth','qcom,pil-no-auth',b''),('active-clock','qcom,active-clock-names',b'unknown\0'),('wrong-pas','qcom,pas-id',(13).to_bytes(4,'big')),('vmid','qcom,subsys-vmid',(7).to_bytes(4,'big'))]:
    tree=fdt.parse(raw);tree.find('/soc/qcom,lpass@17300000').set(key,value);(out/(name+'.dtb')).write_bytes(tree.pack())
tree=fdt.parse(raw);node=tree.find('/soc/qcom,lpass@17300000');phandle=node.props['memory-region'];region=next(n for n in tree.find('/reserved-memory').children if n.props.get('phandle')==phandle);region.set('reg',(0x8c500000).to_bytes(8,'big')+(0x1000).to_bytes(8,'big'));(out/'wrong-carveout.dtb').write_bytes(tree.pack())
tree=fdt.parse(raw);node=copy.deepcopy(tree.find('/soc/qcom,lpass@17300000'));node.name='other-pas1';tree.find('/soc').children.append(node);(out/'duplicate-pas.dtb').write_bytes(tree.pack())
k=root/'dross/kernel/src/platform/aarch64'
source=r'''#![cfg(test)]
#![allow(dead_code)]
extern crate alloc;extern crate self as qcom_audio;
#[macro_export]macro_rules! println{($($a:tt)*)=>{std::println!($($a)*)};}
mod fixture{
 use core::sync::atomic::{AtomicBool,AtomicU64,Ordering};
 pub static NOW:AtomicU64=AtomicU64::new(0);pub static GUARD_AVAILABLE:AtomicBool=AtomicBool::new(true);pub static GUARD_HEALTHY:AtomicBool=AtomicBool::new(true);
 pub static TICK_ON_READ:AtomicBool=AtomicBool::new(false);
 pub static BORROWS:AtomicU64=AtomicU64::new(0);pub static GUARD_DROPS:AtomicU64=AtomicU64::new(0);pub static HEALTHY_COMPLETIONS:AtomicU64=AtomicU64::new(0);
 pub fn set_now(n:u64){NOW.store(n,Ordering::Release);}pub fn reset(){set_now(0);TICK_ON_READ.store(false,Ordering::Release);GUARD_AVAILABLE.store(true,Ordering::Release);GUARD_HEALTHY.store(true,Ordering::Release);}
}
mod time{pub fn now_ns()->u64{use core::sync::atomic::Ordering; if crate::fixture::TICK_ON_READ.load(Ordering::Acquire){crate::fixture::NOW.fetch_add(1_000_000,Ordering::AcqRel)}else{crate::fixture::NOW.load(Ordering::Acquire)}}}
mod sched{pub struct Thread;pub fn try_current_process()->Option<alloc::sync::Arc<crate::process::Process>>{None}pub fn preemption_window(){panic!("preemption window called while stopped-session spinlock held");}}
mod control{pub struct Execution;}mod timer{pub struct Timer;}mod events{pub struct EventQueue;#[derive(Clone)]pub struct HandleLease;impl HandleLease{pub fn new()->Self{Self}}}
mod ipc{pub struct ChannelEnd;pub struct Notification;}mod irq{pub struct Interrupt;}mod iommu{pub struct Domain;}
mod memory{
 use alloc::{sync::Arc,vec::Vec};use dross_abi::Error;
 pub struct Memory{data:spin::Mutex<Vec<u8>>,input:bool,writable_alias:bool,protected:bool}
 impl Memory{
 pub fn fixture()->Self{let mut b=std::fs::read(std::env::var("ADSP_PREPARE_MDT").unwrap()).unwrap();assert_eq!(b.len(),7452);b.resize(8192,0);Self{data:spin::Mutex::new(b),input:true,writable_alias:false,protected:false}}
 pub fn other_firmware(path:&str)->Self{let mut m=Self::fixture();let b=std::fs::read(path).unwrap();assert_eq!(b.len(),7452);m.data.get_mut()[..7452].copy_from_slice(&b);m}
 pub fn invalid(mode:&str)->Self{let mut v=Self::fixture();match mode{"writable-alias"=>v.writable_alias=true,"not-immutable"=>v.input=false,"length"=>v.data.get_mut().truncate(4096),"padding"=>v.data.get_mut()[8191]=1,"hash"=>v.data.get_mut()[0]^=1,"protected"=>v.protected=true,_=>panic!()}v}
 pub fn is_normal_noncached(&self)->bool{!self.input} pub fn writable(&self)->bool{!self.input||self.writable_alias} pub fn is_immutable(&self)->bool{self.input}
 pub fn size(&self)->u64{self.data.lock().len() as u64}pub fn page_phys(&self,i:usize)->u64{(if self.protected{0x8c500000}else{0xa1000000})+i as u64*4096}
 pub fn read(&self,o:u64,b:&mut[u8])->Result<(),Error>{let d=self.data.lock();b.copy_from_slice(d.get(o as usize..o as usize+b.len()).ok_or(Error::OutOfRange)?);Ok(())}
 pub fn write(&self,o:u64,b:&[u8])->Result<(),Error>{if self.input{return Err(Error::AccessDenied)}self.data.lock().get_mut(o as usize..o as usize+b.len()).ok_or(Error::OutOfRange)?.copy_from_slice(b);Ok(())}
 pub fn dma_noncached_in(n:u64,_:Arc<crate::account::Account>)->Result<Self,Error>{if n!=8192{return Err(Error::InvalidArgs)}Ok(Self{data:spin::Mutex::new(alloc::vec![0;n as usize]),input:false,writable_alias:false,protected:false})}
 pub fn dma_noncached_physical(&self)->Option<u64>{if self.input{None}else{Some(0xa0000000)}}
 }}
mod process{pub struct Process{pub account:alloc::sync::Arc<crate::account::Account>,pub handles:spin::Mutex<crate::object::HandleTable>}impl Process{pub fn fixture()->alloc::sync::Arc<Self>{let account=crate::account::Account::new(64<<20);alloc::sync::Arc::new(Self{account:account.clone(),handles:spin::Mutex::new(crate::object::HandleTable::new(account))})}}}
mod board{
 pub mod qcom_adsp_start{pub struct RunningSession;}
 pub mod qcom_secure_firmware{pub struct Session;}
 pub mod qcom_wlfw{pub struct Session;}pub mod qcom_rmtfs{pub struct Issuer;pub struct Backing;}
 pub mod qcom_power{
  use alloc::sync::Arc;use core::sync::atomic::{AtomicBool,Ordering};use crate::process::Process;use dross_abi::Error;
  pub struct Lease{owner:Arc<Process>,pub live:AtomicBool}pub type LeaseArc=Arc<Lease>;
  pub struct LeaseHandle(LeaseArc);
  impl LeaseHandle { pub fn present(&self,p:&Arc<Process>)->Result<LeaseArc,Error>{
    self.0.verify_adsp_owner(p)?;Ok(self.0.clone())
  } }
  impl Lease{pub fn handle(self:&Arc<Self>)->Arc<LeaseHandle>{Arc::new(LeaseHandle(self.clone()))}
   pub fn fixture(owner:&Arc<Process>)->LeaseArc{Arc::new(Self{owner:owner.clone(),live:AtomicBool::new(true)})}
   pub fn verify_adsp_owner(&self,p:&Arc<Process>)->Result<(),Error>{if !Arc::ptr_eq(p,&self.owner){return Err(Error::AccessDenied)}if !self.live.load(Ordering::Acquire){return Err(Error::Busy)}Ok(())}}
 }
 pub mod qcom_watchdog_runtime{
  use crate::fixture::*;use core::sync::atomic::Ordering;use dross_abi::Error;
  pub struct FiniteGuard{deadline:u64}
  impl FiniteGuard{pub fn deadline(&self)->u64{self.deadline}pub fn verify_deadline(&self,now:u64,deadline:u64)->Result<(),Error>{if !GUARD_HEALTHY.load(Ordering::Acquire){return Err(Error::AccessDenied)}if deadline>self.deadline{return Err(Error::AccessDenied)}if now>=deadline{return Err(Error::TimedOut)}Ok(())}}
  impl Drop for FiniteGuard{fn drop(&mut self){GUARD_DROPS.fetch_add(1,Ordering::AcqRel);}}
  pub fn borrow_adsp_lifecycle()->Result<FiniteGuard,Error>{if !GUARD_AVAILABLE.load(Ordering::Acquire){return Err(Error::NotSupported)}BORROWS.fetch_add(1,Ordering::AcqRel);Ok(FiniteGuard{deadline:12_000_000_000})}
 }
'''
source+=f'#[path={json.dumps(str(k/"qcom_speaker_topology.rs"))}] pub mod qcom_speaker_topology;\n'
source+=f'#[path={json.dumps(str(k/"qcom_scm_lock.rs"))}] pub mod qcom_scm;\n'
source+=f'#[path={json.dumps(str(k/"qcom_adsp_prepare.rs"))}] pub mod qcom_adsp_prepare;\n}}\n'
source+=f'#[path={json.dumps(str(root/"driver/qcom-audio/src/pas_prepare.rs"))}] pub mod pas_prepare;\n'
source+=f'pub use audio_driver::{{speaker_bus,tfa9894}};\n#[path={json.dumps(str(root/"driver/qcom-audio/src/adsp.rs"))}] pub mod adsp;\n'
# Execute the real fixed128 branch and guarded output publication. Unrelated
# object implementations are opaque stubs; no competing RMTFS positive owner.
objects=(root/'dross/kernel/src/object.rs').read_text()
objects=re.sub(r'\s*#\[cfg\(target_arch\s*=\s*"aarch64"\)\]', '',objects)
(out/'object.rs').write_text(objects)
for name,path in [('account',root/'dross/kernel/src/account.rs'),('resource',root/'dross/kernel/src/resource.rs'),('object',out/'object.rs')]:
    source+=f'#[path={json.dumps(str(path))}]mod {name};\n'
syscall=(root/'dross/kernel/src/syscall.rs').read_text()
incoming=syscall[syscall.index('struct IncomingHandles {'):syscall.index('fn insert(incoming:')]
start=syscall.index('sys::ADSP_PREPARE=>{')+len('sys::ADSP_PREPARE=>')
end=start+1;depth=1
while depth:
    depth+=(syscall[end]=='{')-(syscall[end]=='}');end+=1
body=syscall[start:end]
body=re.sub(r'#\[cfg\(target_arch\s*=\s*"aarch64"\)\]', '',body)
body=re.sub(r'#\[cfg\(not\(target_arch\s*=\s*"aarch64"\)\)\]\s*\{Err\(Error::NotSupported\)\}', '',body)
source+='''mod syscall{use alloc::sync::Arc;use dross_abi::{Error,rights};use crate::{object::{Entry,Object,get_obj},resource::Kind,process::Process,memory::Memory};type R=Result<u64,Error>;const MSG_HANDLES:usize=dross_abi::MSG_HANDLES;
mod rmtfs{pub struct ReservedInputs;impl ReservedInputs{pub fn belongs(&self,_:&alloc::sync::Arc<crate::process::Process>)->bool{false}pub fn valid(&self,_:&crate::object::HandleTable)->bool{false}pub fn consume_locked(&self,_:&mut crate::object::HandleTable){panic!("unrelated RMTFS path")}pub fn restore_consumed_locked(&mut self,_:&mut crate::object::HandleTable){panic!("unrelated RMTFS path")}pub fn consumed(&mut self){panic!("unrelated RMTFS path")}}}
'''+incoming+'\npub(crate) fn dispatch(p:&Arc<Process>,a:[u64;6])->R{let mut incoming=IncomingHandles::new(p.clone(),1)?;'+body+'}\n'
source+=r'''pub(crate) fn fixture_publication(p:&Arc<Process>,entry:Entry,complete:impl FnOnce()->Result<(),Error>,mode:&str)->(R,bool){
 let mut incoming=IncomingHandles::new(p.clone(),1).unwrap();let id=incoming.ids[0];
 if mode=="publication-cancel"{drop(p.handles.lock().clear());return(incoming.one_guarded(entry,complete),false)}
 use core::sync::atomic::{AtomicBool,Ordering::*};let start=Arc::new(AtomicBool::new(false));let observed=Arc::new(AtomicBool::new(false));
 let observer={let p=p.clone();let start=start.clone();let observed=observed.clone();std::thread::spawn(move||{while !start.load(Acquire){std::thread::yield_now();}let t=p.handles.lock();let exists=t.get(id).is_ok();observed.store(true,Release);exists})};
 let result=incoming.one_guarded(entry,||{start.store(true,Release);std::thread::sleep(std::time::Duration::from_millis(30));assert!(!observed.load(Acquire));if mode=="observer-failure"{crate::fixture::set_now(12_000_000_000);}complete()});
 (result,observer.join().unwrap())
}
}
'''
(out/'src/lib.rs').write_text(source)
(out/'Cargo.toml').write_text('[package]\nname="adsp-prepare-native-source-model"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\nspin="0.10"\nsha2={version="0.10",default-features=false}\nfdt="0.1.5"\naudio_driver={package="qcom-audio",path='+json.dumps(str(root/'driver/qcom-audio'))+'}\nqcom-mdt={path='+json.dumps(str(root/'driver/qcom-mdt'))+'}\ndross-abi={path='+json.dumps(str(root/'dross/abi'))+'}\n')
command=['cargo','test','--manifest-path',str(out/'Cargo.toml'),'--target-dir',str(out/'cargo'),'--','--test-threads=1','--nocapture']
cases=['start-auth','start-refused','start-unknown','start-expired','start-drop','start-lane-busy','healthy','lane-busy','no-guard','guard-before','guard-after','probe-unavailable','secure-error','transport-error','unknown-positive','interrupted-deadline','busy-exhausted','continuation','publication-drop','publication-deadline','syscall','observer','observer-failure','publication-cancel','preempted-observer','preempted-quarantine','init-secure-error']
for case in cases:
    print('CPU scenario:',case,flush=True)
    result=subprocess.run(command,env=dict(os.environ,ADSP_STOP_FIXTURES=str(out),ADSP_STOP_CASE=case,ADSP_PREPARE_MDT=str(a.metadata.resolve()),ADSP_OTHER_MDT=str(a.other_metadata.resolve()) if a.other_metadata else ""),timeout=120,capture_output=True,text=True)
    print(result.stdout,flush=True)
    if result.returncode:
        print(result.stderr,flush=True)
        result.check_returncode()
    for request in ['Probe64','InitImage','MemSetup']:
        issue=re.findall(r'qcom-adsp-prepare: issue '+request+r'(?: \{[^}]*\})? ordinal=(\d+)',result.stdout)
        returned=re.findall(r'qcom-adsp-prepare: return '+request+r'(?: \{[^}]*\})? ordinal=(\d+)',result.stdout)
        assert issue==returned and len(issue)<=4 and all(1<=int(n)<=4 for n in issue),(case,request,issue,returned)
    if case=='healthy':
        for label in ['session pinned','phase=Prepared checking','phase=Prepared held','issue Probe64 ordinal=1','return Probe64 ordinal=1','phase=ProbeAccepted checking','phase=ProbeAccepted held','issue InitImage','return InitImage','phase=InitAccepted checking','issue MemSetup ordinal=1','return MemSetup ordinal=1','actual PAS1 InitImage and MemSetup issued']:
            assert label in result.stdout,label
# Compile the actual non-test A64 instruction boundary with refusal-only native
# owner/guard/account seams. This is an rlib, never a bootable positive provider.
native=out/'native';(native/'src').mkdir(parents=True,exist_ok=True)
native_source=r'''#![no_std]
#![allow(dead_code)]
extern crate alloc;extern crate self as qcom_audio;
#[macro_export]macro_rules! println{($($a:tt)*)=>{{let _=core::format_args!($($a)*);}};}
mod time{pub fn now_ns()->u64{0}}mod sched{pub fn preemption_window(){core::hint::spin_loop();}}
mod account{pub struct Charge;pub struct Account;impl Account{pub fn reserve(&self,_:u64)->Result<Charge,dross_abi::Error>{Err(dross_abi::Error::NotSupported)}}}
mod process{pub struct Process{pub account:alloc::sync::Arc<crate::account::Account>}}
mod memory{use dross_abi::Error;pub struct Memory;impl Memory{pub fn is_immutable(&self)->bool{false}pub fn writable(&self)->bool{false}pub fn size(&self)->u64{0}pub fn page_phys(&self,_:usize)->u64{0}pub fn read(&self,_:u64,_:&mut[u8])->Result<(),Error>{Err(Error::NotSupported)}pub fn write(&self,_:u64,_:&[u8])->Result<(),Error>{Err(Error::NotSupported)}pub fn dma_noncached_in(_:u64,_:alloc::sync::Arc<crate::account::Account>)->Result<Self,Error>{Err(Error::NotSupported)}pub fn dma_noncached_physical(&self)->Option<u64>{None}}}
mod resource{#[derive(PartialEq)]pub enum Kind{AdspPrepare,Other}pub struct Resource{pub kind:Kind,pub base:u64,pub size:u64}}
mod board{
 pub mod qcom_power{pub struct Lease;pub type LeaseArc=alloc::sync::Arc<Lease>;pub struct LeaseHandle(LeaseArc);impl Lease{pub fn verify_adsp_owner(&self,_:&alloc::sync::Arc<crate::process::Process>)->Result<(),dross_abi::Error>{Err(dross_abi::Error::NotSupported)}pub fn handle(self:&alloc::sync::Arc<Self>)->alloc::sync::Arc<LeaseHandle>{alloc::sync::Arc::new(LeaseHandle(self.clone()))}}impl LeaseHandle{pub fn present(&self,_:&alloc::sync::Arc<crate::process::Process>)->Result<LeaseArc,dross_abi::Error>{Ok(self.0.clone())}}}
 pub mod qcom_watchdog_runtime{pub struct FiniteGuard;impl FiniteGuard{pub fn deadline(&self)->u64{0}pub fn verify_deadline(&self,_:u64,_:u64)->Result<(),dross_abi::Error>{Err(dross_abi::Error::NotSupported)}}pub fn borrow_adsp_lifecycle()->Result<FiniteGuard,dross_abi::Error>{Err(dross_abi::Error::NotSupported)}}
'''
native_source+=f'#[path={json.dumps(str(k/"qcom_speaker_topology.rs"))}] pub mod qcom_speaker_topology;\n'
native_source+=f'#[path={json.dumps(str(k/"qcom_scm_lock.rs"))}] pub mod qcom_scm;\n'
native_source+=f'#[path={json.dumps(str(k/"qcom_adsp_prepare.rs"))}] pub mod qcom_adsp_prepare;\n}}\n'
native_source+=f'#[path={json.dumps(str(root/"driver/qcom-audio/src/pas_prepare.rs"))}] pub mod pas_prepare;\n'
native_source+=f'pub use audio_driver::{{speaker_bus,tfa9894}};\n#[path={json.dumps(str(root/"driver/qcom-audio/src/adsp.rs"))}] pub mod adsp;\n'
source+=f'pub use audio_driver::{{speaker_bus,tfa9894}};\n#[path={json.dumps(str(root/"driver/qcom-audio/src/adsp.rs"))}] pub mod adsp;\n'
(native/'src/lib.rs').write_text(native_source)
(native/'Cargo.toml').write_text((out/'Cargo.toml').read_text().replace('adsp-prepare-native-source-model','adsp-prepare-refusal-only-native-build'))
subprocess.run(['cargo','build','--manifest-path',str(native/'Cargo.toml'),'--target','aarch64-unknown-none-softfloat','--target-dir',str(native/'cargo')],check=True,timeout=120)
subprocess.run(['python3',str(root/'driver/qcom-audio/tools/audit-adsp-start.py'),'--reference',str(a.reference.resolve()),'--out',str(out/'original-c')],check=True,timeout=120)
original=json.loads((out/'original-c/audit.json').read_text())
binary=out/'src/bin';binary.mkdir(exist_ok=True)
(binary/'frames.rs').write_text(f'#[allow(dead_code)]\n#[path={json.dumps(str(root/"driver/qcom-audio/src/pas_prepare.rs"))}]mod fixed;\nfn main(){{assert_eq!(fixed::Request::Probe64.registers().unwrap(),qcom_mdt::scm::Request::Probe64.registers().unwrap());println!("[{{:?}},{{:?}}]",fixed::Request::InitImage{{metadata_address:0x90000000}}.registers().unwrap(),fixed::Request::MemSetup.registers().unwrap());}}\n')
actual=json.loads(subprocess.check_output(['cargo','run','--quiet','--manifest-path',str(out/'Cargo.toml'),'--target-dir',str(out/'cargo'),'--bin','frames'],text=True))
assert actual==original['fixed_frames'][:2]

assert original['fixed_frames'][:2]==[[0x42000201,0x82,1,0x90000000,0,0,0,0],[0x42000202,3,1,0x8c500000,0x1a00000,0,0,0]]
files=[k/n for n in ['qcom_speaker_topology.rs','qcom_adsp_prepare.rs','qcom_adsp_prepare_backend.rs','qcom_adsp_prepare_tests.rs','qcom_scm_lock.rs']]+[root/'dross/kernel/src'/n for n in ['account.rs','object.rs','resource.rs','syscall.rs']]+[root/'driver/qcom-audio/src/pas_prepare.rs',root/'driver/qcom-audio/src/adsp.rs',root/'driver/qcom-audio/Cargo.toml',Path(__file__).resolve(),a.dtb.resolve()]
record={'pass':True,'scope':__doc__,'cases':cases,'original_C_comparison':'Actual Rust fixed PAS1 frame matches original R11 InitImage/MemSetup oracle fixed frames; Probe64 matches accepted unchanged MDT convention request','native_compile':'Actual cfg(not(test)) A64 SMC boundary compiled as rlib; process/account/power/guard stubs always refuse, no native authority is installed','source_sha256':{os.path.relpath(f,root):hashlib.sha256(f.read_bytes()).hexdigest()for f in files},'runtime_board_fixture':('Fajita 10.3.12 stock v2.1 + entry 21, four-cell ABL identity' if a.fajita_q_overlay else 'Legacy MTP board 8/0'), 'other_firmware_checked':bool(a.other_metadata),'hardware_operations':0,'native_providers_installed':0}
(out/'validation.json').write_text(json.dumps(record,indent=2)+'\n');print(json.dumps(record,indent=2))
