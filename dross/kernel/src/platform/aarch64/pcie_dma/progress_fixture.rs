// SPDX-License-Identifier: GPL-2.0-or-later
//! Private full-SVC CPU qualification. Every register, wrapper and checked
//! clock is ordinary RAM. No physical packet may include this feature.
use alloc::{boxed::Box, sync::Arc, string::String, vec::Vec};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use dross_abi::{Error, pcie_cold_deny as abi, rights};
use crate::{object::{Entry,Object}, process::Process, resource::{Kind,Resource}};
use super::{cold_control::Controller, core::{Backend,ColdContext,Engine,Register,J413}, owner::{Boundary,Group}, cold_boundary::{self as native,Io,Page}, cold_passive::{Core,Write}};
static CASES:spin::Once<Vec<Case>>=spin::Once::new();
static TOPOLOGY_CALLS:AtomicU64=AtomicU64::new(0);
static PASSIVE_CALLS:AtomicU64=AtomicU64::new(0);
static ENABLED:AtomicBool=AtomicBool::new(false);
static EXPECT:AtomicU64=AtomicU64::new(0);
static OBSERVED:AtomicU64=AtomicU64::new(0);
static ACTIVE:AtomicBool=AtomicBool::new(false);
static GATE:spin::Mutex<()>=spin::Mutex::new(());
static READS:AtomicU64=AtomicU64::new(0);
static STORES:AtomicU64=AtomicU64::new(0);
static CORE_STORES:AtomicU64=AtomicU64::new(0);
static CLOCKS:AtomicU64=AtomicU64::new(0);
static QUERIES:AtomicU64=AtomicU64::new(0);
static LOGS:AtomicU64=AtomicU64::new(0);
static TLS_IN:AtomicU64=AtomicU64::new(0);
static SVC:AtomicU64=AtomicU64::new(0);
static COMPLETE:AtomicU64=AtomicU64::new(0);
static TLS_OUT:AtomicU64=AtomicU64::new(0);
pub(crate) fn tls_in(){TLS_IN.fetch_add(1,Ordering::Relaxed);}
pub(crate) fn svc(){SVC.fetch_add(1,Ordering::Relaxed);}
pub(crate) fn complete(){COMPLETE.fetch_add(1,Ordering::Relaxed);}
pub(crate) fn tls_out(){TLS_OUT.fetch_add(1,Ordering::Relaxed);}
#[derive(Clone,Copy,PartialEq,Eq)]enum Mode{Reset,Floor,Live,OperationFailure,ClockFailure}
struct Case{resource:Arc<Resource>,control:Controller<Ram>,group:&'static Group<Ram>,native:&'static native::Controller<RamIo>,device:Arc<spin::Mutex<Device>>}
impl Case{
 fn new(mode:Mode,observe:bool)->Self{
  let device=Arc::new(spin::Mutex::new(Device::new(mode)));
  let scope=Box::leak(Box::new(crate::board::aic_bindings::Scope::new(super::core::SCOPE,1)));
  let native=Box::leak(Box::new(native::Controller::new(RamIo{device:device.clone()},scope)));
  let boundary=Box::leak(Box::new(Adapter{native}));
  let group=Box::leak(Box::new(Group::with_boundary(Engine::new(Ram{observe,native,device:device.clone()},J413),boundary)));
  Self{resource:resource(),control:Controller::new(group),group,native,device}
 }
}
struct Adapter{native:&'static native::Controller<RamIo>}
impl Boundary for Adapter{
 fn cold_supported(&self)->bool{true}
 fn available(&self)->bool{!self.native.closed()}
 fn closed(&self){panic!("legacy closure in CPU cold fixture")}
 fn faulted(&self,_:u32){panic!("legacy fault in CPU cold fixture")}
 fn qualified(&self)->Result<(),Error>{panic!("legacy DMA qualification")}
 fn cold_closed(&self){self.native.close()}
 fn cold_passive_word(&self,index:u64)->Result<u64,Error>{self.native.passive_word(index)}
 fn cold_topology_word(&self,index:u64)->Result<u64,Error>{self.native.topology_word(index)}
 fn cold_evidence(&self,index:u64)->Result<u64,Error>{self.native.cached_fault_word(index)}
}
fn grant(resource:Arc<Resource>,access:u32)->Entry{Entry::with_rights(Object::Resource(resource),access)}
fn resource()->Arc<Resource>{Arc::new(Resource{kind:Kind::PcieColdDeny,base:abi::SCOPE,size:1})}
pub(crate) fn assert_qemu(tree:&fdt::Fdt<'_>){
 let root=tree.find_node("/").expect("cold CPU fixture root");let compatible=root.compatible().expect("cold CPU fixture compatible");
 assert!(compatible.all().any(|s|s=="linux,dummy-virt")&&!compatible.all().any(|s|s.starts_with("apple,")),"cold progress fixture requires exact QEMU, refuses Apple");
}
pub(crate) fn resources(tree:&fdt::Fdt<'_>,text:&mut String,handles:&mut Vec<Entry>){
 assert_qemu(tree);assert!(!ENABLED.swap(true,Ordering::AcqRel));
 let cases=CASES.call_once(||alloc::vec![Case::new(Mode::Reset,true),Case::new(Mode::Floor,false),Case::new(Mode::Live,false),Case::new(Mode::OperationFailure,false),Case::new(Mode::ClockFailure,false),Case::new(Mode::Reset,false)]);
 let(producer,consumer)=crate::ipc::ChannelEnd::pair();
 producer.write(crate::ipc::Message::new(b"DROSS_COLD_PROGRESS_CPU_FIXTURE_V1\n@factory\n@alias\n@foreign\n@write-only\n@floor-case\n@live-case\n@operation-failure\n@clock-failure\n@exit-case\n".to_vec(),alloc::vec![
  grant(cases[0].resource.clone(),rights::READ|rights::WRITE|rights::TRANSFER),grant(cases[0].resource.clone(),rights::READ|rights::TRANSFER),grant(resource(),rights::READ|rights::TRANSFER),grant(resource(),rights::WRITE|rights::TRANSFER),
  grant(cases[1].resource.clone(),rights::READ|rights::WRITE|rights::TRANSFER),grant(cases[2].resource.clone(),rights::READ|rights::WRITE|rights::TRANSFER),grant(cases[3].resource.clone(),rights::READ|rights::WRITE|rights::TRANSFER),grant(cases[4].resource.clone(),rights::READ|rights::WRITE|rights::TRANSFER),
  grant(cases[5].resource.clone(),rights::READ|rights::WRITE|rights::TRANSFER),
 ])).unwrap_or_else(|_|panic!("cold CPU fixture descriptor"));
 text.push_str("@hardware/cold-progress-cpu\n");handles.push(Entry::with_rights(Object::Channel(consumer),rights::READ|rights::WAIT|rights::TRANSFER));
 crate::println!("DROSS_COLD_PROGRESS_CPU_FIXTURE_V1: QEMU RAM only");
}
fn counts()->(u64,u64,u64,u64){(READS.load(Ordering::Acquire),STORES.load(Ordering::Acquire),CLOCKS.load(Ordering::Acquire),CORE_STORES.load(Ordering::Acquire))}
fn stall(kind:u64){
 let _gate=GATE.lock();OBSERVED.store(0,Ordering::Release);EXPECT.store(kind,Ordering::Release);ACTIVE.store(true,Ordering::Release);
 let until=crate::time::now_ns().saturating_add(500_000_000);
 for _ in 0..1_000_000{if OBSERVED.load(Ordering::Acquire)>0||crate::time::now_ns()>=until{break}crate::sched::schedule();}
 ACTIVE.store(false,Ordering::Release);EXPECT.store(0,Ordering::Release);
 assert!(OBSERVED.load(Ordering::Acquire)>0,"cold CPU observer missed bounded stall {kind}: queries={} logs={}",QUERIES.load(Ordering::Acquire),LOGS.load(Ordering::Acquire));
}
fn selected(p:&Arc<Process>,h:u32)->Result<&'static Case,Error>{
 let cases=CASES.get().ok_or(Error::NotSupported)?;let table=p.handles.try_lock().ok_or(Error::Busy)?;let entry=table.get(h)?;
 Ok(cases.iter().find(|case|matches!(&entry.object,Object::Resource(r) if Arc::ptr_eq(r,&case.resource))).unwrap_or(&cases[0]))
}
pub(crate) fn boundary(p:&Arc<Process>,h:u32,op:u64,epoch:u64,index:u64,stage:u8,outcome:u16){if let Ok(case)=selected(p,h){case.control.progress_boundary(p,h,op,epoch,index,stage,outcome)}}
pub(crate) fn closed(p:&Process,h:u32,e:&Entry){if let Some(cases)=CASES.get(){for case in cases{case.control.handle_closed(p,h,e)}}}
pub(super) fn process_dying(p: &Process) {
 if let Some(cases) = CASES.get() {
  for case in cases {
   case.group.process_dying(p);
  }
 }
}
fn expected(live:bool)->Vec<(Core,Write,u32)>{
 let mut out=alloc::vec![(Core::Cr4,Write::PreReset,0x23),(Core::Cr4,Write::AssertReset,1),(Core::Cr4,Write::InReset,0x23),(Core::Cr4,Write::ReleaseReset,0),(Core::Cr4,Write::FinalIoctl,0x21)];
 for core in [Core::D11_0,Core::D11_1,Core::D11_2]{if live{out.extend([(core,Write::PreReset,0xf),(core,Write::AssertReset,1)]);}out.push((core,Write::InReset,7));}out
}
fn report(){
 let cases=CASES.get().unwrap();assert_eq!(TOPOLOGY_CALLS.load(Ordering::Acquire),4);assert_eq!(PASSIVE_CALLS.load(Ordering::Acquire),4);
 for (index,stores) in [(0,8),(2,14)]{
  let case=&cases[index];assert_eq!(case.native.passive_word(0),Ok(1));assert_eq!(case.native.passive_word(3),Ok(stores));
  let data=case.device.lock();assert_eq!(data.wrappers,[(0x21,0),(7,1),(7,1),(7,1)]);assert_eq!(data.writes,expected(index==2));
 }
 for (index,stores) in [(3,3usize),(4,1usize)]{
  let case=&cases[index];assert_eq!(case.native.passive_word(0),Ok(0));assert_eq!(case.native.passive_word(3),Ok(stores as u64));assert_eq!(case.native.passive_word(6),Ok(Error::TimedOut as i64 as u64));
  let data=case.device.lock();assert_eq!(data.writes.as_slice(),&expected(false)[..stores]);assert_eq!(data.wrappers[0],if index==3{(0x23,1)}else{(0x23,0)});assert_eq!(&data.wrappers[1..],&[(7,1);3]);assert_eq!(data.clock_faults,usize::from(index==4));
 }
 assert!(cases[2].native.closed(), "exact close did not seal the cold owner");
 assert!(cases[5].native.closed(), "final thread exit did not seal the cold owner");
 crate::println!("COLD FULL SVC: exact close and final thread exit sealed cold custody PASS");
 assert!(cases[1].group.report(|trace|trace.first.is_some_and(|refusal|refusal.rule==super::trace::Rule::Clock)));
 crate::println!("COLD FULL SVC: exact CR4 assert/release despite final entry; all three D11 reset/live branches PASS");
 crate::println!("COLD FULL SVC: partial operation/clock failures retain typed attempts, no later actions or rollback PASS");
 crate::println!("COLD FULL SVC: TOPOLOGY callbacks=4 PASSIVE1 callbacks=4 no callback replay PASS");
}
pub(crate) fn request(p:&Arc<Process>,h:u32,op:u64,epoch:u64,arg:u64,index:u64,floor:u64)->Result<u64,Error>{
 if !ENABLED.load(Ordering::Acquire){return Err(Error::NotSupported)}
 let case=match selected(p,h){Ok(case)=>case,Err(Error::Busy) if matches!(op,abi::PROGRESS|abi::PROGRESS_LOG)=>{if EXPECT.load(Ordering::Acquire)==3{OBSERVED.fetch_add(1,Ordering::Release);}return Err(Error::Busy)},Err(e)=>return Err(e)};let c=&case.control;
 if matches!(op,0x100..=0x102){
  if epoch!=1||arg!=0||index!=0||floor!=0{return Err(Error::InvalidArgs)}c.request(p,h,abi::PROGRESS,1,0,0,0)?;
  if op==0x100{let _handles=p.handles.lock();stall(3);return Ok(1)}
  if op==0x101{return crate::log_ring::cold_progress_fixture_held(||{stall(4);Ok(1)})}
  assert!(TLS_IN.load(Ordering::Acquire)>0&&SVC.load(Ordering::Acquire)>0&&COMPLETE.load(Ordering::Acquire)>0&&TLS_OUT.load(Ordering::Acquire)>0);
  let mut cursor = 0;
  let mut retained = 0;
  while let Ok(bytes) = crate::log_ring::read_record(
      &mut cursor, crate::log_ring::Format::Native, dross_abi::log_record::MAX_RECORD_BYTES,
  ) {
      let Some(record) = dross_abi::log_record::Record::decode(&bytes) else { break };
      let text = record.text;
      if text.windows(b"apple-pcie-cold-progress: user=0x".len()).any(|w| w == b"apple-pcie-cold-progress: user=0x")
          && text.windows(b" kernel=0x".len()).any(|w| w == b" kernel=0x")
      {
          retained += 1;
      }
  }
  assert!(retained>=5);report();
  crate::println!("COLD FULL SVC: native kmsg pair readback={} PASS",retained);
  crate::println!("COLD FULL SVC: TLS-in={} dispatch={} completion={} TLS-out={} queries={} ring={} PASS",TLS_IN.load(Ordering::Acquire),SVC.load(Ordering::Acquire),COMPLETE.load(Ordering::Acquire),TLS_OUT.load(Ordering::Acquire),QUERIES.load(Ordering::Acquire),LOGS.load(Ordering::Acquire));return Ok(1)
 }
 if op==abi::CHECK{EXPECT.store(2,Ordering::Release)}let before=counts();let active=ACTIVE.load(Ordering::Acquire);let result=c.request(p,h,op,epoch,arg,index,floor);
 if op==abi::PROGRESS||op==abi::PROGRESS_LOG{
  QUERIES.fetch_add(1,Ordering::Relaxed);if active{assert_eq!(counts(),before,"cached progress changed RAM backend state")}
  if result==Err(Error::Busy)&&EXPECT.load(Ordering::Acquire)==3{OBSERVED.fetch_add(1,Ordering::Release);}
  if op==abi::PROGRESS_LOG{let word=result?;if !crate::log_ring::cold_progress(arg,word){if EXPECT.load(Ordering::Acquire)==4{OBSERVED.fetch_add(1,Ordering::Release);}return Err(Error::Busy)}LOGS.fetch_add(1,Ordering::Relaxed);
   let kind=EXPECT.load(Ordering::Acquire);let stage=word as u8;let opcode=(word>>8)as u8;
   if(kind==1&&stage==abi::PROGRESS_CLAIM_ENTRY&&opcode==abi::BEGIN as u8)||(stage==abi::PROGRESS_CONTROLLER_ENTRY&&((kind==2&&opcode==abi::CHECK as u8)||(kind==5&&opcode==abi::TOPOLOGY as u8)||(kind==6&&opcode==abi::PASSIVE1 as u8))){OBSERVED.fetch_add(1,Ordering::Release);}
  }
 }result
}
struct Device{mode:Mode,config:[Vec<u32>;3],dart:Vec<u32>,port:Vec<u32>,wrappers:[(u32,u32);4],writes:Vec<(Core,Write,u32)>,clock:u64,clock_started:bool,clock_faults:usize}
impl Device{
 fn new(mode:Mode)->Self{
  let mut config=[alloc::vec![0;1024],alloc::vec![0;1024],alloc::vec![0;1024]];for(i,(id,command))in[(0x100c106b,2),(0x443314e4,2),(0x5f7114e4,0)].into_iter().enumerate(){let w=&mut config[i];w[0]=id;w[1]=command|0x10<<16;w[13]=0x40;w[0x40/4]=if i==0{0x00420010}else{0x00020010};}
  config[0][3]=1<<16;config[0][6]=0x10100;config[0][8]=0xc100c000;config[0][9]=0x1fff1;config[1][3]=1<<23;config[1][4..8].copy_from_slice(&[0xc1000004,0,0xc0000004,0]);
  let mut dart=alloc::vec![0;4096];dart[..4].copy_from_slice(&J413.params);dart[0x1000/4..0x1040/4].fill(1);dart[0x80/4]=0x30b;dart[0x100/4]=0xf00000;dart[0x170/4]=0x1dfff677;
  let mut port=alloc::vec![0;1024];for(o,v)in[(0x800,1),(0x804,1),(0x814,1),(0x208,1),(0x86c,1),(0x870,2)]{port[o/4]=v}
  let mut writes=Vec::new();writes.reserve_exact(64);Self{mode,config,dart,port,wrappers:if mode==Mode::Live{[(0x21,0),(0,0),(0,0),(0,0)]}else{[(0x21,0),(7,1),(7,1),(7,1)]},writes,clock:0,clock_started:false,clock_faults:0}
 }
 fn sync(&mut self){self.clock=self.clock.max(crate::time::now_ns());self.clock_started=true;}
 fn now(&mut self)->u64{CLOCKS.fetch_add(1,Ordering::Relaxed);if !self.clock_started{self.sync()}self.clock+=100;self.clock}
 fn read(&mut self,r:Register)->u32{READS.fetch_add(1,Ordering::Relaxed);match r{Register::Power(_)=>255,Register::Port(o)=>self.port[o as usize/4],Register::Dart(o)=>self.dart[o as usize/4],Register::Config(r,o)=>match r{0=>self.config[0][o as usize/4],0x100=>self.config[1][o as usize/4],0x101=>self.config[2][o as usize/4],_=>u32::MAX}}}
}
struct RamIo{device:Arc<spin::Mutex<Device>>}
impl Io for RamIo{
 fn now(&mut self)->u64{let mut d=self.device.lock();if d.mode==Mode::ClockFailure&&d.writes.len()==1&&d.clock_faults==0{d.clock_faults+=1;return 0}d.now()}
 fn pending(&mut self)->Option<u32>{None}
 fn read(&mut self,r:Register)->Result<u32,Error>{Ok(self.device.lock().read(r))}
 fn store(&mut self,offset:u16,value:u32)->Result<(),Error>{let mut d=self.device.lock();d.dart[offset as usize/4]=value;STORES.fetch_add(1,Ordering::Relaxed);Ok(())}
 fn topology_select(&mut self,page:Page)->Result<(),Error>{self.device.lock().config[1][0x80/4]=page.address();Ok(())}
 fn topology_read(&mut self,read:native::TopologyRead)->Result<u32,Error>{
  READS.fetch_add(1,Ordering::Relaxed);let d=self.device.lock();Ok(match(read.page(),read.offset()){
   (Page::Chip,0)=>super::cold_topology::CHIP,(Page::Chip,0xfc)=>Page::Erom.address(),(Page::Erom,offset)=>*EROM_WORDS.get(offset as usize/4).ok_or(Error::OutOfRange)?,
   (page,offset@ (0x408|0x800))=>{let i=match page{Page::Cr4=>0,Page::D11_0=>1,Page::D11_1=>2,Page::D11_2=>3,_=>return Err(Error::InvalidArgs)};if offset==0x408{d.wrappers[i].0}else{d.wrappers[i].1}},_=>return Err(Error::InvalidArgs),
  })
 }
 fn passive_store(&mut self,store:native::PassiveStore)->Result<(),Error>{
  assert!(store.valid());let mut d=self.device.lock();assert!(d.writes.len()<64);let core=store.core();let write=store.write();let value=store.value();
  assert_eq!(write.value(core,0x20),Some(value));d.writes.push((core,write,value));CORE_STORES.fetch_add(1,Ordering::Relaxed);let wrapper=&mut d.wrappers[core.index()];match store.offset(){0x408=>wrapper.0=value,0x800=>wrapper.1=value,_=>return Err(Error::AccessDenied)}
  if d.mode==Mode::OperationFailure&&d.writes.len()==3{return Err(Error::TimedOut)}Ok(())
 }
}
struct Ram{observe:bool,native:&'static native::Controller<RamIo>,device:Arc<spin::Mutex<Device>>}
impl Backend for Ram{
 type Memory=();type Table=();type Charge=();
 fn now(&mut self)->u64{if self.observe&&EXPECT.compare_exchange(2,0,Ordering::AcqRel,Ordering::Acquire).is_ok(){stall(2)}self.device.lock().now()}
 fn read(&mut self,r:Register)->Result<u32,Error>{Ok(self.device.lock().read(r))}
 fn store(&mut self,_:Register,_:u32)->Result<(),Error>{panic!("legacy store in cold CPU fixture")}
 fn cold_prepare(&mut self,c:&ColdContext,floor:u64)->Result<u64,Error>{if self.observe{stall(1)}self.device.lock().sync();let p=crate::sched::try_current_process().ok_or(Error::AccessDenied)?;self.native.prepare(&p,c,floor)}
 fn cold_store(&mut self,c:&ColdContext,r:Register,v:u32,floor:u64)->Result<u64,Error>{self.native.commit(c,r,v,floor)}
 fn cold_finish(&mut self,c:&ColdContext,floor:u64)->Result<u64,Error>{self.native.finish(c,floor)}
 fn cold_topology(&mut self,c:&ColdContext,floor:u64)->Result<(native::TopologyEvidence,u64),Error>{TOPOLOGY_CALLS.fetch_add(1,Ordering::Relaxed);if self.observe{stall(5)}self.device.lock().sync();self.native.topology(c,floor)}
 fn cold_passive1(&mut self,c:&ColdContext,floor:u64)->Result<(native::PassiveEvidence,u64),Error>{PASSIVE_CALLS.fetch_add(1,Ordering::Relaxed);if self.observe{stall(6)}self.device.lock().sync();self.native.passive1(c,floor)}
 fn cold_blocked(&self)->bool{self.native.blocked()}
 fn metadata(&mut self,_:u64)->Result<(),Error>{Ok(())}
 fn table(&mut self,_:usize,_:u64)->Result<(),Error>{panic!("no DMA table in cold CPU fixture")}
 fn table_index(_: &())->usize{0}fn table_physical(_: &())->u64{0}fn pte(&mut self,_:&(),_:usize,_:u64){panic!("no PTE in cold CPU fixture")}
 fn barrier(&mut self){}fn contiguous(_:&(),_:u64,_:u64)->Option<u64>{None}
}
// Complete public captured EROM from cold_topology's source-coupled fixture.
// Private CPU data only; this copy keeps normal kernel compiler inputs fixed.
const EROM_WORDS: &[u32] = &[
        0x4bf80001, 0x45084411, 0x00000003, 0x18000005, 0x1c000135, 0x04000000, 0x181000c5,
        0x18103185, 0x4bf83c01, 0x47084411, 0x00000103, 0x18001005, 0x18002005, 0x18003005,
        0x08000135, 0x08000000, 0x0000013d, 0x80000000, 0x00000008, 0x80000000, 0x181010c5,
        0x18102185, 0x4bf83e01, 0x12084411, 0x00000203, 0x18030005, 0x18034025, 0x00000135,
        0x0059b000, 0x00740135, 0x001f9000, 0x181300c5, 0x1813c185, 0x4bf81201, 0x5508c431,
        0x00000303, 0x00000413, 0x00000523, 0x18031005, 0xe8800135, 0x00800000, 0x181310c5,
        0x181341c5, 0x181352c5, 0x18136185, 0x4bf81201, 0x5508c431, 0x00000603, 0x00000713,
        0x00000823, 0x18032005, 0xe8000135, 0x00800000, 0x181320c5, 0x181371c5, 0x181382c5,
        0x18139185, 0x4bf81201, 0x55084411, 0x00000903, 0x18033005, 0xe9000135, 0x00800000,
        0x181330c5, 0x1813a185, 0x4bf85701, 0x02084211, 0x00000a03, 0x19000035, 0x01000000,
        0x181080c5, 0x18109085, 0x4bf85501, 0x03000201, 0x18004005, 0x4bf85501, 0x03000201,
        0x18005005, 0x4bf85c01, 0x00000201, 0x18006005, 0x4bf84101, 0x09000201, 0x18007005,
        0x4bf84001, 0x13000201, 0x18010015, 0x4bf82701, 0x27000201, 0x18012005, 0x4bf84101,
        0x09000201, 0x18013005, 0x4bf84101, 0x09000201, 0x18014005, 0x4bf84a01, 0x0c000201,
        0x18015005, 0x18016005, 0x18017005, 0x1801c005, 0x4bf84a01, 0x0e000201, 0x18018005,
        0x1801d005, 0x4bf84a01, 0x0d000201, 0x18019005, 0x1801a005, 0x1801b005, 0x1801e005,
        0x4bf84101, 0x09000201, 0x1801f005, 0x4bf84101, 0x09000201, 0x18020005, 0x43b13501,
        0x00080201, 0x18000075, 0x00006000, 0x18106085, 0x43b13501, 0x00080201, 0x18010075,
        0x00010000, 0x18020055, 0x18107085, 0x43b13501, 0x00080201, 0x18030075, 0x00008000,
        0x1813d085, 0x43b36601, 0x00000201, 0x18105005, 0x43b36601, 0x00000201, 0x18140005,
        0x43b30101, 0x00000201, 0x18200035, 0x00100000, 0x43b30101, 0x00000201, 0x18300035,
        0x00100000, 0x43b03101, 0x00080011, 0x00000b03, 0x1810a085, 0x43b03101, 0x00084011,
        0x00000c03, 0x1810b0c5, 0x1813e085, 0x43b03101, 0x00084011, 0x00000d03, 0x1810c0c5,
        0x1813f085, 0x43bfff01, 0x00080201, 0x0059b035, 0x001a5000, 0x00939035, 0x076c7000,
        0x10000035, 0x08000000, 0x18008035, 0x00008000, 0x18021035, 0x0000f000, 0x18038035,
        0x000c8000, 0x1810d035, 0x00023000, 0x18141035, 0x000bf000, 0x18400035, 0x00c00000,
        0x1a000035, 0x02000000, 0x20000035, 0xc8000000, 0xe9800035, 0x16800000, 0x18104085,
        0x0000000f,
    ];
