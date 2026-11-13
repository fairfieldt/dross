#!/usr/bin/env python3
"""Compile/test actual kernel lease/power source with instrumented MMIO only.

The finite recovery provider and process/memory objects are model boundaries;
actual qcom_power, qcom_mss_power, qcom_adsp_power, qcom_usb_power, qcom_aop,
qcom_mss_io, RSC, ledger and QMP state execute. The native AOP mapping boundary is
redirected to this instrumented address map; no host physical mapping exists.
No hardware power authority is published and no physical operation occurs.
"""
import argparse,pathlib,json,re,subprocess
p=argparse.ArgumentParser();p.add_argument('--out',type=pathlib.Path,required=True);p.add_argument('--power-source',type=pathlib.Path,required=True);p.add_argument('--dtb',type=pathlib.Path,required=True)
p.add_argument('--overlay-dtb',type=pathlib.Path,help='the same tree with the OnePlus DTBO entry applied, for the usb-overlay scenario')
p.add_argument('--fajita-overlay-dtb',type=pathlib.Path,help='the fajita board tree with a OnePlus 6T DTBO entry applied, for the usb-fajita scenario');a=p.parse_args()
root=pathlib.Path(__file__).resolve().parents[4];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True);platform=root/'dross/kernel/src/platform/aarch64'
shim=out.parent/(out.name+'-platform');(shim/'src').mkdir(parents=True,exist_ok=True)
(shim/'Cargo.toml').write_text('[package]\nname="power-platform-shim"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\nreal-platform={package="qcom-platform",path='+json.dumps(str(root/'dross/user/qcom-platform'))+'}\n')
(shim/'src/lib.rs').write_text('#![no_std]\npub use real_platform::*;\n#[path='+json.dumps(str(root/'dross/user/qcom-platform/src/mss.rs'))+'] pub mod mss;\n')
(out/'Cargo.toml').write_text('[package]\nname="kernel-power-check"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\nspin="0.10"\nfdt="=0.1.5"\nreal-abi={package="dross-abi",path='+json.dumps(str(root/'dross/abi'))+'}\nqcom-mss={path='+json.dumps(str(root/'driver/qcom-mss'))+'}\nqcom-audio={path='+json.dumps(str(root/'driver/qcom-audio'))+'}\nqcom-platform={package="power-platform-shim",path='+json.dumps(str(shim))+'}\n[lib]\npath="lib.rs"\n')
for name in ['qcom_power','qcom_mss_power','qcom_mss_io','qcom_aop','qcom_adsp_power','qcom_usb_power']:
 path=a.power_source if name=='qcom_power' else platform/(name+'.rs')
 s=path.read_text()
 if name=='qcom_aop':
  # Use the actual native address adapter against modeled map_mmio/io, not
  # the broker's separate cfg(test) adapter fixture and test-only singleton.
  s=s.split('#[cfg(test)]\ntype OwnerIo',1)[0].replace('#[cfg(not(test))]\n','')
 if name in ['qcom_mss_io','qcom_aop']:s=re.sub(r'unsafe\s*\{\s*core::arch::asm!\("dsb sy",\s*options\(nostack,\s*preserves_flags\)\)\s*\}',r'#[cfg(target_arch="aarch64")]\g<0>',s)
 (out/(name+'.rs')).write_text(s)
