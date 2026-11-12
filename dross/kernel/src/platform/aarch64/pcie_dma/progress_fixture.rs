// SPDX-License-Identifier: GPL-2.0-or-later
//! Private full-SVC CPU qualification. All registers below are owned ordinary
//! RAM. The exact QEMU-board assertion precedes every fixture grant; this
//! feature must never occur in a physical qualification packet.
use alloc::{sync::Arc, string::String, vec::Vec};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use dross_abi::{Error, pcie_cold_deny as abi, rights};
use crate::{object::{Entry,Object}, process::Process, resource::{Kind,Resource}};
use super::{cold_control::Controller, core::{Backend,ColdContext,Engine,Register,J413}, owner::Group};
static CONTROL:spin::Once<Controller<Ram>>=spin::Once::new();
static GROUP:spin::Once<Group<Ram>>=spin::Once::new();
static FLOOR_CONTROL:spin::Once<Controller<Ram>>=spin::Once::new();
static FLOOR_GROUP:spin::Once<Group<Ram>>=spin::Once::new();
static FLOOR_RESOURCE:spin::Once<Arc<Resource>>=spin::Once::new();
static TOPOLOGY_CALLS:AtomicU64=AtomicU64::new(0);
static PASSIVE_CALLS:AtomicU64=AtomicU64::new(0);
static ENABLED:AtomicBool=AtomicBool::new(false);
static EXPECT:AtomicU64=AtomicU64::new(0);
static OBSERVED:AtomicU64=AtomicU64::new(0);
static ACTIVE:AtomicBool=AtomicBool::new(false);
static GATE:spin::Mutex<()>=spin::Mutex::new(());
static READS:AtomicU64=AtomicU64::new(0);
static STORES:AtomicU64=AtomicU64::new(0);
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
fn grant(resource:Arc<Resource>,access:u32)->Entry{Entry::with_rights(Object::Resource(resource),access)}
fn resource()->Arc<Resource>{Arc::new(Resource{kind:Kind::PcieColdDeny,base:abi::SCOPE,size:1})}
pub(crate) fn assert_qemu(tree:&fdt::Fdt<'_>){
 let root=tree.find_node("/").expect("cold CPU fixture root");
 let compatible=root.compatible().expect("cold CPU fixture compatible");
 assert!(compatible.all().any(|s|s=="linux,dummy-virt") && !compatible.all().any(|s|s.starts_with("apple,")),"cold progress fixture requires exact QEMU, refuses Apple");
 }
