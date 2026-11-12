// SPDX-License-Identifier: GPL-2.0-only
//! Fixed cold LOAD/Auth/host2-ready transaction. No GLINK/APR/audio operation.
use super::{qcom_adsp_prepare::{InitializedSession,StartCustody,Authenticated},qcom_adsp_irqs,qcom_mss_smem};
use crate::{memory::Memory,process::Process,resource::{Resource,Kind},account::Charge};
use alloc::{sync::Arc,vec::Vec};
use core::{cell::UnsafeCell,mem::ManuallyDrop,sync::atomic::{AtomicBool,Ordering}};
use dross_abi::Error;
use qcom_audio::{adsp::{Firmware},adsp_load::{self,Stager,Progress},adsp_smp2p::Receiver};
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
            crate::println!("qcom-adsp-start: fixed NC/NX mapping and masked IRQ custody elapsed_ns={} remaining_ns={}",crate::time::now_ns().saturating_sub(started),inner.custody.deadline()?.saturating_sub(crate::time::now_ns()));
            let load_start=crate::time::now_ns();
            let mut stager=Stager::new(inner.firmware.clone());
            let mut ops=LoadOps{custody:&inner.custody,image:inner.image.as_ref().ok_or(Error::Busy)?};
            while stager.step(&mut ops).map_err(load_error)?!=Progress::Complete{}
            inner.phase=Phase::Loaded;
            self.check(&inner)?;
            crate::println!("qcom-adsp-start: exact13 LOADs {} bytes readback matched; gaps/hash untouched elapsed_ns={} remaining_ns={}",stager.written(),crate::time::now_ns().saturating_sub(load_start),inner.custody.deadline()?.saturating_sub(crate::time::now_ns()));
            inner.edge=Some(qcom_mss_smem::adsp::Session::create(inner.smem.as_ref().ok_or(Error::Busy)?,&inner.custody)?);
            let baseline={let Inner{edge,custody,..}=&mut*inner;edge.as_mut().ok_or(Error::Busy)?.snapshot(custody)?};
            inner.receiver=Some(unsafe{Receiver::before_auth(1,baseline)}.map_err(|_|Error::InvalidArgs)?);
            inner.phase=Phase::HostPublished;
            self.check(&inner)?;
            crate::println!("qcom-adsp-start: new host429 published; fresh peer443 baseline {:?}; original lifecycle remaining_ns={}",baseline,inner.custody.deadline()?.saturating_sub(crate::time::now_ns()));
            // SAFETY: exact immutable LOAD completed/readback, new host429 and
            // captured baseline, all three owned masked sources verified above;
            // all mapping/allocator/hardware/registry locks are released.
            inner.auth=Some(unsafe{inner.custody.auth()}?);
            inner.phase=Phase::Authenticated;
            unsafe{inner.receiver.as_mut().ok_or(Error::Busy)?.authenticated(1)}.map_err(|_|Error::AccessDenied)?;
            let ready_start=crate::time::now_ns();
            for _ in 0..1_000_000u32{
                self.check(&inner)?;
                let Inner{edge,custody,receiver,..}=&mut*inner;
                let edge=edge.as_mut().ok_or(Error::Busy)?;
                let snapshot=edge.snapshot(custody)?;
                let receiver=receiver.as_mut().ok_or(Error::Busy)?;
                let effects=receiver.observe(1,snapshot,edge.flags()).map_err(|_|Error::AccessDenied)?;
                if effects.restart{return Err(Error::Busy)}
                if let Some(flags)=effects.ack_flags{edge.acknowledge(custody,flags)?;}
                if receiver.qualified_ready(){
                    self.check(&inner)?;
                    let Inner{custody,auth,..}=&mut*inner;
                    unsafe{custody.mark_running(auth.as_ref().ok_or(Error::AccessDenied)?)}?;
                    inner.phase=Phase::Ready;
                    crate::println!("qcom-adsp-start: actual PAS1 Auth raw0/0 and fresh peer443 ready/fatal0; masked watchdog quiet elapsed_ns={}",crate::time::now_ns().saturating_sub(ready_start));
                    return Ok(())
                }
                core::hint::spin_loop();
            }
            Err(Error::TimedOut)
        })();
        if let Err(error)=result{
            crate::println!("qcom-adsp-start: failed {error:?} phase={:?}; original session/mappings/IRQs retained until reset",inner.phase);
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
        let mut inner=self.session.transaction()?;
        if inner.phase!=Phase::Ready||inner.auth.is_none()||!inner.receiver.as_ref().is_some_and(|r|r.qualified_ready()){return Err(Error::Busy)}
        self.session.check(&inner)?;
        let Inner{edge,custody,receiver,..}=&mut*inner;
        let edge=edge.as_mut().ok_or(Error::Busy)?;
        let snapshot=edge.snapshot(custody)?;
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
    crate::println!("qcom-adsp-start: sealed bundle preflight elapsed_ns={} remaining_ns={}",crate::time::now_ns().saturating_sub(preflight),custody.deadline()?.saturating_sub(crate::time::now_ns()));
    let session=Arc::new(RunningSession{process:process.clone(),inner:UnsafeCell::new(Inner{custody:ManuallyDrop::new(custody),firmware,_input:bundle,image:None,smem:None,irqs:None,edge:None,receiver:None,auth:None,phase:Phase::Pinned}),executing:AtomicBool::new(false),quarantined:AtomicBool::new(false),_charge:charge});
    *RETAINED.lock()=Some(session.clone());
    session.execute()?;Ok(PendingRunning{session,complete:false})
}
#[cfg(test)]
#[path="qcom_adsp_start_tests.rs"]
mod tests;
