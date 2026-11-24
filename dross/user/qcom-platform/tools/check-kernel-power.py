#!/usr/bin/env python3
"""Compile/test actual kernel lease/power source with instrumented MMIO only.

The finite recovery provider and process/memory objects are model boundaries;
actual qcom_power, qcom_mss_power, qcom_adsp_power, qcom_usb_power, qcom_aop,
qcom_mss_io, qcom_bt_uart, qcom_touch_power, RSC, ledger and QMP state execute. The Bluetooth
cases (run on --overlay-dtb, the tree with stock DTBO entry 5 applied) check
that profile 8 writes only GPLL0 and the three QUP0/SE6 branch votes besides RPMh and sends
Wi-Fi's exact L7A/L17A/L25A and rfclka2 words, rfclka2 last; with MSS (and so
Wi-Fi's rail and rfclka2 plan) in the frozen policy, that Bluetooth's identical
words are admitted and voted again (bt-wifi); that UART_ATTACH, on the hand-off stage 2
measured, writes only GPIO45-48 CTL and listed engine 6 words and reads no
engine word while the SE6 branch is stopped; that UART_LINE writes only the
SE6 RCG (the two gcc-sdm845.c rows, clk-rcg2 shared-ops order) and the
engine divider, with the read stopped (S cancel) before the line words and
started again after them with UART_PARAM_RFR_OPEN (S_CMD0 only ever
0x08000080, R11 msm_geni_serial.c:1103-1110, :1969, :2067-2068), and that a
read ignoring cancel and abort poisons the port (bt-rx-stuck); that
UART_SEND/RECV stay inside one FIFO per call; and
that a transmit that never finishes is cancelled by UART_SEND's flush, after
which the 2400 line and the power-off byte still go; and that an acquisition whose guard
borrow meets another guarded operation in flight is refused ShouldWait with no write and no
quarantine, and succeeds when asked again (bt-guard-busy). A USB or Bluetooth lease whose holder has
stopped passes, with no write, to the next process presenting the grant, and the attached Bluetooth port with it;
a live holder's lease never does, nor a stopped modem holder's (usb-restart, bt-restart, mss-holder-stopped).
The touch cases (overlaid tree) check that profile 4 sends the QUP votes and then BOB and LDO28, writes only GPLL0's and
the three QUP1/SE12 GCC votes besides RPMh, refuses with no write when SE12's DFS bank 0 is not the crystal
(touch-not-cxo), that I2C12's registers map only for the lease's holder, and that the lease passes to the next run
once its holder has stopped, with no write (touch-restart). Touch takes no watchdog borrow: the model's provider
refuses profile 4, and touch-no-guard installs none.
Leases follow the handle: a holder that closes its last handle releases the lease, power as it was, and the next
process with the grant takes it; a gone holder's lease passes to whoever presents its handle (usb-close), and the
modem's passes only that way, never with the grant (mss-handoff); the modem's clock and reset steps (the
SecureFirmware session's) are then carried out for the run that presented the handle, and refused to the run that
opened the session (mss-takeover). With no probe guard installed, as in a normal image,
a power acquisition takes its own deadline, and one that fails leaves only its own profile refused (bt-alone).
The native AOP mapping boundary is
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
(out/'Cargo.toml').write_text('[package]\nname="kernel-power-check"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\nspin="0.10"\nfdt="=0.1.5"\nreal-abi={package="dross-abi",path='+json.dumps(str(root/'dross/abi'))+'}\nqcom-mss={path='+json.dumps(str(root/'driver/qcom-mss'))+'}\nqcom-audio={path='+json.dumps(str(root/'driver/qcom-audio'))+'}\nqcom-geni={path='+json.dumps(str(root/'driver/qcom-geni'))+'}\nqcom-platform={package="power-platform-shim",path='+json.dumps(str(shim))+'}\n[lib]\npath="lib.rs"\n')
for name in ['qcom_power','qcom_custody','qcom_mss_power','qcom_mss_io','qcom_aop','qcom_adsp_power','qcom_usb_power','qcom_bt_uart','qcom_bt_user_uart','qcom_touch_power','qcom_gauge_power']:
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
pub use real_abi::{Error,bt_uart,vm};
use std::{collections::BTreeMap,sync::{Mutex,OnceLock}};
#[macro_export]macro_rules! println{($($a:tt)*)=>{std::println!($($a)*)}}
pub mod memory{use super::*;pub struct Memory(pub Vec<u8>);impl Memory{pub fn device(base:u64, len:u64)->Self{Self([base.to_le_bytes(),len.to_le_bytes()].concat())}pub fn size(&self)->u64{self.0.len()as u64}pub fn read(&self,o:u64,b:&mut[u8])->Result<(),Error>{b.copy_from_slice(&self.0[o as usize..o as usize+b.len()]);Ok(())}}}
pub mod process {
 use super::*;
 #[derive(Default)]pub struct Process{pub aspace:Space}
 #[derive(Default)]pub struct Space;
 impl Space {
  pub fn map_restricted(&self, mem:std::sync::Arc<memory::Memory>, offset:u64, len:u64, addr:u64, flags:u64, max:u64, rights:u32)->Result<u64,Error>{
   assert_eq!((offset,addr,max,rights),(0,0,flags,0));
   assert_eq!(u64::from_le_bytes(mem.0[8..16].try_into().unwrap()),len);
   let base=u64::from_le_bytes(mem.0[..8].try_into().unwrap());
   model().lock().unwrap().maps.push((base,len,flags));
   Ok(base+0x100000000)
  }
 }
 impl Process{pub fn is_dying(&self)->bool{crate::model().lock().unwrap().dying.contains(&(self as *const Process as usize))}}}
pub mod resource{#[derive(PartialEq)]pub enum Kind{PlatformPower,BtUart,Irq,Other}pub struct Resource{pub kind:Kind,pub base:u64,pub size:u64}}
pub mod object {
 use std::sync::Arc;
 use crate::resource::Resource;
 pub enum Object{Resource(Arc<Resource>)}
 pub struct Entry(pub Object);
 impl Entry{pub fn new(object:Object)->Self{Self(object)}}
}
pub mod irq {pub fn configure(source:u32,edge:bool){assert_eq!((source,edge),(639,false));}}
pub mod iommu {
 use crate::{Error,model};
 pub const BT_SE_DMA_SID:u32=3;
 pub const BT_GPI_DMA_SID:u32=0x16;
 pub fn verify_bt_dma_blocked()->Result<(),Error>{
  if model().lock().unwrap().dma_faulting{Ok(())}else{Err(Error::AccessDenied)}
 }
}
pub mod time{pub fn now_ns()->u64{crate::model().lock().unwrap().time+=1000;crate::model().lock().unwrap().time}pub fn delay_us(us:u64){crate::model().lock().unwrap().time+=us*1000;}}
pub mod mem{pub fn map_mmio(base:u64,_:u64)->u64{base}pub fn overlaps_ram(_:u64,_:u64)->bool{false}pub fn allocator_overlaps_releasable(_:u64,_:u64)->Result<bool,crate::Error>{Ok(false)}}
#[derive(Default)]struct Model{words:BTreeMap<u64,u32>,writes:Vec<(u64,u32)>,reads:Vec<u64>,time:u64,fail_arc:bool,rx_stuck:bool,dying:Vec<usize>,maps:Vec<(u64,u64,u64)>,dma_faulting:bool}
static MODEL:OnceLock<Mutex<Model>>=OnceLock::new();fn model()->&'static Mutex<Model>{MODEL.get_or_init(||Mutex::new(Model::default()))}
pub mod io{
 pub fn read32(a:u64)->u32{let mut m=crate::model().lock().unwrap();m.reads.push(a);*m.words.get(&a).unwrap_or(&0)}
 pub fn write32(a:u64,v:u32){let mut m=crate::model().lock().unwrap();m.writes.push((a,v));m.words.insert(a,v);
  if a==0x179e0d08{m.words.insert(0x179e0d04,0);}
  // The SE6 RCG latches a configuration update at once.
  if a==0x117754{m.words.insert(a,v&!1);}
  // Engine 6: a main cancel (0x604 = 4) ends the transmit command and sets
  // CANCELLED (0x610 bit 4), leaving the TX FIFO words; 0x618 clears 0x610.
  if a==0x898604&&v==4{let s=m.words.get(&0x898610).copied().unwrap_or(0);m.words.insert(0x898610,s|1<<4);let st=m.words.get(&0x898040).copied().unwrap_or(0);m.words.insert(0x898040,st&!1);}
  if a==0x898618{let s=m.words.get(&0x898610).copied().unwrap_or(0);m.words.insert(0x898610,s&!v);}
  // Engine 6 read (secondary): S_CMD0 opcode 1 starts it (0x40 bit 12); S
  // cancel (0x634 = 4) ends it and sets S_CMD_CANCEL (0x640 bit 4); S abort
  // (0x634 = 2) ends it and the abort bit reads clear; 0x648 clears 0x640.
  // With rx_stuck the read ignores both.
  if a==0x898630&&v>>27==1{let st=m.words.get(&0x898040).copied().unwrap_or(0);m.words.insert(0x898040,st|1<<12);}
  if a==0x898634&&!m.rx_stuck&&(v==4||v==2){let st=m.words.get(&0x898040).copied().unwrap_or(0);m.words.insert(0x898040,st&!(1<<12));
   if v==4{let s=m.words.get(&0x898640).copied().unwrap_or(0);m.words.insert(0x898640,s|1<<4);}else{m.words.insert(a,0);}}
  if a==0x898648{let s=m.words.get(&0x898640).copied().unwrap_or(0);m.words.insert(0x898640,s&!v);}
  if a==0x179e0d14&&v&(1<<24)!=0&&!m.fail_arc{m.words.insert(0x179e0d04,1);for i in 0..16{m.words.insert(0x179e0d3c+i*20,(1<<8)|(1<<16));}}
  // USB GCC: the power domain reports up, an RCG update takes.
  if a==0x10f004&&v&1==0{m.words.insert(0x10f008,1<<16);}
  if a==0x10f018||a==0x10f030{m.words.insert(a,v&!1);}
  if a==0x17d038&&v&1==0{m.words.insert(a,v|1<<31);}
  if a==0x1799000c{m.words.insert(0xc300028,0xffff);m.words.insert(0xc300014,0xffff);if m.words.get(&0xc30002c)==Some(&0xffff){m.words.insert(0xc300030,0xffff);}if m.words.get(&0xc300100)==Some(&96){m.words.insert(0xc300100,0);}}
 }
}
pub mod platform{
 // The tree's interrupt as qcom_touch_power reads it (devices.rs), without the GIC trigger write.
 // The touch attention pin's source number (qcom_tlmm_irq.rs); the cascade itself has its own test (driver/qcom-tlmm).
 pub mod qcom_tlmm_irq{pub const PIN_SOURCE_BASE:u32=0x1_0000;}
 pub mod devices{pub fn delegate_mmio_window(_:u64,_:u64){}pub fn interrupt_of(n:&fdt::node::FdtNode<'_,'_>)->Option<u32>{let c=n.property("interrupts")?.value;let w=|at:usize|Some(u32::from_be_bytes(c.get(at..at+4)?.try_into().ok()?));if w(0)?!=0{return None}w(4)?.checked_add(32)}}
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
 }
 // The WCN3990 block's window (qcom_wlan.rs): outside what these cases map.
 pub mod qcom_wlan{pub fn wlan_window(_:u64,_:u64)->bool{false}pub fn wlan_ready()->Result<(),crate::Error>{Err(crate::Error::NotSupported)}}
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
source+='#[path='+json.dumps(str(platform/'smmu_model.rs'))+'] mod smmu_model;\n'
for n in ['qcom_power','qcom_custody','qcom_mss_io','qcom_aop','qcom_adsp_power','qcom_mss_power','qcom_usb_power','qcom_bt_uart','qcom_bt_user_uart','qcom_touch_power','qcom_gauge_power']:source+='#[path='+json.dumps(str(out/(n+'.rs')))+'] pub mod '+n+';\n'
source+=r'''
#[cfg(test)]mod tests{
 use crate::*;use alloc::sync::Arc;use super::qcom_power as p;use resource::{Kind,Resource};
 fn database(mss:bool)->Vec<u8>{
  let names=if mss{vec!["mx.lvl","cx.lvl","xo.lvl","mss.lvl"]}else{vec!["mx.lvl","cx.lvl","xo.lvl"]};
  let aux=144+names.len()*24;let mut b=vec![0;aux+names.len()*8];b[..4].copy_from_slice(&1u32.to_le_bytes());b[4..8].copy_from_slice(&[0xdb,0x30,3,12]);b[8..10].copy_from_slice(&3u16.to_le_bytes());b[12..14].copy_from_slice(&((aux-144)as u16).to_le_bytes());b[14..16].copy_from_slice(&(names.len()as u16).to_le_bytes());
  for(i,name)in names.iter().enumerate(){let at=144+i*24;b[at..at+name.len()].copy_from_slice(name.as_bytes());b[at+16..at+20].copy_from_slice(&(0x30010+i as u32*16).to_le_bytes());b[at+20..at+22].copy_from_slice(&8u16.to_le_bytes());b[at+22..at+24].copy_from_slice(&(i as u16*8).to_le_bytes());b[aux+i*8..aux+i*8+8].copy_from_slice(&[0,0,48,0,128,0,0,1]);}b
 }
 fn hardware(){let mut m=model().lock().unwrap();m.words.extend([(0x179e0000,0x10100),(0x179e000c,0x80008104),(0x179e0d18,1),(0x179e0d18+672,1)]);let up=0xffff;for(o,v)in[(0,0x4d41494c),(4,1),(8,0),(12,up),(16,0xffff0000),(20,0xffff0000),(24,0xffff0000),(28,128),(32,0x200),(36,0xffff0000),(40,0xffff0000),(44,0xffff0000),(48,0xffff0000),(52,128),(56,0x100)]{m.words.insert(0xc300000+o,v);}}
 /// The process's last thread is leaving: a service run that exited or crashed.
 fn stop(process:&Arc<process::Process>){model().lock().unwrap().dying.push(Arc::as_ptr(process) as usize);}
 static DROPS:core::sync::atomic::AtomicU64=core::sync::atomic::AtomicU64::new(0);
 struct Guard{deadline:u64}impl Drop for Guard{fn drop(&mut self){DROPS.fetch_add(1,core::sync::atomic::Ordering::AcqRel);}}
 unsafe impl p::OperationGuard for Guard{
  fn deadline(&self)->u64{self.deadline}
  fn verify_deadline(&self,now:u64,deadline:u64)->Result<(),Error>{let actual=crate::time::now_ns();if now>actual||deadline>self.deadline{return Err(Error::InvalidArgs)}if actual>=self.deadline{return Err(Error::TimedOut)}Ok(())}
  fn complete_after_healthy_publication(&mut self)->Result<(),Error>{self.verify_deadline(crate::time::now_ns(),self.deadline)?;if std::env::var("MSS_CASE").as_deref()==Ok("guard-fail")||std::env::var("MSS_CASE").unwrap_or_default().ends_with("guard-fail"){Err(Error::TimedOut)}else{Ok(())}}
 }
 /// bt-guard-busy: the first borrow meets another guarded operation in flight (a USB session step, a touch poll).
 static BUSY_ONCE:core::sync::atomic::AtomicBool=core::sync::atomic::AtomicBool::new(true);
 fn provider(profile:u64)->Result<Box<dyn p::OperationGuard>,Error>{if std::env::var("MSS_CASE").as_deref()==Ok("bt-guard-busy")&&BUSY_ONCE.swap(false,core::sync::atomic::Ordering::AcqRel){return Err(Error::Busy)}if profile!=p::MSS&&profile!=p::ADSP&&profile!=p::USB&&profile!=p::BT{return Err(Error::NotSupported)}let deadline=crate::time::now_ns().checked_add(5_000_000_000).ok_or(Error::OutOfRange)?;Ok(Box::new(Guard{deadline}))}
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
  let process=Arc::new(process::Process::default());let other=Arc::new(process::Process::default());
  let authority=Resource{kind:Kind::PlatformPower,base:p::ADSP,size:1};
  assert!(matches!(p::acquire(&process,&authority),Err(Error::NotSupported)));assert!(model().lock().unwrap().writes.is_empty());
  let bytes=adsp_database();p::register(Arc::new(memory::Memory(bytes.clone())),bytes.len()as u64,false,false).unwrap();
  let tree=fdt::Fdt::new(include_bytes!("current.dtb")).unwrap();p::register_optional_mss(&tree).unwrap();p::register_optional_adsp(&tree).unwrap();
  let case=std::env::var("MSS_CASE").unwrap();
  assert!(model().lock().unwrap().writes.is_empty());hardware();unsafe{p::install_operation_guard_provider(provider)}.unwrap();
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
 /// Bluetooth's resources; with `wifi`, also mss.lvl and L5A, so MSS and the
 /// Wi-Fi rail/rfclka2 plan join the policy. rfclka2 is VRM 0x40040.
 fn bt_database(wifi:bool)->Vec<u8>{
  let arc:&[u8]=&[0,0,48,0,128,0,0,1];let bcm=|vcd:u8|->[u8;8]{[1,0,0,0,1,0,vcd,0]};
  let (cn,qup,sn)=(bcm(2),bcm(4),bcm(2));
  let (arcs,vrms):(&[(&str,&[u8])],&[(&str,&[u8])])=if wifi{
   (&[("mx.lvl",arc),("cx.lvl",arc),("xo.lvl",arc),("mss.lvl",arc)],&[("ldoa7",&[]),("ldoa17",&[]),("ldoa25",&[]),("rfclka2",&[]),("ldoa5",&[])])
  }else{(&[("mx.lvl",arc),("cx.lvl",arc),("xo.lvl",arc)],&[("ldoa7",&[]),("ldoa17",&[]),("ldoa25",&[]),("rfclka2",&[])])};
  let groups:[(u16,&[(&str,&[u8])]);3]=[(3,arcs),(4,vrms),(5,&[("CN0",&cn),("QUP0",&qup),("SN3",&sn),("SN11",&sn),("SN12",&sn)])];
  let mut bytes=vec![0;1024];bytes[..4].copy_from_slice(&1u32.to_le_bytes());bytes[4..8].copy_from_slice(&[0xdb,0x30,3,12]);let mut at=144;
  for (group,(kind,entries)) in groups.into_iter().enumerate(){
   let h=8+group*16;let auxiliary=at+entries.len()*24;
   bytes[h..h+2].copy_from_slice(&kind.to_le_bytes());bytes[h+2..h+4].copy_from_slice(&((at-144)as u16).to_le_bytes());
   bytes[h+4..h+6].copy_from_slice(&((auxiliary-144)as u16).to_le_bytes());bytes[h+6..h+8].copy_from_slice(&(entries.len()as u16).to_le_bytes());let mut next=auxiliary;
   for (i,(name,data)) in entries.iter().enumerate(){
    let p=at+i*24;bytes[p..p+name.len()].copy_from_slice(name.as_bytes());
    let address=(u32::from(kind)<<16)+(i as u32+1)*16;bytes[p+16..p+20].copy_from_slice(&address.to_le_bytes());
    bytes[p+20..p+22].copy_from_slice(&(data.len()as u16).to_le_bytes());bytes[p+22..p+24].copy_from_slice(&((next-auxiliary)as u16).to_le_bytes());
    bytes[next..next+data.len()].copy_from_slice(data);next+=data.len();
   }at=next;
  }bytes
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
 /// Writes outside the RSC.
 fn bt_gcc_writes()->Vec<(u64,u32)>{model().lock().unwrap().writes.iter().copied().filter(|&(a,_)|!(0x179e0000..0x179e4000).contains(&a)).collect()}
 /// RPMh commands as (address, data): TCS0 slot 0 address then data.
 fn rsc_commands()->Vec<(u32,u32)>{model().lock().unwrap().writes.windows(2).filter(|w|w[0].0==0x179e0d34&&w[1].0==0x179e0d38).map(|w|(w[0].1,w[1].1)).collect()}
 const ENGINE_WRITES:[u64;36]=[0x20,0x24,0x28,0x48,0x4c,0x22c,0x254,0x25c,0x260,0x264,0x268,0x26c,0x270,0x280,0x284,0x288,0x28c,0x294,0x2a4,0x2a8,0x2ac,0x600,0x604,0x614,0x618,0x630,0x634,0x644,0x648,0x700,0x80c,0x810,0x814,0xe18,0xe1c,0xe30];
 const PIN_CTL:[u64;4]=[0x352d000,0x352e000,0x352f000,0x3530000];
 /// Every non-RSC write since `from` is a listed engine 6 word, a GPIO45-48
 /// CTL, the SE6 RCG's CMD/CFG/M/N/D, or one of the profile's two GCC votes.
 fn bt_writes_allowed(from:usize){
  for &(a,v) in &model().lock().unwrap().writes[from..]{
   if (0x179e0000..0x179e4000).contains(&a){continue;}
   let ok=(a>=0x898000&&ENGINE_WRITES.contains(&(a-0x898000)))||PIN_CTL.contains(&a)||(0x117754..=0x117764).contains(&a)||a==0x152000||a==0x15200c;
   assert!(ok,"write {a:#x}={v:#x} outside the stage 3 list");
  }
 }
 fn engine_word(a:u64)->Option<u32>{model().lock().unwrap().writes.iter().rev().find(|w|w.0==0x898000+a).map(|w|w.1)}
 /// The transmit command's status bit (0x40 bit 0), leaving the read's bit 12.
 fn tx_running(on:bool){let mut m=model().lock().unwrap();let st=m.words.get(&0x898040).copied().unwrap_or(0);m.words.insert(0x898040,if on{st|1}else{st&!1});}
 fn read_running()->bool{model().lock().unwrap().words.get(&0x898040).copied().unwrap_or(0)&1<<12!=0}
 /// UART_LINE's engine writes since `at`: the read stopped by a cancel (RX
 /// enables off first, status cleared), the line words, manual RFR, then the
 /// read started with RFR_OPEN and its RX enables back on.
 fn line_restarts_read(at:usize){
  let m=model().lock().unwrap();let w=&m.writes[at..];
  let pos=|a:u64,v:Option<u32>|w.iter().position(|x|x.0==a&&v.is_none_or(|v|x.1==v)).unwrap_or_else(||panic!("no write {a:#x} in {w:x?}"));
  let (cancel,clear,trans,rfr,start)=(pos(0x898634,Some(4)),pos(0x898648,None),pos(0x89825c,None),pos(0x8982ac,None),pos(0x898630,Some(0x0800_0080)));
  assert!(cancel<clear&&clear<trans&&trans<rfr&&rfr<start,"order {w:x?}");
  assert!(w[..cancel].iter().any(|x|x.0==0x898644&&x.1&3<<26==0)&&w[..cancel].iter().any(|x|x.0==0x898614&&x.1&3<<26==0),"RX enables off before the cancel");
  assert!(w[start..].iter().any(|x|x.0==0x898644&&x.1&3<<26==3<<26)&&w[start..].iter().any(|x|x.0==0x898614&&x.1&3<<26==3<<26),"RX enables back on");
  assert!(!w.contains(&(0x898634,2)),"cancel acknowledged, no abort");
  assert_eq!(w.iter().filter(|x|x.0==0x898630).count(),1);
  assert_ne!(m.words.get(&0x898040).copied().unwrap_or(0)&1<<12,0,"read running");
 }
 const BT_RAILS_CLOCK:[(u32,u32);10]=[(0x40010,1800),(0x40018,7),(0x40014,1),(0x40020,1304),(0x40028,7),(0x40024,1),(0x40030,3104),(0x40038,7),(0x40034,1),(0x40044,1)];
 /// rfclka2 shared with Wi-Fi: with MSS admitted, Wi-Fi's L5A/L7A/L17A/L25A
 /// and rfclka2 words are in the frozen policy before Bluetooth's; the
 /// identical Bluetooth words are admitted and voted, nothing for L5A.
 fn bt_wifi_case(){
  use qcom_platform::{cmd_db::Database,wlan::WlanPower,bt::BtPower};
  let process=Arc::new(process::Process::default());
  let bytes=bt_database(true);
  {let db=Database::parse(&bytes).unwrap();let wifi=WlanPower::prepare(&db).unwrap();let plan=BtPower::prepare(&db).unwrap();
   assert_eq!(plan.clock(),wifi.commands()[12]);assert_eq!((plan.clock().address,plan.clock().data),(0x40044,1));}
  p::register(Arc::new(memory::Memory(bytes.clone())),bytes.len()as u64,false,false).unwrap();
  let tree=fdt::Fdt::new(include_bytes!("current.dtb")).unwrap();
  p::register_optional_mss(&tree).unwrap();p::register_optional_bt(&tree).unwrap();
  assert!(model().lock().unwrap().writes.is_empty());hardware();
  if std::env::var("MSS_CASE").as_deref()==Ok("bt-alone"){
   // A normal image (no probe guard): Bluetooth's acquisition fails on its own clock, after its two GCC votes and
   // before any rail. That profile stays refused, with no write; the modem's acquisition goes on.
   model().lock().unwrap().words.insert(0x117750,1<<31);
   let bt=Resource{kind:Kind::PlatformPower,base:p::BT,size:1};
   assert!(p::acquire(&process,&bt).is_err());
   let mss=p::acquire(&process,&Resource{kind:Kind::PlatformPower,base:p::MSS,size:1}).unwrap();let modem=mss.lease();mss.complete_after_install().unwrap();
   modem.verify_mss_owner(&process).unwrap();
   let writes=model().lock().unwrap().writes.len();assert!(p::acquire(&process,&bt).is_err());assert_eq!(model().lock().unwrap().writes.len(),writes);
   modem.verify_mss_owner(&process).unwrap();return;
  }
  unsafe{p::install_operation_guard_provider(provider)}.unwrap();
  let mss=p::acquire(&process,&Resource{kind:Kind::PlatformPower,base:p::MSS,size:1}).unwrap();let modem=mss.lease();mss.complete_after_install().unwrap();
  // Wi-Fi's plan is in the frozen policy: refused for the modem's state, not
  // as missing ("rail plan not in the frozen RPMh policy"), with no write.
  let writes=model().lock().unwrap().writes.len();
  let wlan=p::mss_wlan_rails(&process,&modem);assert!(wlan.is_err()&&wlan!=Err(Error::NotSupported),"{wlan:?}");
  assert_eq!(model().lock().unwrap().writes.len(),writes);
  let before=rsc_commands().len();
  let pending=p::acquire(&process,&Resource{kind:Kind::PlatformPower,base:p::BT,size:1}).unwrap();pending.complete_after_install().unwrap();
  let sent=rsc_commands();assert!(sent.len()>=before+10);assert_eq!(sent[sent.len()-10..],BT_RAILS_CLOCK);
  assert!(sent[before..].iter().all(|&(a,_)|!(0x40050..0x40060).contains(&a)),"no L5A word from Bluetooth");
  assert!(sent.iter().all(|&(a,v)|a>>16!=4||a&15!=4||v==1),"never an off-vote");
 }
 fn bt_user_case(){
  use platform::{qcom_bt_uart as legacy,qcom_bt_user_uart as user};
  use real_abi::bt_uart::*;
  let process=Arc::new(process::Process::default());let other=Arc::new(process::Process::default());
  let authority=Resource{kind:Kind::PlatformPower,base:p::BT,size:1};
  let bytes=bt_database(false);p::register(Arc::new(memory::Memory(bytes.clone())),bytes.len()as u64,false,false).unwrap();
  let tree=fdt::Fdt::new(include_bytes!("current.dtb")).unwrap();p::register_optional_bt(&tree).unwrap();
  let mut description=String::new();let mut grants=Vec::new();
  user::publish(&tree,&mut description,&mut grants);
  assert_eq!(description,"@resource/qcom-bt-uart\n");assert_eq!(grants.len(),1);
  let object::Object::Resource(device)=&grants[0].0;
  assert_eq!((device.base,device.size),(639,1));
  let irq_root=Resource{kind:Kind::Irq,base:0,size:1020};
  assert_eq!(user::authorize_irq(&process,&irq_root,IRQ.into()),Err(Error::AccessDenied));
  assert_eq!(user::authorize_irq(&process,&irq_root,638),Ok(false));
  assert_eq!(user::authorize_irq(&process,device,IRQ.into()),Err(Error::AccessDenied));
  hardware();unsafe{p::install_operation_guard_provider(provider)}.unwrap();
  let pending=p::acquire(&process,&authority).unwrap();let lease=pending.lease();pending.complete_after_install().unwrap();
  let writes=model().lock().unwrap().writes.len();
  assert_eq!(user::control(&process,device,&lease,MAP_ENGINE),Err(Error::AccessDenied));
  assert_eq!(user::control(&process,&authority,&lease,BEGIN),Err(Error::WrongType));
  assert_eq!(user::control(&other,device,&lease,BEGIN),Err(Error::AccessDenied));
  assert_eq!(user::control(&process,device,&lease,0x117754),Err(Error::InvalidArgs));
  assert_eq!(user::control(&process,device,&lease,BEGIN),Err(Error::AccessDenied),"DMA proof required");
  {
   let mut m=model().lock().unwrap();
   assert_eq!(m.writes.len(),writes);assert!(m.maps.is_empty());
   m.dma_faulting=true;
   m.words.extend([(0x898068,0x0202),(0x898e24,0x2020_0000),(0x898e28,0x2020_0000)]);
  }
  assert_eq!(user::control(&process,device,&lease,BEGIN),Ok(0));
  assert_eq!(legacy::attach(&process,&lease),Err(Error::Busy));
  assert_eq!(user::authorize_irq(&process,device,IRQ.into()),Ok(true));
  for wrong in [607,638,640,48]{assert_eq!(user::authorize_irq(&process,device,wrong),Err(Error::AccessDenied));}
  assert_eq!(user::authorize_irq(&other,device,IRQ.into()),Err(Error::AccessDenied));
  for op in [MAP_ENGINE,MAP_PINS,MAP_WRAPPER]{assert!(user::control(&process,device,&lease,op).is_ok());}
  for base in [0x898000,0x352d000,0x8c0000,0x117000]{assert!(p::kernel_mmio_owned(base,4096));}
  {
   let m=model().lock().unwrap();
   assert_eq!(m.maps,[(0x898000,4096,vm::READ|vm::WRITE),(0x352d000,16384,vm::READ|vm::WRITE),(0x8c0000,4096,vm::READ)]);
   assert_eq!(m.writes.len(),writes);
  }
  tx_running(true);
  assert_eq!(user::control(&process,device,&lease,CLOCK_INIT),Err(Error::Busy));
  tx_running(false);
  assert_eq!(user::control(&process,device,&lease,CLOCK_INIT),Ok(0));
  assert_eq!(user::control(&process,device,&lease,CLOCK_RUN),Ok(0));
  {
   let m=model().lock().unwrap();
   assert!(m.writes[writes..].iter().all(|&(reg,_)|(0x117754..=0x117764).contains(&reg)));
   assert!(m.writes[writes..].contains(&(0x11775c,384)));
   assert!(m.writes[writes..].contains(&(0x11775c,128)));
  }
  model().lock().unwrap().words.insert(0x898e1c,8);
  assert_eq!(user::control(&process,device,&lease,QUIESCED),Err(Error::Busy));
  let clean=std::env::var("MSS_CASE").as_deref()==Ok("bt-user-clean");
  if clean{
   model().lock().unwrap().words.insert(0x898e1c,0);
   assert_eq!(user::control(&process,device,&lease,QUIESCED),Ok(0));
   assert_eq!(user::authorize_irq(&process,device,IRQ.into()),Err(Error::AccessDenied));
  }
  let writes=model().lock().unwrap().writes.len();
  stop(&process);p::process_gone(&process);
  let pending=p::acquire(&other,&authority).unwrap();let lease=pending.lease();pending.complete_after_install().unwrap();
  assert_eq!(user::control(&other,device,&lease,BEGIN),if clean{Ok(0)}else{Err(Error::Busy)});
  assert_eq!(legacy::attach(&other,&lease),Err(Error::Busy));
  assert_eq!(model().lock().unwrap().writes.len(),writes);
 }
 fn bt_case(){
  use platform::qcom_bt_uart as bt;
  let process=Arc::new(process::Process::default());let other=Arc::new(process::Process::default());
  let authority=Resource{kind:Kind::PlatformPower,base:p::BT,size:1};
  assert!(matches!(p::acquire(&process,&authority),Err(Error::NotSupported)));
  let bytes=bt_database(false);p::register(Arc::new(memory::Memory(bytes.clone())),bytes.len()as u64,false,false).unwrap();
  assert!(!p::kernel_mmio_owned(0x898000,4));
  let tree=fdt::Fdt::new(include_bytes!("current.dtb")).unwrap();p::register_optional_bt(&tree).unwrap();
  assert!(matches!(p::register_optional_bt(&tree),Err(Error::Busy)));
  for(base,bytes)in[(0x898000,0x4000),(0x8c0004,4),(0x352d000,4),(0x3530004,4),(0x117754,4)]{assert!(p::kernel_mmio_owned(base,bytes));}
  for(base,bytes)in[(0x89c000,0x4000),(0x3531000,4),(0x3d59000,4)]{assert!(!p::kernel_mmio_owned(base,bytes));}
  assert!(model().lock().unwrap().writes.is_empty());hardware();
  let case=std::env::var("MSS_CASE").unwrap();
  if case=="bt-clock-off"{model().lock().unwrap().words.insert(0x117750,1<<31);}
  unsafe{p::install_operation_guard_provider(provider)}.unwrap();
  if case=="bt-guard-busy"{
   // The borrow failed before anything was armed or written: refused ShouldWait, not quarantined, and asked again it succeeds.
   assert!(matches!(p::acquire(&process,&authority),Err(Error::ShouldWait)));assert!(model().lock().unwrap().writes.is_empty());
   assert_eq!(DROPS.load(core::sync::atomic::Ordering::Acquire),0);
  }
  if case=="bt-clock-off"{
   assert!(p::acquire(&process,&authority).is_err());let writes=model().lock().unwrap().writes.len();
   assert!(p::acquire(&process,&authority).is_err());assert_eq!(model().lock().unwrap().writes.len(),writes);
   assert_eq!(bt_gcc_writes(),[(0x152000,1),(0x15200c,1<<6|1<<7|1<<16)]);
   assert!(rsc_commands().iter().all(|&(a,_)|a>>16!=4),"no rail vote after a refused clock");return;
  }
  let pending=p::acquire(&process,&authority).unwrap();let lease=pending.lease();pending.complete_after_install().unwrap();
  assert_eq!(bt_gcc_writes(),[(0x152000,1),(0x15200c,1<<6|1<<7|1<<16)]);
  // Wi-Fi's words for L7A, L17A, L25A (voltage, HPM, enable) and rfclka2
  // (enable): one request each, last.
  let sent=rsc_commands();assert!(sent.len()>=10);assert_eq!(sent[sent.len()-10..],BT_RAILS_CLOCK);
  assert!(sent.iter().all(|&(a,v)|a>>16!=4||a&15!=4||v==1),"never an off-vote");
  let writes=model().lock().unwrap().writes.len();
  let duplicate=p::acquire(&process,&authority).unwrap();duplicate.complete_after_install().unwrap();assert_eq!(model().lock().unwrap().writes.len(),writes);
  assert!(matches!(p::acquire(&other,&authority),Err(Error::Busy)));assert_eq!(model().lock().unwrap().writes.len(),writes);
  assert_eq!(lease.verify_mss_owner(&process),Err(Error::WrongType));
  // Not attached yet: no step reaches the engine.
  assert_eq!(bt::line(&process,&lease,2),Err(Error::NotSupported));
  assert_eq!(bt::send(&process,&lease,b"x",false),Err(Error::NotSupported));
  // The phone's stage 2 hand-off (bt-stage2-boot-1): UART firmware, 32-word
  // FIFOs, wrapper 0x10010000, DFS off with the RCG at XO, pins function 0.
  let engine_read=|m:&Model|m.reads.iter().any(|a|(0x898000..0x89c000).contains(a));
  {let mut m=model().lock().unwrap();m.reads.clear();
   if case=="bt-stopped"{m.words.insert(0x117750,1<<31);}
   for(a,v)in[(0x898068,0x0202u32),(0x898e24,0x2020_0000),(0x898e28,0x2020_0000),(0x898048,0x11),(0x8c0004,0x1001_0000),(0x117758,0x0010_0000),(0x117768,0x20),
    (0x352d000,1),(0x352e000,1),(0x352f000,3),(0x3530000,1)]{m.words.insert(a,v);}}
  let writes=model().lock().unwrap().writes.len();
  let result=bt::attach(&process,&lease);
  if case=="bt-stopped"{
   assert_eq!(result,Err(Error::Busy));assert!(!engine_read(&model().lock().unwrap()));assert_eq!(model().lock().unwrap().writes.len(),writes);
   assert_eq!(bt::attach(&process,&lease),Err(Error::Busy));assert_eq!(model().lock().unwrap().writes.len(),writes);return;
  }
  let word=result.unwrap();assert_eq!(word&0xff,u64::from(b'c'));
  assert_eq!(word&!0xff,bt::PINS_DIFFER|bt::HANDOFF_OK|bt::PASS|bt::ATTACHED_PORT);
  {let m=model().lock().unwrap();assert!(engine_read(&m));
   assert!(m.reads.iter().all(|&a|!(0x898700..0x898800).contains(&a)),"FIFO data window read at attach");
   assert!(m.reads.iter().chain(m.writes.iter().map(|w|&w.0)).all(|&a|a!=0x898240),"SE_UART_IO_MACRO_CTRL neither read nor written");
   let pins:Vec<(u64,u32)>=m.writes[writes..].iter().copied().filter(|w|(0x3400000..0x4000000).contains(&w.0)).collect();
   assert_eq!(pins,[(0x352d000,4),(0x352e000,5),(0x352f000,7),(0x3530000,4)]);
   assert!(m.writes[writes..].iter().all(|w|!(0x100000..0x200000).contains(&w.0)),"attach wrote GCC");
   // The read starts once, with UART_PARAM_RFR_OPEN.
   assert_eq!(m.writes[writes..].iter().filter(|w|w.0==0x898630).map(|w|w.1).collect::<Vec<_>>(),[0x0800_0080]);}
  assert!(read_running());
  bt_writes_allowed(writes);
  // Asked again, the attached port answers as attached and touches nothing; only for the lease's holder.
  let attached=u64::from(b'c')|bt::HANDOFF_OK|bt::PASS|bt::ATTACHED_PORT;
  let at=model().lock().unwrap().writes.len();model().lock().unwrap().reads.clear();
  assert_eq!(bt::attach(&process,&lease),Ok(attached));assert_eq!(bt::attach(&other,&lease),Err(Error::AccessDenied));
  assert_eq!(model().lock().unwrap().writes.len(),at);assert!(!engine_read(&model().lock().unwrap()));
  if case=="bt-restart"{
   // btd stops; its next run presents the grant and gets the same lease and the attached port, with no write.
   stop(&process);
   let next=p::acquire(&other,&authority).unwrap();let again=next.lease();next.complete_after_install().unwrap();
   assert!(Arc::ptr_eq(&again,&lease));assert_eq!(model().lock().unwrap().writes.len(),at);
   assert_eq!(bt::attach(&other,&again),Ok(attached));assert_eq!(model().lock().unwrap().writes.len(),at);
   assert!(!engine_read(&model().lock().unwrap()));
   assert_eq!(bt::line(&process,&lease,2),Err(Error::AccessDenied));
   let third=Arc::new(process::Process::default());assert!(matches!(p::acquire(&third,&authority),Err(Error::Busy)));
   assert_eq!(bt::line(&other,&again,2),Ok(2));return;
  }
  assert_eq!(bt::line(&other,&lease,2),Err(Error::AccessDenied));
  assert_eq!(bt::line(&process,&lease,4),Err(Error::InvalidArgs));
  // 115200 with flow control: the 7.3728 MHz row, then divider 2.
  let at=model().lock().unwrap().writes.len();
  assert_eq!(bt::line(&process,&lease,2),Ok(2));
  let rcg=|from:usize|->Vec<(u64,u32)>{model().lock().unwrap().writes[from..].iter().copied().filter(|w|(0x100000..0x200000).contains(&w.0)).collect()};
  assert_eq!(rcg(at),[(0x117754,2),(0x11775c,384),(0x117760,0xc476),(0x117764,0xc2f6),(0x117758,0x2601),(0x117754,3),(0x117754,0)]);
  assert_eq!(engine_word(0x48),Some(2<<4|1));assert_eq!(engine_word(0x4c),Some(2<<4|1));
  assert_eq!(engine_word(0x25c).map(|v|v&2),Some(0),"CTS honoured");assert_eq!(engine_word(0x2ac),Some(0),"RTS automatic");
  line_restarts_read(at);
  // 2400 without flow control: same rate, no GCC write, divider 96.
  let at=model().lock().unwrap().writes.len();
  assert_eq!(bt::line(&process,&lease,0),Ok(96));assert!(rcg(at).is_empty());
  assert_eq!(engine_word(0x48),Some(96<<4|1));assert_eq!(engine_word(0x25c).map(|v|v&2),Some(2));assert_eq!(engine_word(0x2ac),Some(1<<31|1<<1));
  line_restarts_read(at);
  // 3.2 Mbaud: the 102.4 MHz row over the 7.3728 MHz one, divider 1.
  let at=model().lock().unwrap().writes.len();
  assert_eq!(bt::line(&process,&lease,3),Ok(1));
  assert_eq!(rcg(at),[(0x117754,2),(0x11775c,128),(0x117760,0xff08),(0x117764,0xfe88),(0x117758,0x2601),(0x117754,3),(0x117754,0)]);
  assert_eq!(engine_word(0x48),Some(1<<4|1));
  line_restarts_read(at);
  // A transmit still running refuses a line change and a send.
  tx_running(true);
  let at=model().lock().unwrap().writes.len();
  assert_eq!(bt::line(&process,&lease,1),Err(Error::Busy));
  let word=bt::send(&process,&lease,b"abc",false).unwrap();assert_eq!(word&0xffff_ffff,0);assert_eq!(word>>32&1,0);
  assert_eq!(model().lock().unwrap().writes.len(),at);
  tx_running(false);
  // Send: one command, all words into the FIFO at once.
  let at=model().lock().unwrap().writes.len();
  let word=bt::send(&process,&lease,&[1,2,3,4,5],false).unwrap();assert_eq!(word&0xffff_ffff,5);
  {let m=model().lock().unwrap();let fifo:Vec<u32>=m.writes[at..].iter().filter(|w|w.0==0x898700).map(|w|w.1).collect();assert_eq!(fifo,[0x04030201,5]);
   assert!(m.writes[at..].contains(&(0x898270,5)));assert!(m.writes[at..].contains(&(0x898600,1<<27)));}
  // At most one 32-word FIFO per call.
  let word=bt::send(&process,&lease,&[0x55;256],false).unwrap();assert_eq!(word&0xffff_ffff,128);
  // Status only: RX and CTS levels.
  model().lock().unwrap().words.insert(0x898908,3);
  let word=bt::send(&process,&lease,&[],false).unwrap();assert_eq!(word&0xffff_ffff,0);assert_eq!(word>>34&3,3);
  // Pad levels from the TLMM IO words (bit 0): RTS (GPIO46) and TX (GPIO47)
  // high, CTS and RX low; other IO bits ignored; read only.
  {let mut m=model().lock().unwrap();m.words.insert(0x352d004,2);m.words.insert(0x352e004,1);m.words.insert(0x352f004,3);m.words.insert(0x3530004,0);}
  let at=model().lock().unwrap().writes.len();
  let word=bt::send(&process,&lease,&[],false).unwrap();assert_eq!(word>>36&15,0b0110);assert_eq!(word>>40,0);
  assert_eq!(model().lock().unwrap().writes.len(),at,"a state read writes nothing");
  let word=bt::send(&process,&lease,&[0x5a],false).unwrap();assert_eq!(word&0xffff_ffff,1);assert_eq!(word>>36&15,0b0110);
  {let m=model().lock().unwrap();assert!(m.writes[at..].iter().all(|w|!(0x3400000..0x4000000).contains(&w.0)),"no TLMM write in a send");}
  {let mut m=model().lock().unwrap();for a in [0x352d004,0x352e004,0x352f004]{m.words.insert(a,0);}}
  // Receive: one word, an overrun counted once.
  {let mut m=model().lock().unwrap();m.words.insert(0x898804,1);m.words.insert(0x898780,0x44434241);m.words.insert(0x898640,1<<25);}
  let mut out=[0u8;8];assert_eq!(bt::recv(&process,&lease,&mut out),Ok(4));assert_eq!(&out[..4],b"ABCD");
  {let mut m=model().lock().unwrap();m.words.insert(0x898804,0);m.words.insert(0x898640,0);}
  assert_eq!(bt::recv(&process,&lease,&mut out),Ok(0));
  assert_eq!(bt::recv(&process,&lease,&mut []),Ok(1));
  // A transmit that never finishes (command active, 2 words left), an empty
  // receive, then the flush (UART_SEND flush 1, as start-up and shutdown do
  // before each power byte) cancels it; start-up's 2400 line goes over the 2
  // words the cancel left (no command runs, so nothing is cut), then the
  // power-off byte as a new command.
  assert_eq!(bt::line(&process,&lease,2),Ok(2));
  let word=bt::send(&process,&lease,&[0x55,0xaa,0x33,0xcc,0x0f,0xf0,0x69,0x96],false).unwrap();assert_eq!(word&0xffff_ffff,8);
  tx_running(true);model().lock().unwrap().words.insert(0x898800,2);
  let mut scratch=[0u8;64];assert_eq!(bt::recv(&process,&lease,&mut scratch),Ok(0));
  let at=model().lock().unwrap().writes.len();
  bt::send(&process,&lease,&[],true).unwrap();
  {let m=model().lock().unwrap();let w=&m.writes[at..];
   assert!(w.contains(&(0x898604,4)),"transmit cancelled");assert!(!w.contains(&(0x898604,2)),"cancel acknowledged, no abort");}
  assert_eq!(bt::line(&process,&lease,0),Ok(96));
  let word=bt::send(&process,&lease,&[0xc0],false).unwrap();assert_eq!(word&0xffff_ffff,1);
  let c=bt::recv(&process,&lease,&mut []).unwrap();assert_eq!(c>>63,0,"not poisoned");assert_eq!(c>>56&0x7f,1,"one cancelled transmit");
  model().lock().unwrap().words.insert(0x898800,0);
  // A transmit that never finishes (say CTS held during the version query):
  // a line change still refuses, so no byte is ever cut; the
  // flush (UART_SEND flush 1, as start-up and shutdown do before each power
  // byte) ends it, and the 2400 line and 0xC0 follow.
  assert_eq!(bt::line(&process,&lease,2),Ok(2));
  tx_running(true);
  let at=model().lock().unwrap().writes.len();
  assert_eq!(bt::line(&process,&lease,0),Err(Error::Busy));assert_eq!(model().lock().unwrap().writes.len(),at,"a refused line writes nothing");
  let word=bt::send(&process,&lease,&[],true).unwrap();assert_eq!(word&0xffff_ffff,0);assert_eq!(word>>32&3,3,"idle, FIFO empty after the flush");
  assert!(model().lock().unwrap().writes[at..].contains(&(0x898604,4)));
  assert_eq!(bt::line(&process,&lease,0),Ok(96));
  let word=bt::send(&process,&lease,&[0xc0],false).unwrap();assert_eq!(word&0xffff_ffff,1);
  // A flush with nothing running writes nothing; flush operand 2 is refused by the syscall, not here.
  let at=model().lock().unwrap().writes.len();
  bt::send(&process,&lease,&[],true).unwrap();assert_eq!(model().lock().unwrap().writes.len(),at);
  let c=bt::recv(&process,&lease,&mut []).unwrap();assert_eq!(c>>63,0,"not poisoned");assert_eq!(c>>56&0x7f,2,"two cancelled transmits");
  bt_writes_allowed(writes);
  assert_eq!(bt_gcc_writes().iter().filter(|w|(0x100000..0x200000).contains(&w.0)&&!(0x117754..=0x117764).contains(&w.0)).count(),2,"no other GCC write");
  // S_CMD0 only ever UART_START_READ with RFR_OPEN: at attach and after each
  // of the seven line changes that reached the engine.
  {let m=model().lock().unwrap();let starts:Vec<u32>=m.writes[writes..].iter().filter(|w|w.0==0x898630).map(|w|w.1).collect();
   assert_eq!(starts,[0x0800_0080;8]);}
  assert!(read_running());
  if case=="bt-rx-stuck"{
   // A read that ignores the cancel and the abort: UART_LINE gives up after
   // the two bounded waits, writes no line word and no second read, and the
   // port is poisoned.
   model().lock().unwrap().rx_stuck=true;
   let at=model().lock().unwrap().writes.len();
   assert_eq!(bt::line(&process,&lease,2),Err(Error::Busy));
   {let m=model().lock().unwrap();let w=&m.writes[at..];
    assert_eq!(w.iter().filter(|x|x.0==0x898634).map(|x|x.1).collect::<Vec<_>>(),[4,2]);
    assert!(w.iter().all(|x|x.0!=0x898630&&x.0!=0x89825c&&x.0!=0x8982ac),"{w:x?}");}
   let c=bt::recv(&process,&lease,&mut []).unwrap();assert_eq!(c>>63,1,"poisoned");
   let at=model().lock().unwrap().writes.len();
   assert_eq!(bt::line(&process,&lease,2),Err(Error::Busy));assert_eq!(model().lock().unwrap().writes.len(),at);
   bt_writes_allowed(writes);
  }
 }
 // USB device mode: stock-node admission, the lease, the GCC sequence on modeled
 // registers, owner-only windows and SMMU admission. No controller register.
 fn usb_case(){
  let process=Arc::new(process::Process::default());let other=Arc::new(process::Process::default());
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
  // usb-close: a normal image, with no probe guard installed; the acquisition takes its own deadline.
  hardware();if case!="usb-close"{unsafe{p::install_operation_guard_provider(provider)}.unwrap();}
  let pending=p::acquire(&process,&authority).unwrap();let lease=pending.lease();let handle=pending.handle();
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
  if case=="usb-restart"{
   // dwc3d stops; its next run presents the grant: the same lease, the power as it was, no write.
   stop(&process);
   let next=p::acquire(&other,&authority).unwrap();let again=next.lease();next.complete_after_install().unwrap();
   assert!(Arc::ptr_eq(&again,&lease));assert_eq!(model().lock().unwrap().writes.len(),count,"a lease taken over writes nothing");
   p::require_usb_owner(&other).unwrap();assert!(p::require_usb_owner(&process).is_err());
   assert!(p::authorize_mmio(&other,0x0a600000,0xd000,true).is_ok());assert!(p::authorize_mmio(&process,0x0a600000,0x1000,false).is_err());
   // A third process is refused while the new holder runs.
   let third=Arc::new(process::Process::default());assert!(matches!(p::acquire(&third,&authority),Err(Error::Busy)));
   assert!(p::require_usb_owner(&third).is_err());
  }
  if case=="usb-close"{
   // The holder closes its last handle while it runs: the lease is released, the power as it was.
   drop(handle);
   assert!(p::require_usb_owner(&process).is_err());assert!(p::authorize_mmio(&process,0x0a600000,0x1000,false).is_err());
   let next=p::acquire(&other,&authority).unwrap();assert!(Arc::ptr_eq(&next.lease(),&lease));let passed=next.handle();next.complete_after_install().unwrap();
   assert_eq!(model().lock().unwrap().writes.len(),count,"a released lease taken again writes nothing");
   p::require_usb_owner(&other).unwrap();
   // Its handle, in the driver's handoff, is authority too: a live holder keeps it, a gone one lets it pass.
   let third=Arc::new(process::Process::default());assert_eq!(p::adopt(&third,&passed),Err(Error::Busy));
   stop(&other);p::process_gone(&other);assert!(p::require_usb_owner(&other).is_err(),"released when its holder has gone");
   p::adopt(&third,&passed).unwrap();p::require_usb_owner(&third).unwrap();
   assert!(matches!(p::acquire(&Arc::new(process::Process::default()),&authority),Err(Error::Busy)));
   assert_eq!(model().lock().unwrap().writes.len(),count);
  }else{drop(handle);}
  drop(lease);
 }

 /// Touch's resources: the three ARCs, BOB and LDO28 (VRM 0x40010 and 0x40020), the five QUP buses.
 fn touch_database()->Vec<u8>{
  let arc:&[u8]=&[0,0,48,0,128,0,0,1];let bcm=|vcd:u8|->[u8;8]{[1,0,0,0,1,0,vcd,0]};
  let (cn,qup,sn)=(bcm(2),bcm(4),bcm(2));
  let groups:[(u16,&[(&str,&[u8])]);3]=[(3,&[("mx.lvl",arc),("cx.lvl",arc),("xo.lvl",arc)]),(4,&[("bobb1",&[]),("ldoa28",&[])]),
   (5,&[("CN0",&cn),("QUP0",&qup),("SN3",&sn),("SN11",&sn),("SN12",&sn)])];
  let mut bytes=vec![0;1024];bytes[..4].copy_from_slice(&1u32.to_le_bytes());bytes[4..8].copy_from_slice(&[0xdb,0x30,3,12]);let mut at=144;
  for (group,(kind,entries)) in groups.into_iter().enumerate(){
   let h=8+group*16;let auxiliary=at+entries.len()*24;
   bytes[h..h+2].copy_from_slice(&kind.to_le_bytes());bytes[h+2..h+4].copy_from_slice(&((at-144)as u16).to_le_bytes());
   bytes[h+4..h+6].copy_from_slice(&((auxiliary-144)as u16).to_le_bytes());bytes[h+6..h+8].copy_from_slice(&(entries.len()as u16).to_le_bytes());let mut next=auxiliary;
   for (i,(name,data)) in entries.iter().enumerate(){
    let p=at+i*24;bytes[p..p+name.len()].copy_from_slice(name.as_bytes());
    let address=(u32::from(kind)<<16)+(i as u32+1)*16;bytes[p+16..p+20].copy_from_slice(&address.to_le_bytes());
    bytes[p+20..p+22].copy_from_slice(&(data.len()as u16).to_le_bytes());bytes[p+22..p+24].copy_from_slice(&((next-auxiliary)as u16).to_le_bytes());
    bytes[next..next+data.len()].copy_from_slice(data);next+=data.len();
   }at=next;
  }bytes
 }
 fn touch_case(){
  let case=std::env::var("MSS_CASE").unwrap();
  let process=Arc::new(process::Process::default());let other=Arc::new(process::Process::default());
  let authority=Resource{kind:Kind::PlatformPower,base:p::TOUCH,size:1};
  assert!(matches!(p::acquire(&process,&authority),Err(Error::NotSupported)));
  let bytes=touch_database();p::register(Arc::new(memory::Memory(bytes.clone())),bytes.len()as u64,false,false).unwrap();
  let tree=fdt::Fdt::new(include_bytes!("current.dtb")).unwrap();p::register_optional_touch(&tree).unwrap();
  assert!(matches!(p::register_optional_touch(&tree),Err(Error::Busy)));
  // The wrapper's common page and the QUP clock page stay the kernel's; the engine and the pins are the driver's.
  for(base,bytes)in[(0xac0000,0x6000),(0x118000,4)]{assert!(p::kernel_mmio_owned(base,bytes));}
  for(base,bytes)in[(0xa90000,0x4000),(0x3931000,0x1000),(0x3963000,0x1000),(0x357d000,0x1000)]{assert!(!p::kernel_mmio_owned(base,bytes));}
  assert!(model().lock().unwrap().writes.is_empty());hardware();
  if case=="touch-not-cxo"{model().lock().unwrap().words.insert(0x1184d8+0x1c,1<<8);}
  // Touch never borrows the probe watchdog (the model's provider refuses profile 4): touch-no-guard runs with no
  // provider installed at all, as a normal image without the guard does.
  if case!="touch-no-guard"{unsafe{p::install_operation_guard_provider(provider)}.unwrap();}
  // No lease, no mapping of the engine, read or write: its clocks may be off.
  assert!(p::authorize_mmio(&process,0xa90000,0x4000,false).is_err());
  if case=="touch-not-cxo"{assert!(matches!(p::acquire(&process,&authority),Err(Error::NotSupported)));assert!(model().lock().unwrap().writes.is_empty());return;}
  let before=rsc_commands().len();
  let pending=p::acquire(&process,&authority).unwrap();let lease=pending.lease();pending.complete_after_install().unwrap();
  let sent=rsc_commands();
  // The ARCs and buses first (hold_controller), the analog supplies last: BOB 3.6 V AUTO on, LDO28 3.008 V HPM on.
  assert_eq!(sent[sent.len()-6..],[(0x40010,3600),(0x40018,2),(0x40014,1),(0x40020,3008),(0x40028,7),(0x40024,1)]);
  assert!(sent.len()>before+6);
  for &(a,v) in &model().lock().unwrap().writes{
   if (0x179e0000..0x179e4000).contains(&a){continue;}
   assert!(a==0x152000||a==0x15200c,"write {a:#x}={v:#x} outside GPLL0 and the QUP1/SE12 votes");
  }
  assert_eq!(model().lock().unwrap().words.get(&0x15200c).copied().unwrap_or(0)&(1<<20|1<<21|1<<26),1<<20|1<<21|1<<26);
  assert!(p::authorize_mmio(&process,0xa90000,0x4000,true).is_ok());
  assert!(p::authorize_mmio(&other,0xa90000,0x4000,false).is_err());
  let count=model().lock().unwrap().writes.len();
  let again=p::acquire(&process,&authority).unwrap();again.complete_after_install().unwrap();
  assert_eq!(model().lock().unwrap().writes.len(),count,"a second acquire by the holder writes nothing");
  assert!(matches!(p::acquire(&other,&authority),Err(Error::Busy)));
  if case=="touch-restart"{
   // qcom-touchd stops or dies; its next run presents the grant: the same lease, the power as it was, no write.
   stop(&process);
   let next=p::acquire(&other,&authority).unwrap();let taken=next.lease();next.complete_after_install().unwrap();
   assert!(Arc::ptr_eq(&taken,&lease));assert_eq!(model().lock().unwrap().writes.len(),count,"a lease taken over writes nothing");
   assert!(p::authorize_mmio(&other,0xa90000,0x4000,true).is_ok());assert!(p::authorize_mmio(&process,0xa90000,0x4000,false).is_err());
   let third=Arc::new(process::Process::default());assert!(matches!(p::acquire(&third,&authority),Err(Error::Busy)));
   // And again after that run: a service restarts as often as it is asked to.
   stop(&other);
   let after=p::acquire(&third,&authority).unwrap();after.complete_after_install().unwrap();
   assert_eq!(model().lock().unwrap().writes.len(),count);assert!(p::authorize_mmio(&third,0xa90000,0x1000,false).is_ok());
  }
  drop(lease);
 }
 /// The 6T pack gauge (profile 9) on the fajita tree with DTBO 21 applied: the SE10 controller votes and nothing else,
 /// no rail; SE10 maps only for the lease's holder; the lease passes to the next run with no write.
 fn gauge_case(){
  let case=std::env::var("MSS_CASE").unwrap();
  let process=Arc::new(process::Process::default());let other=Arc::new(process::Process::default());
  let authority=Resource{kind:Kind::PlatformPower,base:p::GAUGE,size:1};
  assert!(matches!(p::acquire(&process,&authority),Err(Error::NotSupported)));
  let bytes=touch_database();p::register(Arc::new(memory::Memory(bytes.clone())),bytes.len()as u64,false,false).unwrap();
  let tree=fdt::Fdt::new(include_bytes!("current.dtb")).unwrap();
  if case=="gauge-absent"{
   // The OnePlus 6's tree: no admitted gauge wiring, nothing registered, nothing written, no lease.
   assert!(matches!(p::register_optional_gauge(&tree),Err(Error::NotSupported)));
   assert!(!p::kernel_mmio_owned(0xac0000,0x6000));
   assert!(matches!(p::acquire(&process,&authority),Err(Error::NotSupported)));assert!(model().lock().unwrap().writes.is_empty());return;
  }
  p::register_optional_gauge(&tree).unwrap();
  assert!(matches!(p::register_optional_gauge(&tree),Err(Error::Busy)));
  for(base,bytes)in[(0xac0000,0x6000),(0x118000,4)]{assert!(p::kernel_mmio_owned(base,bytes));}
  for(base,bytes)in[(0xa88000,0x4000),(0x3937000,0x1000),(0x3938000,0x1000)]{assert!(!p::kernel_mmio_owned(base,bytes));}
  assert!(model().lock().unwrap().writes.is_empty());hardware();
  if case=="gauge-not-cxo"{model().lock().unwrap().words.insert(0x118278+0x1c,1<<8);}
  // The gauge never borrows the probe watchdog either (the model's provider refuses profile 9).
  unsafe{p::install_operation_guard_provider(provider)}.unwrap();
  assert!(p::authorize_mmio(&process,0xa88000,0x4000,false).is_err());
  if case=="gauge-not-cxo"{assert!(matches!(p::acquire(&process,&authority),Err(Error::NotSupported)));assert!(model().lock().unwrap().writes.is_empty());return;}
  let pending=p::acquire(&process,&authority).unwrap();let lease=pending.lease();pending.complete_after_install().unwrap();
  // No VRM command: the gauge is powered by the pack.
  assert!(rsc_commands().iter().all(|&(a,_)|a>>16!=4),"a rail was voted: {:x?}",rsc_commands());
  for &(a,v) in &model().lock().unwrap().writes{
   if (0x179e0000..0x179e4000).contains(&a){continue;}
   assert!(a==0x152000||a==0x15200c,"write {a:#x}={v:#x} outside GPLL0 and the QUP1/SE10 votes");
  }
  assert_eq!(model().lock().unwrap().words.get(&0x15200c).copied().unwrap_or(0)&(1<<20|1<<21|1<<24),1<<20|1<<21|1<<24);
  assert!(p::authorize_mmio(&process,0xa88000,0x4000,true).is_ok());
  assert!(p::authorize_mmio(&other,0xa88000,0x4000,false).is_err());
  let count=model().lock().unwrap().writes.len();
  let again=p::acquire(&process,&authority).unwrap();again.complete_after_install().unwrap();
  assert_eq!(model().lock().unwrap().writes.len(),count,"a second acquire by the holder writes nothing");
  assert!(matches!(p::acquire(&other,&authority),Err(Error::Busy)));
  if case=="gauge-restart"{
   stop(&process);
   let next=p::acquire(&other,&authority).unwrap();let taken=next.lease();next.complete_after_install().unwrap();
   assert!(Arc::ptr_eq(&taken,&lease));assert_eq!(model().lock().unwrap().writes.len(),count,"a lease taken over writes nothing");
   assert!(p::authorize_mmio(&other,0xa88000,0x4000,true).is_ok());assert!(p::authorize_mmio(&process,0xa88000,0x4000,false).is_err());
  }
  drop(lease);
 }
 #[test]fn actual_typed_mss_lease_owner_publication_and_stage_boundaries(){
  if std::env::var("MSS_CASE").unwrap_or_default().starts_with("gauge"){gauge_case();return;}
  if std::env::var("MSS_CASE").unwrap_or_default().starts_with("usb"){usb_case();return;}
  if std::env::var("MSS_CASE").unwrap_or_default().starts_with("touch"){touch_case();return;}
  if std::env::var("MSS_CASE").unwrap_or_default().starts_with("adsp"){adsp_case();return;}
  if matches!(std::env::var("MSS_CASE").as_deref(),Ok("bt-wifi"|"bt-alone")){bt_wifi_case();return;}
  if std::env::var("MSS_CASE").unwrap_or_default().starts_with("bt-user"){bt_user_case();return;}
  if std::env::var("MSS_CASE").unwrap_or_default().starts_with("bt"){bt_case();return;}
  let process=Arc::new(process::Process::default());let other=Arc::new(process::Process::default());let authority=Resource{kind:Kind::PlatformPower,base:p::MSS,size:1};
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
  let acquire=p::acquire(&process,&authority).unwrap();let lease=acquire.lease();let handle=acquire.handle();
  if case=="abandon" {drop(acquire);assert!(lease.verify_mss_owner(&process).is_err());let writes=model().lock().unwrap().writes.len();assert!(p::acquire(&process,&authority).is_err());assert_eq!(model().lock().unwrap().writes.len(),writes);assert_eq!(DROPS.load(core::sync::atomic::Ordering::Acquire),0);return;}
  if case=="guard-fail" {assert!(acquire.complete_after_install().is_err());assert!(lease.verify_mss_owner(&process).is_err());assert_eq!(DROPS.load(core::sync::atomic::Ordering::Acquire),0);return;}
  assert_eq!(lease.verify_mss_owner(&process),Err(Error::Busy));assert_eq!(lease.verify_mss_owner(&other),Err(Error::AccessDenied));
  acquire.complete_after_install().unwrap();lease.verify_mss_owner(&process).unwrap();assert_eq!(DROPS.load(core::sync::atomic::Ordering::Acquire),1);
  let writes=model().lock().unwrap().writes.len();let duplicate=p::acquire(&process,&authority).unwrap();duplicate.complete_after_install().unwrap();assert_eq!(model().lock().unwrap().writes.len(),writes);
  assert!(matches!(p::acquire(&other,&authority),Err(Error::Busy)));assert_eq!(model().lock().unwrap().writes.len(),writes);
  if case=="mss-holder-stopped"{
   // The modem's lease never follows the grant: TZ started the modem for its holder, so only a handoff passes it.
   stop(&process);assert!(matches!(p::acquire(&other,&authority),Err(Error::Busy)));assert_eq!(model().lock().unwrap().writes.len(),writes);
   assert!(p::mss_lease_for(&other).is_err());return;
  }
  if case=="mss-takeover"{
   // The SecureFirmware session's clock and reset steps (qcom_secure_firmware Session::power/reset) run these
   // operations for the caller, checked against the MSS lease's current holder. Run 1 opened the session and holds
   // the lease; it stops and run 2 presents the lease handle from its handoff. Run 2's step goes; run 1's is refused
   // before anything is written.
   p::mss_resources(&process,&lease).unwrap();p::mss_proxy_clocks(&process,&lease).unwrap();
   stop(&process);p::process_gone(&process);
   let writes=model().lock().unwrap().writes.len();
   assert_eq!(p::mss_reset_clocks(&process,&lease),Err(Error::AccessDenied),"the opener no longer holds the lease");
   assert_eq!(model().lock().unwrap().writes.len(),writes);
   p::adopt(&other,&handle).unwrap();
   p::mss_reset_clocks(&other,&lease).unwrap();assert!(model().lock().unwrap().writes.len()>writes,"run 2's step was carried out");
   let writes=model().lock().unwrap().writes.len();
   assert_eq!(p::mss_proxy_clocks(&process,&lease),Err(Error::AccessDenied));assert_eq!(model().lock().unwrap().writes.len(),writes);
   assert!(lease.holder().is_some_and(|h|Arc::ptr_eq(&h,&other)));return;
  }
  if case=="mss-handoff"{
   // The grant never passes the modem's lease on; its handle, in modemd's service handoff, does, once the run
   // that held it has gone. The modem stays as TZ started it: nothing is written.
   stop(&process);p::process_gone(&process);
   assert!(matches!(p::acquire(&other,&authority),Err(Error::Busy)));
   p::adopt(&other,&handle).unwrap();lease.verify_mss_owner(&other).unwrap();assert!(lease.verify_mss_owner(&process).is_err());
   let third=Arc::new(process::Process::default());assert_eq!(p::adopt(&third,&handle),Err(Error::Busy));
   // With every handle closed nothing can pass it on: the grant still can't.
   drop(handle);assert!(lease.verify_mss_owner(&other).is_err());assert!(matches!(p::acquire(&third,&authority),Err(Error::Busy)));
   assert_eq!(model().lock().unwrap().writes.len(),writes);return;
  }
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
for case in ['partial-power','abandon','guard-fail','mss-holder-stopped','mss-handoff','mss-takeover','adsp','adsp-partial-power','adsp-abandon','adsp-guard-fail','adsp-coexist','adsp-coexist-link-fail','usb','usb-restart','usb-close']:
 print('Scenario:',case,flush=True)
 subprocess.run(command,check=True,env=dict(os.environ,MSS_CASE=case))
if a.overlay_dtb:
 (out/'current.dtb').write_bytes(a.overlay_dtb.read_bytes())
 # The Bluetooth cases need the overlaid tree; without --overlay-dtb they do not run.
 for case in ['bt-user-clean','bt-user-crash','bt','bt-clock-off','bt-stopped','bt-wifi','bt-alone','bt-rx-stuck','bt-guard-busy','bt-restart','touch','touch-not-cxo','touch-restart','touch-no-guard']:
  print('Scenario:',case,flush=True)
  subprocess.run(command,check=True,env=dict(os.environ,MSS_CASE=case))
 print('Scenario: gauge-absent (OnePlus 6)',flush=True)
 subprocess.run(command,check=True,env=dict(os.environ,MSS_CASE='gauge-absent'))
 print('Scenario: usb-overlay',flush=True)
 subprocess.run(command,check=True,env=dict(os.environ,MSS_CASE='usb-overlay'))
if a.fajita_overlay_dtb:
 (out/'current.dtb').write_bytes(a.fajita_overlay_dtb.read_bytes())
 for case in ['usb-fajita','bt-user-clean','bt-user-crash']:
  print('Scenario:',case,'(fajita)',flush=True)
  subprocess.run(command,check=True,env=dict(os.environ,MSS_CASE=case))
 for case in ['gauge','gauge-not-cxo','gauge-restart']:
  print('Scenario:',case,'(fajita)',flush=True)
  subprocess.run(command,check=True,env=dict(os.environ,MSS_CASE=case))
print(json.dumps(dict(actual_source=str(a.power_source),physical_operations=0,boundaries=['modeled MMIO read/write/peer acknowledgements','modeled finite guard','modeled process identity and readonly snapshot'],actual_modules=['qcom_power','qcom_mss_power','qcom_adsp_power','qcom_aop','qcom_mss_io','qcom_usb_power','qcom_bt_uart','qcom_bt_user_uart','qcom_touch_power','qcom_gauge_power','QMP','RSC','ledger','publication']),indent=2))