pub(crate) fn resources(tree:&fdt::Fdt<'_>,text:&mut String,handles:&mut Vec<Entry>){
 assert_qemu(tree);
 assert!(!ENABLED.swap(true,Ordering::AcqRel));
 let group=GROUP.call_once(||Group::new(Engine::new(Ram::new(true),J413)));
 CONTROL.call_once(||Controller::new(group));
 let floor_group=FLOOR_GROUP.call_once(||Group::new(Engine::new(Ram::new(false),J413)));
 FLOOR_CONTROL.call_once(||Controller::new(floor_group));
 let floor_resource=FLOOR_RESOURCE.call_once(resource);
 let r=resource();let(producer,consumer)=crate::ipc::ChannelEnd::pair();
 producer.write(crate::ipc::Message::new(b"DROSS_COLD_PROGRESS_CPU_FIXTURE_V1\n@factory\n@alias\n@foreign\n@write-only\n@floor-case\n".to_vec(),alloc::vec![
  grant(r.clone(),rights::READ|rights::WRITE|rights::TRANSFER),
  grant(r,rights::READ|rights::TRANSFER),grant(resource(),rights::READ|rights::TRANSFER),grant(resource(),rights::WRITE|rights::TRANSFER),
  grant(floor_resource.clone(),rights::READ|rights::WRITE|rights::TRANSFER),
 ])).unwrap_or_else(|_|panic!("cold CPU fixture descriptor"));
 text.push_str("@hardware/cold-progress-cpu\n");
 handles.push(Entry::with_rights(Object::Channel(consumer),rights::READ|rights::WAIT|rights::TRANSFER));
 crate::println!("DROSS_COLD_PROGRESS_CPU_FIXTURE_V1: QEMU RAM only");
}
fn counts()->(u64,u64,u64){(READS.load(Ordering::Acquire),STORES.load(Ordering::Acquire),CLOCKS.load(Ordering::Acquire))}
fn stall(kind:u64){
 let _gate=GATE.lock();OBSERVED.store(0,Ordering::Release);EXPECT.store(kind,Ordering::Release);ACTIVE.store(true,Ordering::Release);
 let until=crate::time::now_ns().saturating_add(500_000_000);
 for _ in 0..1_000_000{
  if OBSERVED.load(Ordering::Acquire)>0{break}
  if crate::time::now_ns()>=until{break}
  crate::sched::schedule();
 }
 ACTIVE.store(false,Ordering::Release);EXPECT.store(0,Ordering::Release);
 assert!(OBSERVED.load(Ordering::Acquire)>0,"cold CPU fixture observer failed bounded stall {kind}: queries={} logs={} svc={} clocks={} remaining={}",QUERIES.load(Ordering::Acquire),LOGS.load(Ordering::Acquire),SVC.load(Ordering::Acquire),CLOCKS.load(Ordering::Acquire),until.saturating_sub(crate::time::now_ns()));
}
fn selected(p:&Arc<Process>,h:u32)->Result<&'static Controller<Ram>,Error>{
 let floor={
  let table=p.handles.try_lock().ok_or(Error::Busy)?;
  let entry=table.get(h)?;
  matches!(&entry.object,Object::Resource(r) if FLOOR_RESOURCE.get().is_some_and(|f|Arc::ptr_eq(r,f)))
 };
 if floor{FLOOR_CONTROL.get().ok_or(Error::NotSupported)}else{CONTROL.get().ok_or(Error::NotSupported)}
}
pub(crate) fn boundary(p:&Arc<Process>,h:u32,op:u64,epoch:u64,index:u64,stage:u8,outcome:u16){if let Ok(c)=selected(p,h){c.progress_boundary(p,h,op,epoch,index,stage,outcome)}}
pub(crate) fn closed(p:&Process,h:u32,e:&Entry){for c in [CONTROL.get(),FLOOR_CONTROL.get()].into_iter().flatten(){c.handle_closed(p,h,e)}}
pub(crate) fn request(p:&Arc<Process>,h:u32,op:u64,epoch:u64,arg:u64,index:u64,floor:u64)->Result<u64,Error>{
 if !ENABLED.load(Ordering::Acquire){return Err(Error::NotSupported)}
 let c=match selected(p,h){
  Ok(c)=>c,
  Err(Error::Busy) if matches!(op,abi::PROGRESS|abi::PROGRESS_LOG)=>{
   if EXPECT.load(Ordering::Acquire)==3{OBSERVED.fetch_add(1,Ordering::Release);}
   return Err(Error::Busy)
  },
  Err(error)=>return Err(error),
 };
 if matches!(op,0x100..=0x102){
  if epoch!=1||arg!=0||index!=0||floor!=0{return Err(Error::InvalidArgs)}
  c.request(p,h,abi::PROGRESS,1,0,0,0)?;
  if op==0x100{let _handles=p.handles.lock();stall(3);return Ok(1)}
  if op==0x101{return crate::log_ring::cold_progress_fixture_held(||{stall(4);Ok(1)})}
  assert!(TLS_IN.load(Ordering::Acquire)>0 && SVC.load(Ordering::Acquire)>0 && COMPLETE.load(Ordering::Acquire)>0 && TLS_OUT.load(Ordering::Acquire)>0);
  assert!(QUERIES.load(Ordering::Acquire)>0 && LOGS.load(Ordering::Acquire)>0);
  let mut cursor=0;let mut retained=0;
  while let Some(record)=crate::log_ring::read_record(&mut cursor){
   if record.windows(b"apple-pcie-cold-progress: user=0x".len()).any(|w|w==b"apple-pcie-cold-progress: user=0x") && record.windows(b" kernel=0x".len()).any(|w|w==b" kernel=0x"){retained+=1;}
  }
  assert!(retained>=4,"missing cached native progress records");
  assert_eq!(TOPOLOGY_CALLS.load(Ordering::Acquire),1,"Topology callback replay");
  assert_eq!(PASSIVE_CALLS.load(Ordering::Acquire),0,"unexpected Passive1 callback");
  assert!(FLOOR_GROUP.get().unwrap().report(|trace|trace.first.is_some_and(|refusal|refusal.rule==super::trace::Rule::Clock)),"floor case did not retain first Clock refusal");
  crate::println!("COLD FULL SVC: independent floor case retained first Clock refusal PASS");
  crate::println!("COLD FULL SVC: TOPOLOGY callback=1 PASSIVE1=0 no core stores PASS");
  crate::println!("COLD FULL SVC: native kmsg pair readback={} PASS",retained);
  crate::println!("COLD FULL SVC: TLS-in={} dispatch={} completion={} TLS-out={} queries={} ring={} PASS",TLS_IN.load(Ordering::Acquire),SVC.load(Ordering::Acquire),COMPLETE.load(Ordering::Acquire),TLS_OUT.load(Ordering::Acquire),QUERIES.load(Ordering::Acquire),LOGS.load(Ordering::Acquire));
  return Ok(1)
 }
 if op==abi::CHECK{EXPECT.store(2,Ordering::Release)}
 let before=counts();let active=ACTIVE.load(Ordering::Acquire);
 let result=c.request(p,h,op,epoch,arg,index,floor);
 if op==abi::PROGRESS||op==abi::PROGRESS_LOG{
  QUERIES.fetch_add(1,Ordering::Relaxed);
  if active{assert_eq!(counts(),before,"cached progress changed RAM backend state")}
  if result==Err(Error::Busy) && EXPECT.load(Ordering::Acquire)==3{OBSERVED.fetch_add(1,Ordering::Release);}
  if op==abi::PROGRESS_LOG{
   let word=result?;
   if !crate::log_ring::cold_progress(arg,word){
    if EXPECT.load(Ordering::Acquire)==4{OBSERVED.fetch_add(1,Ordering::Release);}
    return Err(Error::Busy)
   }
   LOGS.fetch_add(1,Ordering::Relaxed);
   let kind=EXPECT.load(Ordering::Acquire);
   let stage=word as u8;let opcode=(word>>8)as u8;
   if (kind==1 && stage==abi::PROGRESS_CLAIM_ENTRY && opcode==abi::BEGIN as u8)
      ||(kind==2 && stage==abi::PROGRESS_CONTROLLER_ENTRY && opcode==abi::CHECK as u8)
      ||(kind==5 && stage==abi::PROGRESS_CONTROLLER_ENTRY && opcode==abi::TOPOLOGY as u8){OBSERVED.fetch_add(1,Ordering::Release);}
  }
 }
 result
}
struct Ram{observe:bool,config:[Vec<u32>;3],dart:Vec<u32>,port:Vec<u32>}
impl Ram{
 fn new(observe:bool)->Self{
  let mut config=[alloc::vec![0;1024],alloc::vec![0;1024],alloc::vec![0;1024]];
  for(i,(id,command))in[(0x100c106b,2),(0x443314e4,2),(0x5f7114e4,0)].into_iter().enumerate(){
   let w=&mut config[i];w[0]=id;w[1]=command|0x10<<16;w[13]=0x40;w[0x40/4]=if i==0{0x00420010}else{0x00020010};
  }
  config[0][3]=1<<16;config[0][6]=0x10100;config[0][8]=0xc100c000;config[0][9]=0x1fff1;
  config[1][3]=1<<23;config[1][4..8].copy_from_slice(&[0xc1000004,0,0xc0000004,0]);
  let mut dart=alloc::vec![0;4096];dart[..4].copy_from_slice(&J413.params);dart[0x1000/4..0x1040/4].fill(1);
  dart[0x80/4]=0x30b;dart[0x100/4]=0xf00000;dart[0x170/4]=0x1dfff677;
  let mut port=alloc::vec![0;1024];for(o,v)in[(0x800,1),(0x804,1),(0x814,1),(0x208,1),(0x86c,1),(0x870,2)]{port[o/4]=v}
  Self{observe,config,dart,port}
 }
}
impl Backend for Ram{
 type Memory=();type Table=();type Charge=();
 fn now(&mut self)->u64{if self.observe && EXPECT.compare_exchange(2,0,Ordering::AcqRel,Ordering::Acquire).is_ok(){stall(2)}CLOCKS.fetch_add(1,Ordering::Relaxed);crate::time::now_ns()}
 fn read(&mut self,r:Register)->Result<u32,Error>{
  READS.fetch_add(1,Ordering::Relaxed);
  Ok(match r{Register::Power(_)=>255,Register::Port(o)=>self.port[o as usize/4],Register::Dart(o)=>self.dart[o as usize/4],Register::Config(r,o)=>match r{0=>self.config[0][o as usize/4],0x100=>self.config[1][o as usize/4],0x101=>self.config[2][o as usize/4],_=>u32::MAX}})
 }
 fn store(&mut self,_:Register,_:u32)->Result<(),Error>{panic!("legacy store in cold CPU fixture")}
 fn cold_prepare(&mut self,_:&ColdContext,floor:u64)->Result<u64,Error>{if self.observe{stall(1)}Ok(floor.max(crate::time::now_ns()))}
 fn cold_store(&mut self,_:&ColdContext,r:Register,v:u32,floor:u64)->Result<u64,Error>{let Register::Dart(o)=r else{panic!("non-DART RAM store")};self.dart[o as usize/4]=v;STORES.fetch_add(1,Ordering::Relaxed);Ok(floor)}
 fn cold_finish(&mut self,_:&ColdContext,floor:u64)->Result<u64,Error>{Ok(floor)}
 fn cold_topology(&mut self,context:&ColdContext,floor:u64)->Result<(super::cold_boundary::TopologyEvidence,u64),Error>{
  use super::cold_topology as topology;
  TOPOLOGY_CALLS.fetch_add(1,Ordering::Relaxed);
  if self.observe{stall(5)}
  let now=crate::time::now_ns();if now<floor||now>=context.deadline(){return Err(Error::TimedOut)}
  let mut raw=Vec::new();raw.try_reserve_exact(topology::MAX_WORDS).map_err(|_|Error::NoMemory)?;
  let qualified=topology::scan(topology::CHIP,|index|{
   let word=EROM_WORDS.get(index).copied().ok_or(topology::Kind::Truncated)?;
   READS.fetch_add(1,Ordering::Relaxed);raw.push(word);Ok(word)
  }).map_err(|_|Error::NotSupported)?;
  let mut audit=Vec::new();audit.try_reserve_exact(topology::MAX_WORDS).map_err(|_|Error::NoMemory)?;
  let reread=topology::scan(topology::CHIP,|index|{
   let word=EROM_WORDS.get(index).copied().ok_or(topology::Kind::Truncated)?;
   READS.fetch_add(1,Ordering::Relaxed);audit.push(word);Ok(word)
  }).map_err(|_|Error::NotSupported)?;
  if qualified!=reread||qualified.words!=EROM_WORDS.len()||!qualified.reread_matches(topology::CHIP,&raw,&audit){return Err(Error::Busy)}
  // Cached wrapper values are ordinary RAM observations. No native BAR guard
  // or endpoint-local core store is simulated by this integration callback.
  READS.fetch_add(8,Ordering::Relaxed);
  let evidence=super::cold_boundary::TopologyEvidence{chip:topology::CHIP,pointer:0x18105000,raw,audit,qualified:Some(qualified),wrappers:[(0x21,0),(0,0),(0,0),(0,0)],wrapper_valid:0xff,complete:true,sample:None};
  let watermark=crate::time::now_ns();if watermark<now||watermark>=context.deadline(){return Err(Error::TimedOut)}
  Ok((evidence,watermark))
 }
 fn cold_passive1(&mut self,_:&ColdContext,_:u64)->Result<(super::cold_boundary::PassiveEvidence,u64),Error>{PASSIVE_CALLS.fetch_add(1,Ordering::Relaxed);panic!("Passive1 is outside Topology-only CPU qualification")}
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
