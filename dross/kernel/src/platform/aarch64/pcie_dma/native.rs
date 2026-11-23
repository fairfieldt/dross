// SPDX-License-Identifier: GPL-2.0-or-later
//! Fixed J413 one-use initial-boot owner. It never exports DART/IRQ views.
use alloc::sync::Arc;
use core::arch::asm;
use spin::Once;
use dross_abi::{Error, io};
use crate::{account, mem, memory::Memory, process::Process};
use super::core::{self as policy, Backend, Engine, Register};

use super::{owner,fault};
use crate::board::aic_bindings::Scope;
use crate::board::pcie_inventory::layout::Geometry;
static IRQ_SCOPE:Scope=Scope::new(policy::SCOPE,1);
static FAULT:Once<fault::Fault<Views>>=Once::new();
static COLD:Once<super::cold_boundary::Controller<ColdIo>>=Once::new();
struct Boundary;static BOUNDARY:Boundary=Boundary;
impl owner::Boundary for Boundary{
 fn cold_supported(&self)->bool{COLD.get().is_some()&&crate::iommu::pcie_reserved_exclusive()}
 fn available(&self)->bool{!IRQ_SCOPE.poisoned()}
 fn closed(&self){crate::irq::poison_pcie(&IRQ_SCOPE);if let Some(f)=FAULT.get(){f.owner_lost()}}
 fn faulted(&self,source:u32){let now=crate::time::now_ns();crate::irq::poison_pcie(&IRQ_SCOPE);if let Some(f)=FAULT.get(){f.event(source,now)}}
 fn qualified(&self)->Result<(),Error>{FAULT.get().ok_or(Error::NotFound)?.qualify()?;crate::irq::arm_pcie_fault(&IRQ_SCOPE)}
 fn released(&self)->bool{FAULT.get().is_some_and(|f|f.reopen())&&crate::irq::renew_pcie(&IRQ_SCOPE).is_ok()}
 fn release_report(&self,result:Result<owner::Released,Error>){release_line(result)}
 fn reset_report(&self,log:&policy::ResetLog){reset_lines(log)}
 fn dependent_signal(&self)->bool{signal_dependent()}
 fn cold_passive_word(&self,index:u64)->Result<u64,Error>{COLD.get().ok_or(Error::NotFound)?.passive_word(index)}
 fn cold_topology_word(&self,index:u64)->Result<u64,Error>{COLD.get().ok_or(Error::NotFound)?.topology_word(index)}
 fn cold_evidence(&self,index:u64)->Result<u64,Error>{COLD.get().ok_or(Error::NotFound)?.cached_fault_word(index)}
 fn cold_closed(&self){crate::irq::poison_pcie(&IRQ_SCOPE);if let Some(c)=COLD.get(){c.close()}}
 fn cold_faulted(&self,source:u32){let now=crate::time::now_ns();crate::irq::poison_pcie(&IRQ_SCOPE);if let Some(c)=COLD.get(){c.event(source,now)}}
}
static GROUP: Once<owner::Group<Native>> = Once::new();
static CONTROL:Once<super::cold_control::Controller<Native>>=Once::new();
pub(crate) fn cold_request(p:&Arc<Process>,h:u32,op:u64,epoch:u64,arg:u64,index:u64,floor:u64)->Result<u64,Error>{
 #[cfg(feature="cold-progress-fixture")]
 return super::progress_fixture::request(p,h,op,epoch,arg,index,floor);
 use dross_abi::pcie_cold_deny as abi;
 let result=CONTROL.get().ok_or(Error::NotSupported)?.request(p,h,op,epoch,arg,index,floor);
 if op==abi::PROGRESS_LOG {
  let word=result?;
  return if crate::log_ring::cold_progress(arg,word){Ok(word)}else{Err(Error::Busy)};
 }
 if op!=abi::PROGRESS{if let Err(error)=result{if let Some(g)=GROUP.get(){g.report(|t|report("cold",error,t))}}}
 result
}
pub(crate) fn cold_progress(p:&Arc<Process>,h:u32,op:u64,epoch:u64,index:u64,stage:u8,outcome:u16){#[cfg(feature="cold-progress-fixture")]{super::progress_fixture::boundary(p,h,op,epoch,index,stage,outcome);return}if let Some(c)=CONTROL.get(){c.progress_boundary(p,h,op,epoch,index,stage,outcome)}}
pub(crate) fn cold_handle_closed(p:&Process,h:u32,e:&crate::object::Entry){#[cfg(feature="cold-progress-fixture")]{super::progress_fixture::closed(p,h,e);return}if let Some(c)=CONTROL.get(){c.handle_closed(p,h,e)}}
/// `inventory`: the tree's PCIe host, checked against J413 by the inventory; reserve_pcie published its geometry.
pub(super) fn register(inventory:&super::super::pcie_link_inventory::Inventory) {
    let g=&inventory.geometry;
    let (bus,bus_bytes)=g.bus_config();
    let bar0=inventory.windows.iter().find(|w|w.name=="bar0").expect("Wi-Fi BAR0 page").base;
    // Device mapping allocation only. No device read or DART access here.
    let views=Views{power:mem::map_mmio(g.pmgr,4096),port:mem::map_mmio(g.port,4096),
        root:mem::map_mmio(g.ecam,4096),bus:mem::map_mmio(bus,bus_bytes),dart:mem::map_mmio(g.dart.0,g.dart.1)};
    crate::irq::reserve_pcie(&IRQ_SCOPE).expect("PCIe interrupt reservation");
    let fault=FAULT.call_once(||fault::Fault::new(views,&IRQ_SCOPE));
    // Views and source observer only. No new read, store, arming, capability
    // or hardware action. The distinct exact factory admits the cold path.
    if let Some(sources)=crate::irq::pcie_fault_sources(){COLD.call_once(||super::cold_boundary::Controller::new(ColdIo{views,sources,bar0:mem::map_mmio(bar0,4096)},&IRQ_SCOPE));}
    let group=GROUP.call_once(||owner::Group::with_boundary(Engine::new(Native{views,fault},policy::J413),&BOUNDARY));
    CONTROL.call_once(||super::cold_control::Controller::new(group));
    for source in g.sources(){crate::irq::mask_reserved_dart_irq(source)}
}
pub fn present()->bool{FAULT.get().is_some()}
/// The reserved host, once the group is present.
fn geometry()->Option<&'static Geometry>{if present(){crate::iommu::pcie_geometry()}else{None}}
pub fn kernel_mmio_owned(pa:u64,len:u64)->bool{geometry().is_some_and(|g|g.overlaps_dart(pa,len))}
pub fn bdf_kernel_owned(bdf:u16)->bool{geometry().is_some_and(|g|g.owns_bdf(bdf))}
pub fn owns_irq(source:u32)->bool{geometry().is_some_and(|g|g.owns_irq(source))}
/// The fault scope of an MSI vector (msi-ranges): a link fault or a lost owner masks the vector for good.
pub(crate) fn msi_scope(source:u32)->Option<&'static Scope>{geometry().is_some_and(|g|g.is_msi(source)).then_some(&IRQ_SCOPE)}
pub(super) fn process_dying(p:&Process){
    #[cfg(feature="cold-progress-fixture")]
    super::progress_fixture::process_dying(p);
    if let Some(g)=GROUP.get(){g.process_dying(p)}
    // A dependent that died before acking: once no thread of it can still touch the BARs, finish the release.
    let gone={let d=DEPENDENT.lock();d.as_ref().is_some_and(|d|core::ptr::eq(d.process.as_ptr(),p))&&p.live_threads()==0};
    if gone{*DEPENDENT.lock()=None;if let Some(g)=GROUP.get(){if g.release_pending(){let _=g.finish_release();}}}
}
/// The function another process owns on this link (abi pcie_dependent): its process and what to signal.
struct Dependent{process:alloc::sync::Weak<Process>,notification:Arc<crate::ipc::Notification>,bits:u64}
static DEPENDENT:spin::Mutex<Option<Dependent>>=spin::Mutex::new(None);
fn signal_dependent()->bool{
    let d=DEPENDENT.lock();
    match d.as_ref(){
        Some(d) if d.process.upgrade().is_some_and(|p|!p.is_dying()||p.live_threads()>0)=>{d.notification.signal(d.bits);true}
        _=>false,
    }
}
/// PCIE_DEPENDENT (abi pcie_dependent).
pub(crate) fn dependent(p:&Arc<Process>,a:[u64;6])->Result<u64,Error>{
    use dross_abi::{pcie_dependent as op, rights};
    use crate::object::get_obj;
    if a[4]!=0||a[5]!=0{return Err(Error::InvalidArgs)}
    if a[1]==op::GROUP_STATE{
        if a[2]!=0||a[3]!=0{return Err(Error::InvalidArgs)}
        let dma=get_obj!(p.handles.lock(),a[0] as u32,Resource,rights::READ)?;
        dma.check(crate::resource::Kind::SocDma,policy::SCOPE,1)?;
        return Ok(GROUP.get().ok_or(Error::NotFound)?.state());
    }
    let config=get_obj!(p.handles.lock(),a[0] as u32,Resource,rights::WRITE)?;
    config.check(crate::resource::Kind::Physical,op::CONFIG_BASE,op::CONFIG_BYTES)?;
    match a[1]{
        op::REGISTER=>{
            if a[3]==0{return Err(Error::InvalidArgs)}
            let notification=get_obj!(p.handles.lock(),a[2] as u32,Notification,rights::SIGNAL)?;
            let mut d=DEPENDENT.lock();
            if d.as_ref().is_some_and(|d|d.process.upgrade().is_some_and(|q|!q.is_dying()&&!Arc::ptr_eq(&q,p))){return Err(Error::Busy)}
            *d=Some(Dependent{process:Arc::downgrade(p),notification,bits:a[3]});
            Ok(0)
        }
        op::QUIESCED=>{
            if a[2]!=0||a[3]!=0{return Err(Error::InvalidArgs)}
            if !DEPENDENT.lock().as_ref().is_some_and(|d|core::ptr::eq(d.process.as_ptr(),Arc::as_ptr(p))){return Err(Error::AccessDenied)}
            GROUP.get().ok_or(Error::NotFound)?.finish_release().map(|()|0)
        }
        _=>Err(Error::InvalidArgs),
    }
}
pub fn handle_fault(source:u32)->bool{
    if !owns_irq(source){return false}
    if let Some(g)=GROUP.get(){g.fault_source(source)}else{owner::Boundary::faulted(&BOUNDARY,source)}true // AIC already masked; no ACK/unmask.
}
pub struct View(owner::View<Native>);
impl View{
    pub fn create(p:&Arc<Process>,device:u64)->Result<Self,Error>{
        match owner::View::create_diagnosed(GROUP.get().ok_or(Error::NotFound)?,p,device){Ok(view)=>Ok(Self(view)),Err((error,trace))=>{report("create",error,trace);Err(error)}}
    }
    pub fn adopt(&self,p:&Arc<Process>){self.0.adopt(p)}
    pub fn authorize(&self,p:&Process)->Result<(),Error>{self.0.authorize(p)}
    pub fn map(&self,p:&Process,m:Arc<Memory>,o:u64,l:u64,i:u64,f:u64)->Result<(),Error>{match self.0.map_diagnosed(p,m,o,l,i,f){Ok(())=>Ok(()),Err((error,trace))=>{report("map",error,trace);Err(error)}}}
    pub fn close_for(&self,p:&Process){self.0.close_for(p)}
}

pub struct Table { physical:u64,index:usize,_charge:account::Charge }
impl Drop for Table {fn drop(&mut self){mem::free_phys(self.physical,4)}}
#[derive(Clone,Copy)]
struct Views{power:u64,port:u64,root:u64,bus:u64,dart:u64}
struct Native{views:Views,fault:&'static fault::Fault<Views>}
struct ColdIo{views:Views,sources:crate::irq::PcieFaultSources,bar0:u64}
impl super::cold_boundary::Io for ColdIo{
 fn passive_store(&mut self,store:super::cold_boundary::PassiveStore)->Result<(),Error>{
  if !store.valid(){return Err(Error::AccessDenied)}
  // The controller checked selector, power/link and deny state under its
  // closure gate immediately before this source-selected wrapper store.
  io::device_fence();io::write32(self.bar0+store.offset()as u64,store.value());io::device_fence();Ok(())
 }
 fn topology_select(&mut self,page:super::cold_boundary::Page)->Result<(),Error>{
  io::device_fence();io::write32(self.views.bus+0x80,page.address());io::device_fence();Ok(())
 }
 fn topology_read(&mut self,read:super::cold_boundary::TopologyRead)->Result<u32,Error>{
  use super::cold_boundary::Page;
  let offset=read.offset();
  let allowed=match read.page(){Page::Chip=>matches!(offset,0|0xfc),Page::Erom=>offset<=4092&&offset%4==0,_=>matches!(offset,0x408|0x800)};
  if !allowed{return Err(Error::AccessDenied)}
  Ok(Views::read32(self.bar0+offset as u64))
 }
 fn now(&mut self)->u64{crate::time::now_ns()}
 fn pending(&mut self)->Option<u32>{self.sources.asserted()}
 fn read(&mut self,r:Register)->Result<u32,Error>{
  let mut native=Native{views:self.views,fault:FAULT.get().ok_or(Error::NotFound)?};
  Backend::read(&mut native,r)
 }
 fn store(&mut self,offset:u16,value:u32)->Result<(),Error>{
  if !((offset>=0x1000&&offset<0x1040&&offset%4==0&&value==0)||(offset==0xc00&&value==0xffff)||(offset==0x80&&(0x100..0x110).contains(&value))){return Err(Error::AccessDenied)}
  io::device_fence();io::write32(self.views.dart+offset as u64,value);io::device_fence();Ok(())
 }
}
impl Views{fn read32(address:u64)->u32{io::device_fence();let value=io::read32(address);io::device_fence();value}}
impl fault::Io for Views{
 fn now(&mut self)->u64{crate::time::now_ns()}
 fn power(&mut self,index:usize)->Result<u32,Error>{let offset=* [0x198,0x1a8,0x348,0x400].get(index).ok_or(Error::InvalidArgs)?;Ok(Self::read32(self.power+offset))}
 fn port(&mut self,offset:u16)->Result<u32,Error>{if !matches!(offset,0x800|0x804){return Err(Error::AccessDenied)}Ok(Self::read32(self.port+offset as u64))}
 fn dart(&mut self,offset:u16)->Result<u32,Error>{if ![0x100,0x104,0x170,0x174,0xc00,0x1000,0x1400,0x200,0x208,0x80].contains(&offset){return Err(Error::AccessDenied)}Ok(Self::read32(self.dart+offset as u64))}
 fn store(&mut self,offset:u16,value:u32)->Result<(),Error>{if !matches!(offset,0x80|0xc00|0xc20|0x1000|0x1400){return Err(Error::AccessDenied)}io::device_fence();io::write32(self.dart+offset as u64,value);io::device_fence();Ok(())}
}
impl Backend for Native {
    type Memory=Arc<Memory>;type Table=Table;type Charge=account::Charge;
    fn now(&mut self)->u64 {crate::time::now_ns()}
    fn read(&mut self,r:Register)->Result<u32,Error> {
        let address=match r {
            Register::Power(o) if [0x198,0x1a8,0x348,0x400].contains(&o)=>self.views.power+o as u64,
            Register::Port(o) if o<4096&&o%4==0=>self.views.port+o as u64,
            Register::Config(0,o) if o<=0xffc&&o%4==0=>self.views.root+o as u64,
            Register::Config(rid,o) if (0x100..=0x1ff).contains(&rid)&&o<=0xffc&&o%4==0=>self.views.bus+(rid as u64-0x100)*4096+o as u64,
            Register::Dart(o) if o<16384&&o%4==0=>self.views.dart+o as u64,
            _=>return Err(Error::AccessDenied),
        };
        io::device_fence();let value=io::read32(address);io::device_fence();Ok(value)
    }
    fn store(&mut self,r:Register,value:u32)->Result<(),Error> {
        let Register::Dart(o @ (0x80|0xc00|0xc20|0x1000|0x1400))=r else{return Err(Error::AccessDenied)};
        self.fault.commit(o,value)
    }
    fn released_store(&mut self,r:Register,value:u32)->Result<(),Error>{
        let address=match r{
            Register::Config(0,4)=>self.views.root+4,
            Register::Port(o @ (0x124|0x128|0x168))=>self.views.port+o as u64,
            Register::Port(0x80) if value==0=>self.views.port+0x80,
            Register::Config(0,o @ (0x18|0x20|0x24|0x3c))=>self.views.root+o as u64,
            Register::Port(0x814) if value<=1=>self.views.port+0x814,
            Register::Port(0x100) if value==1<<14=>self.views.port+0x100,
            Register::Port(o) if (0x828..0x928).contains(&o)&&o%4==0=>self.views.port+o as u64,
            Register::Dart(o @ (0x80|0x1000|0x1400))=>self.views.dart+o as u64,
            _=>return Err(Error::AccessDenied),
        };
        self.fault.released_store(||{io::device_fence();io::write32(address,value);io::device_fence();Ok(())})
    }
    fn metadata(&mut self,bytes:u64)->Result<account::Charge,Error>{account::current().reserve(bytes)}
    fn cold_prepare(&mut self,c:&policy::ColdContext,not_before:u64)->Result<u64,Error>{super::cold_native::prepare(COLD.get().ok_or(Error::NotSupported)?,c,not_before)}
    fn cold_store(&mut self,c:&policy::ColdContext,r:Register,v:u32,not_before:u64)->Result<u64,Error>{super::cold_native::commit(COLD.get().ok_or(Error::NotSupported)?,c,r,v,not_before)}
    fn cold_finish(&mut self,c:&policy::ColdContext,not_before:u64)->Result<u64,Error>{super::cold_native::finish(COLD.get().ok_or(Error::NotSupported)?,c,not_before)}
    fn cold_passive1(&mut self,c:&policy::ColdContext,not_before:u64)->Result<(super::cold_boundary::PassiveEvidence,u64),Error>{super::cold_native::passive1(COLD.get().ok_or(Error::NotSupported)?,c,not_before)}
    fn cold_topology(&mut self,c:&policy::ColdContext,not_before:u64)->Result<(super::cold_boundary::TopologyEvidence,u64),Error>{super::cold_native::topology(COLD.get().ok_or(Error::NotSupported)?,c,not_before)}
    fn cold_blocked(&self)->bool{self.fault.closed()||COLD.get().is_none_or(|c|c.blocked())}
    fn table(&mut self,index:usize,ceiling:u64)->Result<Table,Error>{
        let charge=account::current().reserve(policy::GRANULE)?;
        let physical=mem::alloc_phys(4,policy::GRANULE,ceiling).ok_or(Error::NoMemory)?;
        mem::zero_phys(physical,4);
        Ok(Table{physical,index,_charge:charge})
    }
    fn table_index(t:&Table)->usize{t.index}
    fn table_physical(t:&Table)->u64{t.physical}
    fn pte(&mut self,t:&Table,index:usize,value:u64){assert!(index<2048);unsafe{((mem::virt(t.physical)+index as u64*8)as*mut u64).write_volatile(value)}}
    fn barrier(&mut self){unsafe{asm!("dsb sy",options(nostack,preserves_flags))}}
    fn externally_blocked(&self)->bool{self.fault.closed()}
    fn contiguous(m:&Arc<Memory>,offset:u64,length:u64)->Option<u64>{m.owned_contiguous_dma_range(offset,length)}
}

/// The endpoint reset's steps: LTSSM control, link status, PORT_INTSTAT, PORT_PERST_OFF.
fn reset_lines(log:&policy::ResetLog){
    for (step,w) in &log.steps[..log.count]{crate::println!("pcie-dma: reset {step:?}: ltssm={:#x} link={:#x} events={:#x} perst_off={:#x}",w[0],w[1],w[2],w[3]);}
}
/// One line per owner whose View closed (owner.rs `release`).
fn release_line(result:Result<owner::Released,Error>){match result{
    Ok(owner::Released::Waiting)=>crate::println!("pcie-dma: owner gone; bus mastering off at the root port, DART reset; waiting for the dependent function to stop before the link goes down"),
    Ok(owner::Released::Done)=>crate::println!("pcie-dma: owner gone; bus mastering off at the root port, endpoint reset (secondary bus reset, link-down event seen), tables freed, group released for the next owner"),
    Err(Error::TimedOut)=>crate::println!("pcie-dma: owner gone; kept sealed until reset: neither the secondary bus reset nor the port reset was proven"),
    Err(Error::NoResources)=>crate::println!("pcie-dma: owner gone; kept sealed: no owner generations left this boot, a reboot frees the group"),
    Err(error)=>crate::println!("pcie-dma: owner gone; kept sealed until reset ({error:?})"),
}}
/// Native callers invoke this after owner::Group's Engine guard is gone. IRQ
/// fault/death paths never call it. One bounded line; no register reread/dump.
fn report(operation:&str,error:Error,t:super::trace::Trace){
    if let Some(r)=t.first{crate::println!("pcie-dma-refuse op={} error={:?} stage={:?} snap={} rule={:?} reg={:?} values={} expected={:#x} mask={:#x} observed={:#x} stores_first={} stores_total={}",operation,error,r.stage,r.snapshot,r.rule,r.register,r.values as u8,r.expected,r.mask,r.observed,r.stores,t.attempts);}
}