(out/'current.dtb').write_bytes(a.dtb.read_bytes())
source=r'''#![allow(dead_code)]
extern crate alloc;
extern crate self as dross_abi;
pub use real_abi::{Error,touch};
use std::{collections::BTreeMap,sync::{Mutex,OnceLock}};
#[macro_export]macro_rules! println{($($a:tt)*)=>{std::println!($($a)*)}}
pub mod memory{use super::*;pub struct Memory(pub Vec<u8>);impl Memory{pub fn size(&self)->u64{self.0.len()as u64}pub fn read(&self,o:u64,b:&mut[u8])->Result<(),Error>{b.copy_from_slice(&self.0[o as usize..o as usize+b.len()]);Ok(())}}}
pub mod process{pub struct Process;}
pub mod resource{#[derive(PartialEq)]pub enum Kind{PlatformPower,Other}pub struct Resource{pub kind:Kind,pub base:u64,pub size:u64}}
pub mod time{pub fn now_ns()->u64{crate::model().lock().unwrap().time+=1000;crate::model().lock().unwrap().time}pub fn delay_us(us:u64){crate::model().lock().unwrap().time+=us*1000;}}
pub mod mem{pub fn map_mmio(base:u64,_:u64)->u64{base}}
#[derive(Default)]struct Model{words:BTreeMap<u64,u32>,writes:Vec<(u64,u32)>,time:u64,fail_arc:bool}
static MODEL:OnceLock<Mutex<Model>>=OnceLock::new();fn model()->&'static Mutex<Model>{MODEL.get_or_init(||Mutex::new(Model::default()))}
pub mod io{
 pub fn read32(a:u64)->u32{let m=crate::model().lock().unwrap();*m.words.get(&a).unwrap_or(&0)}
 pub fn write32(a:u64,v:u32){let mut m=crate::model().lock().unwrap();m.writes.push((a,v));m.words.insert(a,v);
  if a==0x179e0d08{m.words.insert(0x179e0d04,0);}
  if a==0x179e0d14&&v&(1<<24)!=0&&!m.fail_arc{m.words.insert(0x179e0d04,1);for i in 0..16{m.words.insert(0x179e0d3c+i*20,(1<<8)|(1<<16));}}
  // USB GCC: the power domain reports up, an RCG update takes.
  if a==0x10f004&&v&1==0{m.words.insert(0x10f008,1<<16);}
  if a==0x10f018||a==0x10f030{m.words.insert(a,v&!1);}
  if a==0x17d038&&v&1==0{m.words.insert(a,v|1<<31);}
  if a==0x1799000c{m.words.insert(0xc300028,0xffff);m.words.insert(0xc300014,0xffff);if m.words.get(&0xc30002c)==Some(&0xffff){m.words.insert(0xc300030,0xffff);}if m.words.get(&0xc300100)==Some(&96){m.words.insert(0xc300100,0);}}
 }
}
pub mod platform{
 // Explicit refusal-only unrelated Touch boundaries. Positive cold sequencing
 // is covered by the separate actual-source cold/IRQ harnesses, never here.
 pub mod qcom_geni_power{
  use crate::Error;use qcom_platform::{Registers,rpmh::Rsc,cmd_db::Database};
  pub struct ControllerHeld;
  pub fn acquire<R:Registers>(_:&mut R,_:&mut Rsc,_:&Database)->Result<ControllerHeld,Error>{Err(Error::NotSupported)}
  pub fn register(_: &fdt::Fdt<'_>)->Result<(),Error>{Err(Error::NotSupported)}
  pub fn cold_admitted()->bool{false}
  pub fn report_command_db(_: &Database<'_>){}
  pub fn kernel_mmio_owned(_:u64,_:u64)->bool{false}
  impl ControllerHeld{pub fn verify_held(&self)->Result<(),Error>{Err(Error::NotSupported)}}
 }
 pub mod qcom_touch{
  use crate::Error;use qcom_platform::{Registers,rpmh::Rsc,cmd_db::Database};
  pub struct SensorHeld;
  pub fn acquire<R:Registers>(_:&mut R,_:&mut Rsc,_:&Database,_:&dyn super::qcom_power::OperationGuard)->Result<SensorHeld,Error>{Err(Error::NotSupported)}
  impl SensorHeld{
   pub fn verify_held(&self)->Result<(),Error>{Err(Error::NotSupported)}
   pub fn discover(&self,_:&dyn super::qcom_power::OperationGuard)->Result<(),Error>{Err(Error::NotSupported)}
   pub fn preflight_operation(&self,_:u64)->Result<(),Error>{Err(Error::NotSupported)}
   pub fn report(&self,_:u64,_:&dyn super::qcom_power::OperationGuard)->Result<(),Error>{Err(Error::NotSupported)}
   pub fn poison(&self){panic!("unrelated Touch must never acquire in MSS model")}
  }
  pub fn encode_discovery(_: &(),_:u64)->[u8;4096]{panic!("unrelated Touch snapshot cannot be positive")}
  pub fn encode_report(_: &(),_:u64,_:u64,_:u64)->[u8;4096]{panic!("unrelated Touch report cannot be positive")}
 }
 pub mod qcom_watchdog_runtime{
  use crate::Error;pub struct Guard;
  unsafe impl super::qcom_power::OperationGuard for Guard{
   fn deadline(&self)->u64{0}
   fn verify_deadline(&self,_:u64,_:u64)->Result<(),Error>{Err(Error::NotSupported)}
   fn complete_after_healthy_publication(&mut self)->Result<(),Error>{Err(Error::NotSupported)}
  }
  impl Guard{pub fn complete_after_healthy_operation(&mut self)->Result<(),Error>{Err(Error::NotSupported)}
   pub fn complete_without_progress(&mut self)->Result<(),Error>{Err(Error::NotSupported)}}
  pub fn borrow_usb_session()->Result<Guard,Error>{Err(Error::NotSupported)}
  pub fn allow_usb_session(_:u64)->Result<(),Error>{Err(Error::NotSupported)}
  pub fn borrow_touch_discover()->Result<Guard,Error>{Err(Error::NotSupported)}
  pub fn borrow_touch_session(_:u64)->Result<Guard,Error>{Err(Error::NotSupported)}
 }
 pub mod qcom_wlfw{pub fn kernel_mmio_owned(_:u64,_:u64)->bool{false}}
 pub mod qcom_speaker_amp{pub fn kernel_mmio_owned(_:u64,_:u64)->bool{false}}
 pub mod qcom_gpu_power{
  use crate::Error;use qcom_platform::{Registers,rpmh::Rsc,cmd_db::Database};
  pub struct GpuHeld;pub fn acquire<R:Registers>(_:&mut R,_:&mut Rsc,_:&Database)->Result<GpuHeld,Error>{Err(Error::NotSupported)}
  impl GpuHeld{pub fn verify_held(&self)->Result<(),Error>{Err(Error::NotSupported)}pub fn ensure_gx_retention(&self)->Result<(),Error>{Err(Error::NotSupported)}}
 }
'''
proof=(root/'dross/kernel/src/arch/aarch64/paging_mss.rs').read_text().split('/// # Safety',1)[0]
proof='use crate::Error;\n'+proof[proof.index('#[derive'):]
(out/'reservations.rs').write_text(proof)
source=source.replace('pub mod platform{','pub mod paging{pub mod mss{include!("reservations.rs");}}\npub mod platform{')
for n in ['qcom_power','qcom_mss_io','qcom_aop','qcom_adsp_power','qcom_mss_power','qcom_usb_power']:source+='#[path='+json.dumps(str(out/(n+'.rs')))+'] pub mod '+n+';\n'
source+=r'''
#[cfg(test)]mod tests{
 use crate::*;use alloc::sync::Arc;use super::qcom_power as p;use resource::{Kind,Resource};
 fn database(mss:bool)->Vec<u8>{
  let names=if mss{vec!["mx.lvl","cx.lvl","xo.lvl","mss.lvl"]}else{vec!["mx.lvl","cx.lvl","xo.lvl"]};
  let aux=144+names.len()*24;let mut b=vec![0;aux+names.len()*8];b[..4].copy_from_slice(&1u32.to_le_bytes());b[4..8].copy_from_slice(&[0xdb,0x30,3,12]);b[8..10].copy_from_slice(&3u16.to_le_bytes());b[12..14].copy_from_slice(&((aux-144)as u16).to_le_bytes());b[14..16].copy_from_slice(&(names.len()as u16).to_le_bytes());
  for(i,name)in names.iter().enumerate(){let at=144+i*24;b[at..at+name.len()].copy_from_slice(name.as_bytes());b[at+16..at+20].copy_from_slice(&(0x30010+i as u32*16).to_le_bytes());b[at+20..at+22].copy_from_slice(&8u16.to_le_bytes());b[at+22..at+24].copy_from_slice(&(i as u16*8).to_le_bytes());b[aux+i*8..aux+i*8+8].copy_from_slice(&[0,0,48,0,128,0,0,1]);}b
 }
 fn hardware(){let mut m=model().lock().unwrap();m.words.extend([(0x179e0000,0x10100),(0x179e000c,0x80008104),(0x179e0d18,1),(0x179e0d18+672,1)]);let up=0xffff;for(o,v)in[(0,0x4d41494c),(4,1),(8,0),(12,up),(16,0xffff0000),(20,0xffff0000),(24,0xffff0000),(28,128),(32,0x200),(36,0xffff0000),(40,0xffff0000),(44,0xffff0000),(48,0xffff0000),(52,128),(56,0x100)]{m.words.insert(0xc300000+o,v);}}
 static DROPS:core::sync::atomic::AtomicU64=core::sync::atomic::AtomicU64::new(0);
 struct Guard{deadline:u64}impl Drop for Guard{fn drop(&mut self){DROPS.fetch_add(1,core::sync::atomic::Ordering::AcqRel);}}
 unsafe impl p::OperationGuard for Guard{
  fn deadline(&self)->u64{self.deadline}
  fn verify_deadline(&self,now:u64,deadline:u64)->Result<(),Error>{let actual=crate::time::now_ns();if now>actual||deadline>self.deadline{return Err(Error::InvalidArgs)}if actual>=self.deadline{return Err(Error::TimedOut)}Ok(())}
  fn complete_after_healthy_publication(&mut self)->Result<(),Error>{self.verify_deadline(crate::time::now_ns(),self.deadline)?;if std::env::var("MSS_CASE").as_deref()==Ok("guard-fail")||std::env::var("MSS_CASE").unwrap_or_default().ends_with("guard-fail"){Err(Error::TimedOut)}else{Ok(())}}
 }
 fn provider(profile:u64)->Result<Box<dyn p::OperationGuard>,Error>{if profile!=p::MSS&&profile!=p::ADSP&&profile!=p::USB{return Err(Error::NotSupported)}let deadline=crate::time::now_ns().checked_add(5_000_000_000).ok_or(Error::OutOfRange)?;Ok(Box::new(Guard{deadline}))}
fn adsp_database()->Vec<u8> {
    let cx:&[u8]=&[0,0,16,0,48,0,64,0,128,0,192,0,0,1,128,1,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0];
    let xo:&[u8]=&[0,0,32,0,80,0,128,0];
    let groups:[(u16,&[(&str,&[u8])]);2]=[
        (3,&[("cx.lvl",cx),("xo.lvl",xo),("mx.lvl",cx),("mss.lvl",cx)]),
        (5,&[("CE0",&[0x92,0x10,0,0,8,0,6,0]),("SN11",&[0xc0,0x27,9,0,16,0,3,0]),
            ("SN0",&[1,0,0,0,16,0,3,0]),("SH0",&[1,0,0,0,64,0,1,0]),
            ("MC0",&[1,0,0,0,16,0,0,0]),("ACV",&[0x40,0x42,0x0f,0,0,0,11,0])])];
    let mut bytes=vec![0;1024];bytes[..4].copy_from_slice(&1u32.to_le_bytes());bytes[4..8].copy_from_slice(&[0xdb,0x30,3,12]);let mut at=144;
    for (group,(kind,entries)) in groups.into_iter().enumerate() {
        let h=8+group*16;let auxiliary=at+entries.len()*24;
        bytes[h..h+2].copy_from_slice(&kind.to_le_bytes());bytes[h+2..h+4].copy_from_slice(&((at-144)as u16).to_le_bytes());
        bytes[h+4..h+6].copy_from_slice(&((auxiliary-144)as u16).to_le_bytes());bytes[h+6..h+8].copy_from_slice(&(entries.len()as u16).to_le_bytes());let mut next=auxiliary;
        for (i,(name,data)) in entries.iter().enumerate() {
            let p=at+i*24;bytes[p..p+name.len()].copy_from_slice(name.as_bytes());
            let address=(u32::from(kind)<<16)+(i as u32+1)*16;bytes[p+16..p+20].copy_from_slice(&address.to_le_bytes());
            bytes[p+20..p+22].copy_from_slice(&(data.len()as u16).to_le_bytes());bytes[p+22..p+24].copy_from_slice(&((next-auxiliary)as u16).to_le_bytes());
            bytes[next..next+data.len()].copy_from_slice(data);next+=data.len();
        }at=next;
    }bytes
}
 fn adsp_case(){
  let process=Arc::new(process::Process);let other=Arc::new(process::Process);
  let authority=Resource{kind:Kind::PlatformPower,base:p::ADSP,size:1};
  assert!(matches!(p::acquire(&process,&authority),Err(Error::NotSupported)));assert!(model().lock().unwrap().writes.is_empty());
  let bytes=adsp_database();p::register(Arc::new(memory::Memory(bytes.clone())),bytes.len()as u64,false,false).unwrap();
  let tree=fdt::Fdt::new(include_bytes!("current.dtb")).unwrap();p::register_optional_mss(&tree).unwrap();p::register_optional_adsp(&tree).unwrap();
  assert!(model().lock().unwrap().writes.is_empty());hardware();unsafe{p::install_operation_guard_provider(provider)}.unwrap();
  let case=std::env::var("MSS_CASE").unwrap();
  let modem=if case.contains("coexist") {let pending=p::acquire(&process,&Resource{kind:Kind::PlatformPower,base:p::MSS,size:1}).unwrap();let lease=pending.lease();pending.complete_after_install().unwrap();lease.verify_mss_owner(&process).unwrap();Some(lease)} else {None};
  if case=="adsp-partial-power" {model().lock().unwrap().fail_arc=true;assert!(p::acquire(&process,&authority).is_err());let writes=model().lock().unwrap().writes.len();assert!(p::acquire(&process,&authority).is_err());assert_eq!(model().lock().unwrap().writes.len(),writes);assert_eq!(DROPS.load(core::sync::atomic::Ordering::Acquire),0);return;}
  let pending=p::acquire(&process,&authority).unwrap();let lease=pending.lease();
  assert!(lease.verify_mss_owner(&process).is_err());assert_eq!(lease.verify_adsp_owner(&process),Err(Error::Busy));assert_eq!(lease.verify_adsp_owner(&other),Err(Error::AccessDenied));
  if case=="adsp-abandon"{drop(pending);let writes=model().lock().unwrap().writes.len();assert!(p::acquire(&process,&authority).is_err());assert_eq!(model().lock().unwrap().writes.len(),writes);assert_eq!(DROPS.load(core::sync::atomic::Ordering::Acquire),0);return;}
  if case=="adsp-guard-fail"{assert!(pending.complete_after_install().is_err());assert_eq!(DROPS.load(core::sync::atomic::Ordering::Acquire),0);assert!(p::acquire(&process,&authority).is_err());return;}
  pending.complete_after_install().unwrap();lease.verify_adsp_owner(&process).unwrap();let writes=model().lock().unwrap().writes.len();
  let duplicate=p::acquire(&process,&authority).unwrap();duplicate.complete_after_install().unwrap();assert_eq!(model().lock().unwrap().writes.len(),writes);
  assert!(matches!(p::acquire(&other,&authority),Err(Error::Busy)));assert_eq!(model().lock().unwrap().writes.len(),writes);
  if let Some(modem)=modem {modem.verify_mss_owner(&process).unwrap();assert_eq!(modem.verify_adsp_owner(&process),Err(Error::WrongType));assert_eq!(DROPS.load(core::sync::atomic::Ordering::Acquire),2);
   if case=="adsp-coexist-link-fail"{model().lock().unwrap().words.insert(0xc300014,0xffff0000);assert!(p::acquire(&process,&authority).is_err());assert!(modem.verify_mss_owner(&process).is_err());assert_eq!(model().lock().unwrap().writes.len(),writes);}
  }
 }
 fn usb_database()->Vec<u8>{
  let groups:[(u16,&[(&str,&[u8])]);2]=[
   (4,&[("smpa7",&[]),("ldoa1",&[]),("ldoa12",&[]),("bobb1",&[]),("ldoa24",&[])]),
   (5,&[("SN11",&[0xc0,0x27,9,0,16,0,3,0])])];
  let mut bytes=vec![0;1024];bytes[..4].copy_from_slice(&1u32.to_le_bytes());bytes[4..8].copy_from_slice(&[0xdb,0x30,3,12]);let mut at=144;
  for (group,(kind,entries)) in groups.into_iter().enumerate() {
   let h=8+group*16;let auxiliary=at+entries.len()*24;
   bytes[h..h+2].copy_from_slice(&kind.to_le_bytes());bytes[h+2..h+4].copy_from_slice(&((at-144)as u16).to_le_bytes());
   bytes[h+4..h+6].copy_from_slice(&((auxiliary-144)as u16).to_le_bytes());bytes[h+6..h+8].copy_from_slice(&(entries.len()as u16).to_le_bytes());let mut next=auxiliary;
   for (i,(name,data)) in entries.iter().enumerate() {
    let p=at+i*24;bytes[p..p+name.len()].copy_from_slice(name.as_bytes());
    let address=(u32::from(kind)<<16)+(i as u32+1)*16;bytes[p+16..p+20].copy_from_slice(&address.to_le_bytes());
    bytes[p+20..p+22].copy_from_slice(&(data.len()as u16).to_le_bytes());bytes[p+22..p+24].copy_from_slice(&((next-auxiliary)as u16).to_le_bytes());
    bytes[next..next+data.len()].copy_from_slice(data);next+=data.len();
   }at=next;
  }bytes
 }
 // USB device mode: stock-node admission, the lease, the GCC sequence on modeled
 // registers, owner-only windows and SMMU admission. No controller register.
 fn usb_case(){
  let process=Arc::new(process::Process);let other=Arc::new(process::Process);
  let authority=Resource{kind:Kind::PlatformPower,base:p::USB,size:1};
  assert!(matches!(p::acquire(&process,&authority),Err(Error::NotSupported)));
  let bytes=usb_database();p::register(Arc::new(memory::Memory(bytes.clone())),bytes.len()as u64,false,false).unwrap();
  // Before USB admission the windows are plain physical memory.
  assert!(p::authorize_mmio(&other,0x0a600000,0x1000,false).is_ok());
  let tree=fdt::Fdt::new(include_bytes!("current.dtb")).unwrap();
  let tuning=p::register_optional_usb(&tree).unwrap();
  let case=std::env::var("MSS_CASE").unwrap();
  assert_eq!(format!("{tuning:?}"),match case.as_str(){"usb-overlay"=>"Overlay","usb-fajita"=>"FajitaOverlay",_=>"Base"});
  assert!(matches!(p::register_optional_usb(&tree),Err(Error::Busy)));
  for page in [0x105000,0x10f000,0x112000,0x16a000,0x17d000]{assert!(p::kernel_mmio_owned(page,4096),"{page:#x}");}
  assert!(model().lock().unwrap().writes.is_empty(),"admission wrote MMIO");
  // Mapping any window, even read-only, needs the lease.
  for (base,size) in [(0x0a600000,0x1000),(0x0a6f8000,0x1000),(0x088e2000,0x1000)] {assert!(p::authorize_mmio(&process,base,size,false).is_err());}
  assert!(p::require_usb_owner(&process).is_err());
  hardware();unsafe{p::install_operation_guard_provider(provider)}.unwrap();
  let pending=p::acquire(&process,&authority).unwrap();let lease=pending.lease();
  assert!(p::require_usb_owner(&process).is_err(),"not ready before publication");
  pending.complete_after_install().unwrap();
  p::require_usb_owner(&process).unwrap();assert!(p::require_usb_owner(&other).is_err());
  // A session step needs the lease before anything else; this model has no watchdog session to borrow.
  assert!(p::usb_session_step(&other).is_err());assert_eq!(p::usb_session_step(&process),Err(Error::NotSupported));
  assert!(p::authorize_mmio(&process,0x0a600000,0xd000,true).is_ok());assert!(p::authorize_mmio(&other,0x0a600000,0x1000,false).is_err());
  let writes=model().lock().unwrap().writes.clone();
  let gcc:Vec<(u64,u32)>=writes.iter().copied().filter(|(a,_)|(0x100000..0x200000).contains(a)).collect();
  let at=|w:(u64,u32)|gcc.iter().position(|x|*x==w).unwrap_or_else(||panic!("no write {w:x?}"));
  assert!(at((0x17d038,0))<at((0x10f000,1)),"the TBU vote before the controller");
  assert!(at((0x10f000,1))<at((0x10f000,0)),"controller reset pulse");
  assert!(at((0x10f000,0))<at((0x10f01c,0x105)),"reset before the master rate");
  assert!(at((0x10f00c,1))<at((0x112000,1)),"branches before the PHY reset");
  assert_eq!(gcc.last(),Some(&(0x112000,0)),"the PHY reset is released last");
  let count=writes.len();let again=p::acquire(&process,&authority).unwrap();again.complete_after_install().unwrap();
  assert_eq!(model().lock().unwrap().writes.len(),count,"a second acquire by the holder writes nothing");
  assert!(matches!(p::acquire(&other,&authority),Err(Error::Busy)));
  drop(lease);
 }
 #[test]fn actual_typed_mss_lease_owner_publication_and_stage_boundaries(){
  if std::env::var("MSS_CASE").unwrap_or_default().starts_with("usb"){usb_case();return;}
  if std::env::var("MSS_CASE").unwrap_or_default().starts_with("adsp"){adsp_case();return;}
  let process=Arc::new(process::Process);let other=Arc::new(process::Process);let authority=Resource{kind:Kind::PlatformPower,base:p::MSS,size:1};
  // Optional absence cannot consume the provider or mutate any MMIO.
  assert!(matches!(p::acquire(&process,&authority),Err(Error::NotSupported)));assert!(model().lock().unwrap().writes.is_empty());
  let missing=database(false);p::register(Arc::new(memory::Memory(missing.clone())),missing.len()as u64,false,false).unwrap();
  let tree=fdt::Fdt::new(include_bytes!("current.dtb")).unwrap();assert!(matches!(p::register_optional_mss(&tree),Err(Error::NotSupported)));assert!(matches!(p::register_optional_adsp(&tree),Err(Error::NotSupported)));assert!(model().lock().unwrap().writes.is_empty());
  // Continue with the actual complete immutable snapshot, before any owner exists.
  p::test_replace_registration(database(true));assert!(!p::kernel_mmio_owned(0xc300000,0x100000));p::register_optional_mss(&tree).unwrap();
  for(base,bytes)in[(0xc300000,0x100000),(0x1799000c,4),(0x4080000,0x1000),(0x86000000,0x200000),(0x96600000,0x200000)]{assert!(p::kernel_mmio_owned(base,bytes));}
  assert!(!p::kernel_mmio_owned(0x30000000,0x1000));assert!(model().lock().unwrap().writes.is_empty());hardware();unsafe{p::install_operation_guard_provider(provider)}.unwrap();
  let case=std::env::var("MSS_CASE").unwrap_or_default();
  if case=="partial-power" {
   model().lock().unwrap().fail_arc=true;assert!(p::acquire(&process,&authority).is_err());
   let writes=model().lock().unwrap().writes.len();assert!(p::acquire(&process,&authority).is_err());assert_eq!(model().lock().unwrap().writes.len(),writes);assert_eq!(DROPS.load(core::sync::atomic::Ordering::Acquire),0);return;
  }
  let acquire=p::acquire(&process,&authority).unwrap();let lease=acquire.lease();
  if case=="abandon" {drop(acquire);assert!(lease.verify_mss_owner(&process).is_err());let writes=model().lock().unwrap().writes.len();assert!(p::acquire(&process,&authority).is_err());assert_eq!(model().lock().unwrap().writes.len(),writes);assert_eq!(DROPS.load(core::sync::atomic::Ordering::Acquire),0);return;}
  if case=="guard-fail" {assert!(acquire.complete_after_install().is_err());assert!(lease.verify_mss_owner(&process).is_err());assert_eq!(DROPS.load(core::sync::atomic::Ordering::Acquire),0);return;}
  assert_eq!(lease.verify_mss_owner(&process),Err(Error::Busy));assert_eq!(lease.verify_mss_owner(&other),Err(Error::AccessDenied));
  acquire.complete_after_install().unwrap();lease.verify_mss_owner(&process).unwrap();assert_eq!(DROPS.load(core::sync::atomic::Ordering::Acquire),1);
  let writes=model().lock().unwrap().writes.len();let duplicate=p::acquire(&process,&authority).unwrap();duplicate.complete_after_install().unwrap();assert_eq!(model().lock().unwrap().writes.len(),writes);
  assert!(matches!(p::acquire(&other,&authority),Err(Error::Busy)));assert_eq!(model().lock().unwrap().writes.len(),writes);
  p::mss_resources(&process,&lease).unwrap();p::mss_proxy_clocks(&process,&lease).unwrap();p::mss_reset_clocks(&process,&lease).unwrap();
  unsafe{p::mss_reset_completed(&process,&lease)}.unwrap();p::mss_active_clocks(&process,&lease).unwrap();unsafe{p::mss_transfer_proxy(&process,&lease)}.unwrap();
  // No trusted reset-receipt replay; failure quarantines this actual owner.
  assert!(unsafe{p::mss_reset_completed(&process,&lease)}.is_err());assert!(lease.verify_mss_owner(&process).is_err());let writes=model().lock().unwrap().writes.len();assert!(p::mss_proxy_clocks(&process,&lease).is_err());assert_eq!(model().lock().unwrap().writes.len(),writes);
 }
}
'''
source+='}\n'
# This helper changes only model snapshot bytes before an owner exists; never
# constructs a successful receipt or bypasses actual QMP/RSC acknowledgement.
with (out/'qcom_power.rs').open('a')as f:f.write('''\n#[cfg(test)] pub(crate) fn test_replace_registration(bytes:alloc::vec::Vec<u8>){let mut r=REGISTRY.lock();assert!(r.owner.is_none());let registration=r.registration.as_mut().unwrap();registration.bytes=bytes.len()as u64;registration.snapshot=Arc::new(crate::memory::Memory(bytes));}\n''')
(out/'lib.rs').write_text(source)
command=['cargo','test','--manifest-path',str(out/'Cargo.toml'),'--target-dir',str(out/'target')]
subprocess.run(command,check=True)
import os
for case in ['partial-power','abandon','guard-fail','adsp','adsp-partial-power','adsp-abandon','adsp-guard-fail','adsp-coexist','adsp-coexist-link-fail','usb']:
 print('Scenario:',case,flush=True)
 subprocess.run(command,check=True,env=dict(os.environ,MSS_CASE=case))
if a.overlay_dtb:
 (out/'current.dtb').write_bytes(a.overlay_dtb.read_bytes())
 print('Scenario: usb-overlay',flush=True)
 subprocess.run(command,check=True,env=dict(os.environ,MSS_CASE='usb-overlay'))
if a.fajita_overlay_dtb:
 (out/'current.dtb').write_bytes(a.fajita_overlay_dtb.read_bytes())
 print('Scenario: usb-fajita',flush=True)
 subprocess.run(command,check=True,env=dict(os.environ,MSS_CASE='usb-fajita'))
print(json.dumps(dict(actual_source=str(a.power_source),physical_operations=0,boundaries=['modeled MMIO read/write/peer acknowledgements','modeled finite guard','modeled process identity and readonly snapshot'],actual_modules=['qcom_power','qcom_mss_power','qcom_adsp_power','qcom_aop','qcom_mss_io','QMP','RSC','ledger','publication']),indent=2))
