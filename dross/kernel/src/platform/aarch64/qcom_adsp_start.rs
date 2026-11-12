// SPDX-License-Identifier: GPL-2.0-only
//! Fixed cold LOAD/Auth/host2-ready transaction. No GLINK/APR/audio operation.
use super::{qcom_adsp_prepare::{InitializedSession,StartCustody,Authenticated},qcom_adsp_irqs,qcom_mss_smem};
use crate::{memory::Memory,process::Process,resource::{Resource,Kind},account::Charge};
use alloc::{sync::Arc,vec::Vec};
use core::{cell::UnsafeCell,mem::ManuallyDrop,sync::atomic::{AtomicBool,Ordering}};
use dross_abi::Error;
use qcom_audio::{adsp::{Firmware},adsp_load::{self,Stager,Progress},adsp_smp2p::{self as edge,Receiver,Snapshot}};
/// R11 subsystem_restart wait_for_err_ready: 10 s (Linux qcom_q6v5_pas: 5 s).
const READY_BUDGET_NS:u64=10_000_000_000;
/// Stop polling this long before the lifecycle guard expires.
const END_MARGIN_NS:u64=100_000_000;
/// After the ready bit, keep watching fatal/watchdog/restart this long.
const WATCH_NS:u64=500_000_000;
/// Poll period: lets the DSP take the SMEM lock between our TOC reads.
const POLL_NS:u64=1_000_000;
/// Backstops if the clock stalls: polls, and spins per pause.
const MAX_POLLS:u32=20_000;
const PACE_SPINS:u32=2_000_000;
fn ms(ns:u64)->u64{ns/1_000_000}
fn pace(from:u64){
    let until=from.saturating_add(POLL_NS);
    for _ in 0..PACE_SPINS{if crate::time::now_ns()>=until{break}core::hint::spin_loop()}
}
struct Watch{polls:u32,transient:u32,last:Option<Snapshot>,ready_at:Option<u64>}
/// Compact peer item 443 state for the console.
struct Peer(Option<Snapshot>);
impl core::fmt::Display for Peer{
    fn fmt(&self,f:&mut core::fmt::Formatter<'_>)->core::fmt::Result{
        let Some(s)=self.0 else{return f.write_str("peer443 absent")};
        let Some(v)=s.slave_kernel else{return write!(f,"peer443 without slave-kernel, entries={} flags={:#x}",s.valid_entries,s.flags)};
        write!(f,"slave-kernel={:#x} (fatal={} ready={} handover={}) flags={:#x} features={:#x}",v,(v&edge::FATAL!=0) as u8,(v&edge::READY!=0) as u8,(v&edge::HANDOVER!=0) as u8,s.flags,s.features)
    }
}
use spin::Mutex;
struct Platform{mapping:crate::paging::adsp::Admission,irqs:qcom_adsp_irqs::Admission}
static PLATFORM:Mutex<Option<Platform>>=Mutex::new(None);
static ADMITTED:AtomicBool=AtomicBool::new(false);
static RETAINED:Mutex<Option<Arc<RunningSession>>>=Mutex::new(None);
pub(super) fn register(tree:&fdt::Fdt<'_>)->Result<(),Error>{
    let mapping=crate::paging::adsp::admit(tree)?;
    let irqs=qcom_adsp_irqs::admit(tree)?;
    let mut registry=PLATFORM.lock();
    if registry.is_some(){return Err(Error::Busy)}
    *registry=Some(Platform{mapping,irqs});ADMITTED.store(true,Ordering::Release);Ok(())
}
/// Early fixed descriptor reservation; no mapping or writes. Blocks future raw
/// Physical aliases before a userspace Start owner can exist.
pub(crate) fn kernel_mmio_owned(base:u64,bytes:u64)->bool{
    if !ADMITTED.load(Ordering::Acquire)||bytes==0{return false}
    let end=base.checked_add(bytes).unwrap_or(u64::MAX);
    [(0x8c500000u64,0x1a00000u64),(0x86000000,0x200000),(0x17990000,4096),(0x1f43000,4096)].iter().any(|&(p,n)|base<p+n&&p<end)
}
pub(crate) fn input_handles(args:[u64;6])->Result<(u32,u32,u32),Error>{super::qcom_adsp_prepare::input_handles(args)}
#[derive(Clone,Copy,PartialEq,Eq,Debug)]enum Phase{Pinned,Mapped,Loaded,HostPublished,Authenticated,Ready,Published,Quarantined}
struct Inner{
    custody:ManuallyDrop<StartCustody>,firmware:Arc<Firmware>,_input:Arc<Memory>,
    image:Option<crate::paging::adsp::Image>,smem:Option<crate::paging::adsp::Smem>,
    irqs:Option<qcom_adsp_irqs::Owned>,edge:Option<qcom_mss_smem::adsp::Session>,
    receiver:Option<Receiver>,auth:Option<Authenticated>,phase:Phase,
}
pub(crate) struct RunningSession{process:Arc<Process>,inner:UnsafeCell<Inner>,executing:AtomicBool,quarantined:AtomicBool,_charge:Charge}
// All mutable/non-Sync custody is serialized by one nonspinning CAS. At SMC
// no registry/handle/SCM spinlock, page-table lock or hardware Lock3 is held.
unsafe impl Send for RunningSession{}unsafe impl Sync for RunningSession{}
struct Transaction<'a>{session:&'a RunningSession}
impl core::ops::Deref for Transaction<'_>{type Target=Inner;fn deref(&self)->&Inner{unsafe{&*self.session.inner.get()}}}
impl core::ops::DerefMut for Transaction<'_>{fn deref_mut(&mut self)->&mut Inner{unsafe{&mut*self.session.inner.get()}}}
impl Drop for Transaction<'_>{fn drop(&mut self){self.session.executing.store(false,Ordering::Release)}}
impl RunningSession{
    fn transaction(&self)->Result<Transaction<'_>,Error>{self.executing.compare_exchange(false,true,Ordering::AcqRel,Ordering::Acquire).map_err(|_|Error::Busy)?;Ok(Transaction{session:self})}
    fn check(&self,inner:&Inner)->Result<(),Error>{if self.quarantined.load(Ordering::Acquire){return Err(Error::Busy)}inner.custody.verify()?;if let Some(irqs)=&inner.irqs{irqs.watchdog_quiet()?}Ok(())}
    fn quarantine(&self){self.quarantined.store(true,Ordering::Release);if let Ok(mut inner)=self.transaction(){inner.phase=Phase::Quarantined;inner.custody.quarantine()}}
    fn execute(&self)->Result<(),Error>{
        let mut inner=self.transaction()?;
        let result=(||{
            self.check(&inner)?;
            let started=crate::time::now_ns();
            // Copy admission tokens only; no hardware/power verifier runs under
            // the registry lock. Unique global ownership was reserved at boot.
            let (mapping,irq_admission)={let platform=PLATFORM.lock();let p=platform.as_ref().ok_or(Error::NotSupported)?;(p.mapping,p.irqs)};
            inner.image=Some(crate::paging::adsp::map_image(&mapping,&*inner.custody)?);
            inner.smem=Some(crate::paging::adsp::map_smem(&mapping,&*inner.custody)?);
            inner.irqs=Some(qcom_adsp_irqs::Owned::claim(&irq_admission,||inner.custody.verify())?);
            inner.phase=Phase::Mapped;
            crate::println!("qcom-adsp-start: image and SMEM mapped, 3 LPASS IRQs held masked in {} ms; lifecycle left {} ms",ms(crate::time::now_ns().saturating_sub(started)),ms(inner.custody.deadline()?.saturating_sub(crate::time::now_ns())));
            let load_start=crate::time::now_ns();
            let mut stager=Stager::new(inner.firmware.clone());
            let mut ops=LoadOps{custody:&inner.custody,image:inner.image.as_ref().ok_or(Error::Busy)?};
            while stager.step(&mut ops).map_err(load_error)?!=Progress::Complete{}
            inner.phase=Phase::Loaded;
            self.check(&inner)?;
            crate::println!("qcom-adsp-start: loaded 13 segments, {} bytes, read back equal in {} ms; lifecycle left {} ms",stager.written(),ms(crate::time::now_ns().saturating_sub(load_start)),ms(inner.custody.deadline()?.saturating_sub(crate::time::now_ns())));
            inner.edge=Some(qcom_mss_smem::adsp::Session::create(inner.smem.as_ref().ok_or(Error::Busy)?,&inner.custody)?);
            let baseline={let Inner{edge,custody,..}=&mut*inner;edge.as_mut().ok_or(Error::Busy)?.snapshot(custody)?};
            inner.receiver=Some(unsafe{Receiver::before_auth(1,baseline)}.map_err(|_|Error::InvalidArgs)?);
            inner.phase=Phase::HostPublished;
            self.check(&inner)?;
            crate::println!("qcom-adsp-start: SMP2P host429 published, peer443 before auth: {}; lifecycle left {} ms",Peer(baseline),ms(inner.custody.deadline()?.saturating_sub(crate::time::now_ns())));
            // SAFETY: exact immutable LOAD completed/readback, new host429 and
            // captured baseline, all three owned masked sources verified above;
            // all mapping/allocator/hardware/registry locks are released.
            let auth_start=crate::time::now_ns();
            inner.auth=Some(unsafe{inner.custody.auth()}?);
            inner.phase=Phase::Authenticated;
            unsafe{inner.receiver.as_mut().ok_or(Error::Busy)?.authenticated(1)}.map_err(|_|Error::AccessDenied)?;
            let ready_start=crate::time::now_ns();
            let deadline=inner.custody.deadline()?;
            crate::println!("qcom-adsp-start: AuthAndReset ok in {} ms; waiting for ready, lifecycle left {} ms",ms(ready_start.saturating_sub(auth_start)),ms(deadline.saturating_sub(ready_start)));
            // Linux waits 5 s for the ready bit, R11 10 s. End before the
            // lifecycle guard does, so this loop reports what it saw.
            let ready_end=ready_start.saturating_add(READY_BUDGET_NS).min(deadline.saturating_sub(END_MARGIN_NS));
            let mut watch=Watch{polls:0,transient:0,last:None,ready_at:None};
            loop{
                let now=crate::time::now_ns();
                if let Some(at)=watch.ready_at{
                    if now>=at.saturating_add(WATCH_NS)||now>=ready_end||watch.polls>=MAX_POLLS{break}
                }else if now>=ready_end||watch.polls>=MAX_POLLS{
                    let pending=inner.irqs.as_ref().ok_or(Error::Busy)?.pending_snapshot()?;
                    crate::println!("qcom-adsp-start: no ready bit after {} ms: {}; irq wdog/smp2p/glink={}/{}/{} retries={} polls={}",ms(now.saturating_sub(ready_start)),Peer(watch.last),pending[0] as u8,pending[1] as u8,pending[2] as u8,watch.transient,watch.polls);
                    return Err(Error::TimedOut)
                }
                watch.polls+=1;
                if inner.irqs.as_ref().ok_or(Error::Busy)?.pending_snapshot()?[0]{
                    crate::println!("qcom-adsp-start: ADSP watchdog IRQ pending after {} ms: {}",ms(now.saturating_sub(ready_start)),Peer(watch.last));
                    return Err(Error::Busy)
                }
                self.check(&inner)?;
                let Inner{edge,custody,receiver,..}=&mut*inner;
                let edge=edge.as_mut().ok_or(Error::Busy)?;
                // Busy here is SMEM lock contention with the booting DSP, or its
                // header changing during the copy: poll again.
                let snapshot=match edge.snapshot(custody){Ok(s)=>s,Err(Error::Busy)=>{watch.transient+=1;pace(now);continue}Err(e)=>return Err(e)};
                if let Some(peer)=&snapshot{watch.last=Some(*peer);edge.negotiate(custody,peer)?;}
                let receiver=receiver.as_mut().ok_or(Error::Busy)?;
                let effects=match receiver.observe(1,snapshot,edge.flags()){
                    Ok(effects)=>effects,
                    Err(_)=>{crate::println!("qcom-adsp-start: ADSP fatal or item lost after {} ms: {}",ms(now.saturating_sub(ready_start)),Peer(watch.last));return Err(Error::AccessDenied)}
                };
                if effects.restart{crate::println!("qcom-adsp-start: ADSP restarted after {} ms: {}",ms(now.saturating_sub(ready_start)),Peer(watch.last));return Err(Error::Busy)}
                if let Some(flags)=effects.ack_flags{edge.acknowledge(custody,flags)?;}
                if watch.ready_at.is_none()&&receiver.qualified_ready(){
                    self.check(&inner)?;
                    let Inner{custody,auth,..}=&mut*inner;
                    unsafe{custody.mark_running(auth.as_ref().ok_or(Error::AccessDenied)?)}?;
                    inner.phase=Phase::Ready;
                    watch.ready_at=Some(now);
                    crate::println!("qcom-adsp-start: ready bit after {} ms: {}",ms(now.saturating_sub(ready_start)),Peer(watch.last));
                }
                pace(now);
            }
            self.check(&inner)?;
            if !inner.receiver.as_ref().is_some_and(|r|r.qualified_ready()){return Err(Error::Busy)}
            let at=watch.ready_at.ok_or(Error::Busy)?;
            crate::println!("qcom-adsp-start: PASS ADSP running: ready after {} ms, then {} ms without fatal or watchdog; {}",ms(at.saturating_sub(ready_start)),ms(crate::time::now_ns().saturating_sub(at)),Peer(watch.last));
            Ok(())
        })();
        if let Err(error)=result{
            crate::println!("qcom-adsp-start: FAIL {error:?} in phase {:?}; ADSP left as is until reset",inner.phase);
            inner.custody.quarantine();inner.phase=Phase::Quarantined;self.quarantined.store(true,Ordering::Release);
        }
        result
    }
}
unsafe impl crate::paging::adsp::Owner for StartCustody{
    fn verify(&self)->Result<(),Error>{StartCustody::verify(self)}
    fn verify_mapping_window(&self)->Result<(),Error>{StartCustody::verify_mapping_window(self)}
}
struct LoadOps<'a>{custody:&'a StartCustody,image:&'a crate::paging::adsp::Image}
fn load_error(error:adsp_load::Error)->Error{match error{adsp_load::Error::Deadline=>Error::TimedOut,adsp_load::Error::Allocation=>Error::NoMemory,_=>Error::AccessDenied}}
unsafe impl adsp_load::Operations for LoadOps<'_>{
    fn verify_owner_and_original_deadline(&mut self)->adsp_load::Result<()>{self.custody.verify().map_err(|e|if e==Error::TimedOut{adsp_load::Error::Deadline}else{adsp_load::Error::Owner})}
    fn write(&mut self,d:u64,b:&[u8])->adsp_load::Result<()>{self.image.write(self.custody,d,b).map_err(|_|adsp_load::Error::Write)}
    fn barrier(&mut self)->adsp_load::Result<()>{
        #[cfg(target_arch="aarch64")]
        unsafe{core::arch::asm!("dsb sy",options(nostack,preserves_flags))};
        #[cfg(not(target_arch="aarch64"))]
        core::sync::atomic::fence(Ordering::SeqCst);
        Ok(())}
    fn readback_matches(&mut self,d:u64,b:&[u8])->adsp_load::Result<bool>{self.image.readback(self.custody,d,b).map_err(|_|adsp_load::Error::Readback)}
}
pub(crate) struct PendingRunning{session:Arc<RunningSession>,complete:bool}
impl PendingRunning{
    pub(crate) fn session(&self)->Arc<RunningSession>{self.session.clone()}
    pub(crate) fn complete_after_install(&mut self)->Result<(),Error>{
        let result=self.recheck();
        if let Err(error)=result{crate::println!("qcom-adsp-start: FAIL {error:?} rechecking ready before returning the handle");}
        result
    }
    fn recheck(&mut self)->Result<(),Error>{
        let mut inner=self.session.transaction()?;
        if inner.phase!=Phase::Ready||inner.auth.is_none()||!inner.receiver.as_ref().is_some_and(|r|r.qualified_ready()){return Err(Error::Busy)}
        self.session.check(&inner)?;
        let Inner{edge,custody,receiver,..}=&mut*inner;
        let edge=edge.as_mut().ok_or(Error::Busy)?;
        // SMEM lock contention with the running DSP is transient; each
        // attempt already waits up to 10 ms for the hardware lock.
        let mut snapshot=Err(Error::Busy);
        for _ in 0..3{snapshot=edge.snapshot(custody);if snapshot!=Err(Error::Busy){break}}
        let snapshot=snapshot?;
        let receiver=receiver.as_mut().ok_or(Error::Busy)?;
        let effects=receiver.observe(1,snapshot,edge.flags()).map_err(|_|Error::AccessDenied)?;
        if effects.restart||effects.ack_flags.is_some()||!receiver.qualified_ready(){return Err(Error::Busy)}
        self.session.check(&inner)?;inner.phase=Phase::Published;self.complete=true;Ok(())
    }
}
impl Drop for PendingRunning{fn drop(&mut self){if !self.complete{self.session.quarantine()}}}
pub(crate) fn start(process:&Arc<Process>,authority:&Resource,initialized:Arc<InitializedSession>,bundle:Arc<Memory>)->Result<PendingRunning,Error>{
    if authority.kind!=Kind::AdspStart{return Err(Error::WrongType)}
    if authority.base!=1||authority.size!=1{return Err(Error::AccessDenied)}
    if !ADMITTED.load(Ordering::Acquire){return Err(Error::NotSupported)}
    initialized.verify_owner(process)?;
    let preflight=crate::time::now_ns();
    use qcom_audio::adsp_load::bundle::{Bundle,PADDED_BYTES};
    if !bundle.is_immutable()||bundle.writable()||bundle.size()!=PADDED_BYTES as u64{return Err(Error::AccessDenied)}
    for n in 0..PADDED_BYTES/4096{
        let p=bundle.page_phys(n);let end=p.checked_add(4096).ok_or(Error::OutOfRange)?;
        if p==0||[(0x8c500000u64,0x1a00000u64),(0x86000000,0x200000),(0x8df00000,0x100000),(0x8e000000,0x7800000),(0x96600000,0x200000),(0x8c415000,0x2000)].iter().any(|&(at,n)|p<at+n&&at<end){return Err(Error::AccessDenied)}
    }
    let charge=process.account.reserve((PADDED_BYTES*2+16384)as u64)?;
    let mut bytes=Vec::new();bytes.try_reserve_exact(PADDED_BYTES).map_err(|_|Error::NoMemory)?;bytes.resize(PADDED_BYTES,0);bundle.read(0,&mut bytes)?;
    let parsed=Bundle::parse(&bytes).map_err(load_error)?;
    let mut metadata=[0u8;7452];initialized.verify_owner(process)?;
    let custody=initialized.claim_start(process)?;
    custody.image().read(0,&mut metadata)?;
    let firmware=Arc::new(Firmware::parse(&metadata,|index|parsed.segment(index)).map_err(|_|Error::InvalidArgs)?);
    custody.verify()?;
    crate::println!("qcom-adsp-start: bundle checked in {} ms; lifecycle left {} ms",ms(crate::time::now_ns().saturating_sub(preflight)),ms(custody.deadline()?.saturating_sub(crate::time::now_ns())));
    let session=Arc::new(RunningSession{process:process.clone(),inner:UnsafeCell::new(Inner{custody:ManuallyDrop::new(custody),firmware,_input:bundle,image:None,smem:None,irqs:None,edge:None,receiver:None,auth:None,phase:Phase::Pinned}),executing:AtomicBool::new(false),quarantined:AtomicBool::new(false),_charge:charge});
    *RETAINED.lock()=Some(session.clone());
    session.execute()?;Ok(PendingRunning{session,complete:false})
}
#[cfg(test)]
#[path="qcom_adsp_start_tests.rs"]
mod tests;
