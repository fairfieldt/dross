// SPDX-License-Identifier: GPL-2.0-only
//! One fixed cold PREPARE -> PAS1 InitImage/MemSetup -> initialized session, retained until
//! reset. Exact private MDT only; no DSP LOAD/Auth/SMEM/IPC/lock3/MMIO or IRQ operation.
use super::{
    qcom_power::LeaseArc,
    qcom_watchdog_runtime::{self, FiniteGuard},
};
#[path = "qcom_adsp_prepare_backend.rs"]
mod backend;
use crate::memory::Memory;
use crate::{
    account::Charge,
    process::Process,
    resource::{Kind, Resource},
};
use alloc::{sync::Arc, vec::Vec};
use core::{
    cell::{Cell, UnsafeCell},
    marker::PhantomData,
    mem::ManuallyDrop,
    ops::{Deref, DerefMut},
    sync::atomic::{AtomicBool, Ordering},
};
use dross_abi::Error;
use qcom_audio::pas_prepare::{Phase, Sequence};
use spin::Mutex;
#[derive(Clone, Copy, PartialEq, Eq)]
enum Board {
    MtpR,
    FajitaQ,
}

impl Board {
    fn allows(self, firmware: qcom_audio::adsp::Variant) -> bool {
        use qcom_audio::adsp::Variant;
        match firmware {
            Variant::Enchilada | Variant::Fajita => self == Self::MtpR,
            Variant::FajitaQ => self == Self::FajitaQ,
        }
    }
}

static ADMITTED: Mutex<Option<Board>> = Mutex::new(None);
static USED: AtomicBool = AtomicBool::new(false);
static RETAINED: Mutex<Option<Arc<InitializedSession>>> = Mutex::new(None);
#[cfg(not(test))]
pub(super) fn retained() -> bool { RETAINED.lock().is_some() }

/// Fixed three-handle boundary. No address, PAS selector, size, timer or optional
/// operands exist. Object kind/rights checks follow under the handle-table lock.
pub(crate) fn input_handles(args: [u64; 6]) -> Result<(u32, u32, u32), Error> {
    if args[3..].iter().any(|&word| word != 0)
        || args[0] == args[1]
        || args[0] == args[2]
        || args[1] == args[2]
    {
        return Err(Error::InvalidArgs);
    }
    let authority = u32::try_from(args[0]).map_err(|_| Error::BadHandle)?;
    let lease = u32::try_from(args[1]).map_err(|_| Error::BadHandle)?;
    let metadata = u32::try_from(args[2]).map_err(|_| Error::BadHandle)?;
    Ok((authority, lease, metadata))
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Publication {
    Preparing,
    Initialized,
    Published,
    Starting,
    Running,
    Quarantined,
}
struct Inner {
    guard: ManuallyDrop<FiniteGuard>,
    backend: backend::Backend,
    sequence: Sequence,
    receipt: Option<backend::InitializedReturn>,
    publication: Publication,
}
pub(crate) struct InitializedSession {
    process: Arc<Process>,
    power: LeaseArc,
    _image: Arc<Memory>,
    metadata: Arc<Memory>,
    inner: UnsafeCell<Inner>,
    executing: AtomicBool,
    quarantined: AtomicBool,
    _charge: Charge,
}
// The static session pins every owner. Inner is accessed only through the
// non-spinning exclusive transaction below. Contenders return Busy, including
// an observer scheduled on the same CPU while secure work is preemptible.
unsafe impl Send for InitializedSession {}
unsafe impl Sync for InitializedSession {}
struct Transaction<'a> {
    session: &'a InitializedSession,
}
impl Deref for Transaction<'_> {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        // SAFETY: transaction owns the sole successful executing CAS.
        unsafe { &*self.session.inner.get() }
    }
}
impl DerefMut for Transaction<'_> {
    fn deref_mut(&mut self) -> &mut Inner {
        // SAFETY: no other transaction can access Inner until this one drops.
        unsafe { &mut *self.session.inner.get() }
    }
}
impl Drop for Transaction<'_> {
    fn drop(&mut self) {
        self.session.executing.store(false, Ordering::Release);
    }
}
fn property(node: &fdt::node::FdtNode<'_, '_>, name: &str, expected: &[u8]) -> bool {
    node.property(name).is_some_and(|p| p.value == expected)
}
fn cells(node: &fdt::node::FdtNode<'_, '_>, name: &str, expected: &[u32]) -> bool {
    node.property(name).is_some_and(|p| {
        p.value.len() == expected.len() * 4
            && p.value
                .chunks_exact(4)
                .zip(expected)
                .all(|(a, b)| a == b.to_be_bytes())
    })
}
/// Q's PVT/MP overlay carries project and hardware revision in the board ID.
fn board(tree: &fdt::Fdt<'_>, root: &fdt::node::FdtNode<'_, '_>) -> Option<Board> {
    if cells(root, "qcom,board-id", &[8, 0]) {
        return Some(Board::MtpR);
    }
    if !cells(root, "qcom,board-id", &[8, 0, 18801, 41])
        || !property(root, "compatible", b"qcom,sdm845-mtp\0qcom,sdm845\0qcom,mtp\0")
        || !super::qcom_speaker_topology::fajita_q(tree)
    {
        return None;
    }
    let reserved = tree.find_node("/reserved-memory")?;
    for (name, base, length) in [
        ("cdsp_region@0x95d00000", 0x95d00000, 0x800000),
        ("mba_region@0x96500000", 0x96500000, 0x200000),
        ("slpi_region@0x96700000", 0x96700000, 0x1400000),
        ("pil_spss_region@0x97b00000", 0x97b00000, 0x100000),
    ] {
        let mut matches = reserved.children().filter(|n| n.name == name);
        let node = matches.next()?;
        if matches.next().is_some() || !cells(&node, "reg", &[0, base, 0, length]) || !property(&node, "no-map", b"") {
            return None;
        }
    }
    Some(Board::FajitaQ)
}
/// Metadata only. A power profile or a generic/no-auth PIL node is not cold-prepare
/// authority. Later prepare still resolves the actual caller's profile6 lease.
/// Runtime board8/0 was observed in results/oneplus-6/port-20261111/cold-metadata-1;
/// the preloader0/0 is not accepted as this runtime identity.
pub(super) fn register(tree: &fdt::Fdt<'_>) -> Result<(), Error> {
    let root = tree.find_node("/").ok_or(Error::NotSupported)?;
    let node = tree
        .find_node("/soc/qcom,lpass@17300000")
        .ok_or(Error::NotSupported)?;
    let pas1_nodes = tree
        .all_nodes()
        .filter(|n| {
            property(n, "compatible", b"qcom,pil-tz-generic\0") && cells(n, "qcom,pas-id", &[1])
        })
        .count();
    let board = board(tree, &root);
    if !root
        .compatible()
        .is_some_and(|c| c.all().any(|s| s == "qcom,sdm845"))
        || !cells(&root, "qcom,msm-id", &[321, 0x20001])
        || board.is_none()
        || !property(&node, "compatible", b"qcom,pil-tz-generic\0")
        || !cells(&node, "reg", &[0x17300000, 0x100])
        || pas1_nodes != 1
        || !cells(&node, "qcom,pas-id", &[1])
        || !property(&node, "qcom,firmware-name", b"adsp\0")
        || node.property("qcom,pil-no-auth").is_some()
        || [
            "qcom,active-clock-names",
            "qcom,active-reg-names",
            "qcom,msm-bus,name",
            "qcom,mem-protect-id",
            "qcom,subsys-vmid",
            "qcom,pil-generic-irq-handler",
        ]
        .iter()
        .any(|n| node.property(n).is_some())
    {
        crate::println!("qcom-adsp-prepare: runtime inventory msm={:x?} board={:x?} PAS1 nodes={}",
            root.property("qcom,msm-id").map(|p| p.value),
            root.property("qcom,board-id").map(|p| p.value), pas1_nodes);
        return Err(Error::NotSupported);
    }
    let phandle = node
        .property("memory-region")
        .filter(|p| p.value.len() == 4)
        .and_then(|p| p.as_usize())
        .filter(|p| *p != 0)
        .ok_or(Error::NotSupported)?;
    let reserved = tree
        .find_node("/reserved-memory")
        .ok_or(Error::NotSupported)?;
    let mut matches = reserved
        .children()
        .filter(|n| n.property("phandle").and_then(|p| p.as_usize()) == Some(phandle));
    let region = matches.next().ok_or_else(|| {
        crate::println!("qcom-adsp-prepare: missing reserved-memory phandle {phandle:#x}");
        Error::NotSupported
    })?;
    if matches.next().is_some()
        || !property(&region, "no-map", b"")
        || !region.reg().is_some_and(|mut r| {
            r.next().is_some_and(|v| {
                v.starting_address as u64 == 0x8c500000 && v.size == Some(0x1a00000)
            }) && r.next().is_none()
        })
    {
        crate::println!("qcom-adsp-prepare: rejected reserved memory {} reg={:x?} no-map={}",
            region.name, region.property("reg").map(|p| p.value), property(&region, "no-map", b""));
        return Err(Error::NotSupported);
    }
    let mut admitted = ADMITTED.lock();
    if admitted.is_some() {
        return Err(Error::Busy);
    }
    *admitted = board;
    Ok(())
}
fn verify(
    process: &Arc<Process>,
    power: &LeaseArc,
    guard: &FiniteGuard,
    deadline: u64,
) -> Result<(), Error> {
    guard.verify_deadline(crate::time::now_ns(), deadline)?;
    power.verify_adsp_owner(process)?;
    guard.verify_deadline(crate::time::now_ns(), deadline)
}
fn map_error(e: qcom_audio::pas_prepare::Error) -> Error {
    use qcom_audio::pas_prepare::Error as E;
    match e {
        E::Deadline => Error::TimedOut,
        E::Unsupported | E::Transport(-4) => Error::NotSupported,
        E::Transport(_) | E::Secure(_) => Error::AccessDenied,
        E::State => Error::InvalidArgs,
        E::Uncertain => Error::Busy,
    }
}
impl InitializedSession {
    fn transaction(&self) -> Result<Transaction<'_>, Error> {
        self.executing
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| Error::Busy)?;
        Ok(Transaction { session: self })
    }
    fn check(&self, guard: &FiniteGuard, deadline: u64) -> Result<(), Error> {
        if self.quarantined.load(Ordering::Acquire) {
            return Err(Error::Busy);
        }
        verify(&self.process, &self.power, guard, deadline)?;
        if self.quarantined.load(Ordering::Acquire) {
            return Err(Error::Busy);
        }
        Ok(())
    }
    fn quarantine(&self) {
        self.quarantined.store(true, Ordering::Release);
        if let Ok(mut i) = self.transaction() {
            i.publication = Publication::Quarantined;
            i.sequence.quarantine();
        }
    }
    pub(crate) fn verify_owner(&self, process: &Arc<Process>) -> Result<(), Error> {
        if !Arc::ptr_eq(process, &self.process) {
            return Err(Error::AccessDenied);
        }
        let mut i = self.transaction()?;
        if i.publication != Publication::Published
            || i.receipt.is_none()
            || i.sequence.phase() != Phase::Initialized
        {
            return Err(Error::Busy);
        }
        let result = self.check(&i.guard, i.guard.deadline());
        if result.is_err() {
            self.quarantined.store(true, Ordering::Release);
            i.publication = Publication::Quarantined;
            i.sequence.quarantine();
        }
        result
    }
    /// Transfers this SAME retained guard/metadata/power session into a single
    /// Start transaction. No new ticket, reset, allocation or SMC occurs here.
    pub(super) fn claim_start(self: &Arc<Self>, process: &Arc<Process>) -> Result<StartCustody, Error> {
        if !Arc::ptr_eq(process,&self.process) {return Err(Error::AccessDenied)}
        let mut inner=self.transaction()?;
        if inner.publication!=Publication::Published || inner.receipt.is_none()
            || inner.sequence.phase()!=Phase::Initialized {return Err(Error::Busy)}
        if let Err(error)=self.check(&inner.guard,inner.guard.deadline()) {
            self.quarantined.store(true,Ordering::Release);
            inner.publication=Publication::Quarantined;
            return Err(error);
        }
        inner.publication=Publication::Starting;
        // Transfer exclusive CAS custody; it remains held until actual reset.
        // Safe borrowing of StartCustody serializes mutable secure-call access.
        core::mem::forget(inner);
        Ok(StartCustody {session:self.clone(),_not_sync:PhantomData})
    }
    fn execute(&self) -> Result<(), Error> {
        let mut i = self.transaction()?;
        let result = (|| {
            if i.publication != Publication::Preparing {
                return Err(Error::Busy);
            }
            for _ in 0..3 {
                crate::println!(
                    "qcom-adsp-prepare: phase={:?} checking held power/recovery",
                    i.sequence.phase()
                );
                self.check(&i.guard, i.guard.deadline())?;
                crate::println!(
                    "qcom-adsp-prepare: phase={:?} held power/recovery verified",
                    i.sequence.phase()
                );
                let call = i.sequence.begin(crate::time::now_ns()).map_err(map_error)?;
                let Inner { guard, backend, .. } = &mut *i;
                backend.execute(call, |deadline| self.check(guard, deadline))?;
                let Inner {
                    backend, sequence, ..
                } = &mut *i;
                sequence
                    .complete(backend.call()?, crate::time::now_ns())
                    .map_err(map_error)?;
            }
            if i.sequence.phase() != Phase::Initialized {
                return Err(Error::AccessDenied);
            }
            self.check(&i.guard, i.guard.deadline())?;
            let owned_metadata_address = self
                .metadata
                .dma_noncached_physical()
                .ok_or(Error::AccessDenied)?;
            i.receipt = Some(i.backend.initialized_return(owned_metadata_address)?);
            i.backend.release_definitive()?;
            i.publication = Publication::Initialized;
            Ok(())
        })();
        if let Err(error) = result {
            let diagnostic = i.backend.diagnostic();
            // A definitive refusal releases transport only, never lifecycle
            // custody. An unknown/unfinished continuation keeps the lane held.
            let _ = i.backend.release_definitive();
            self.quarantined.store(true, Ordering::Release);
            i.sequence.quarantine();
            i.publication = Publication::Quarantined;
            crate::println!(
                "qcom-adsp-prepare: failed {error:?} request={:?} state={:?} issued={} raw={:?}",
                diagnostic.request,
                diagnostic.state,
                diagnostic.issued,
                diagnostic.response
            );
            return Err(error);
        }
        let diagnostic = i.backend.diagnostic();
        crate::println!(
            "qcom-adsp-prepare: actual PAS1 InitImage and MemSetup issued; transport0/result0; initialized session retained raw={:?}",
            diagnostic.response
        );
        Ok(())
    }
}
/// Not Sync: no shared caller may read the guard while auth mutably accesses
/// another Inner field. Native StartSession adds its own non-spinning CAS.
pub(super) struct StartCustody {
    session: Arc<InitializedSession>,
    _not_sync: PhantomData<Cell<()>>,
}
pub(super) struct Authenticated {
    session: Arc<InitializedSession>,
    _reply: backend::AuthReturn,
}
impl StartCustody {
    fn inner(&self)->Result<&Inner,Error> {
        if !self.session.executing.load(Ordering::Acquire) || self.session.quarantined.load(Ordering::Acquire) {return Err(Error::Busy)}
        // SAFETY: construction retained the exclusive CAS, this owner is not
        // Sync, and mutable access requires &mut self (auth/publish only).
        let inner=unsafe{&*self.session.inner.get()};
        if !matches!(inner.publication,Publication::Starting|Publication::Running)
            || inner.receipt.is_none() || inner.sequence.phase()!=Phase::Initialized {return Err(Error::Busy)}
        Ok(inner)
    }
    pub(super) fn deadline(&self)->Result<u64,Error>{Ok(self.inner()?.guard.deadline())}
    pub(super) fn verify(&self)->Result<(),Error>{let i=self.inner()?;self.session.check(&i.guard,i.guard.deadline())}
    /// Guard + software custody only. Safe inside paging MMIO_LOCK: unlike the
    /// full AOP/power verifier it cannot call map_mmio or allocate a new mapping.
    pub(super) fn verify_mapping_window(&self)->Result<(),Error>{
        let i=self.inner()?;
        i.guard.verify_deadline(crate::time::now_ns(),i.guard.deadline())
    }
    pub(super) fn verify_process(&self,process:&Arc<Process>)->Result<(),Error>{
        if !Arc::ptr_eq(process,&self.session.process){return Err(Error::AccessDenied)}
        self.verify()
    }
    pub(super) fn image(&self)->Arc<Memory>{self.session._image.clone()}
    /// # Safety
    /// This exclusively held native Start has completed the exact sealed LOAD,
    /// published a genuinely new host429, captured peer443 baseline, and owns
    /// all three masked/quiet LPASS sources. No lock is held at this call.
    pub(super) unsafe fn auth(&mut self)->Result<Authenticated,Error>{
        self.verify()?;
        let address=self.session.metadata.dma_noncached_physical().ok_or(Error::AccessDenied)?;
        // SAFETY: &mut self is the only mutable view of exclusive Inner. The
        // verify closure receives a disjoint guard borrow and never re-enters
        // inner(), a spin lock or another SCM lane acquisition.
        let inner=unsafe{&mut*self.session.inner.get()};
        let result=(||{
            inner.backend.claim_auth_lane(address)?;
            let now=crate::time::now_ns();
            let deadline=now.saturating_add(qcom_audio::pas_prepare::CALL_BUDGET_NS).min(inner.guard.deadline());
            let call=qcom_audio::pas_prepare::Call::new(qcom_audio::pas_prepare::Request::AuthAndReset,now,deadline).map_err(map_error)?;
            let Inner{guard,backend,..}=inner;
            backend.execute(call,|deadline|self.session.check(guard,deadline))?;
            self.session.check(guard,deadline)?;
            let reply=backend.auth_return()?;
            backend.release_definitive()?;
            Ok(reply)
        })();
        match result {
            Ok(reply)=>Ok(Authenticated{session:self.session.clone(),_reply:reply}),
            Err(error)=>{
                let diagnostic=inner.backend.diagnostic();
                let _=inner.backend.release_definitive();
                self.session.quarantined.store(true,Ordering::Release);
                inner.publication=Publication::Quarantined;
                crate::println!("qcom-adsp-start: auth refused {error:?} request={:?} issued={} state={:?} raw={:?}",diagnostic.request,diagnostic.issued,diagnostic.state,diagnostic.response);
                Err(error)
            }
        }
    }
    /// # Safety
    /// Actual native caller owns Authenticated for this same session, freshly
    /// qualified host2 peer443 ready/fatal0, and all three masked IRQ bindings.
    /// This internal marker never publishes a userspace handle by itself.
    pub(super) unsafe fn mark_running(&mut self,auth:&Authenticated)->Result<(),Error>{
        self.verify()?;
        if !Arc::ptr_eq(&auth.session,&self.session){return Err(Error::AccessDenied)}
        // SAFETY: exclusive non-Sync owner, as in auth().
        let inner=unsafe{&mut*self.session.inner.get()};
        if inner.publication!=Publication::Starting{return Err(Error::Busy)}
        inner.publication=Publication::Running;
        Ok(())
    }
    pub(super) fn quarantine(&self){self.session.quarantined.store(true,Ordering::Release);}
}
impl Drop for StartCustody{
    fn drop(&mut self){
        // Never release the original ticket, metadata, power or exclusive CAS
        // on an uncertain native teardown. Static Initialized Arc pins them.
        self.quarantine();
    }
}
pub(crate) struct PendingInitialized {
    session: Arc<InitializedSession>,
    complete: bool,
}
impl PendingInitialized {
    pub(crate) fn session(&self) -> Arc<InitializedSession> {
        self.session.clone()
    }
    /// The SAME lifecycle ticket remains active. Publication neither completes
    /// the finite session nor pets/disarms/renews the whole-boot watchdog.
    pub(crate) fn complete_after_install(&mut self) -> Result<(), Error> {
        let mut i = self.session.transaction()?;
        if i.publication != Publication::Initialized
            || i.receipt.is_none()
            || i.sequence.phase() != Phase::Initialized
        {
            return Err(Error::Busy);
        }
        if let Err(e) = self.session.check(&i.guard, i.guard.deadline()) {
            self.session.quarantined.store(true, Ordering::Release);
            i.publication = Publication::Quarantined;
            i.sequence.quarantine();
            return Err(e);
        }
        i.publication = Publication::Published;
        self.complete = true;
        Ok(())
    }
}
impl Drop for PendingInitialized {
    fn drop(&mut self) {
        if !self.complete {
            self.session.quarantine();
        }
    }
}
/// Called only after exact syscall rights/kind validation. This entry still
/// checks the authority, real process-bound profile6 lease and actual guard.
pub(crate) fn prepare(
    process: &Arc<Process>,
    authority: &Resource,
    power: LeaseArc,
    image: Arc<Memory>,
) -> Result<PendingInitialized, Error> {
    if authority.kind != Kind::AdspPrepare {
        return Err(Error::WrongType);
    }
    if authority.base != 1 || authority.size != 1 {
        return Err(Error::AccessDenied);
    }
    let board = ADMITTED.lock().ok_or(Error::NotSupported)?;
    power.verify_adsp_owner(process)?;
    if !image.is_immutable() || image.writable() || image.size() != 8192 {
        return Err(Error::AccessDenied);
    }
    for index in 0..2 {
        let physical = image.page_phys(index);
        let end = physical.checked_add(4096).ok_or(Error::OutOfRange)?;
        if physical == 0 {
            return Err(Error::AccessDenied);
        }
        for (base, bytes) in [
            (0x8c500000, 0x1a00000),
            (0x86000000, 0x200000),
            (0x8df00000, 0x100000),
            (0x8e000000, 0x7800000),
            (0x96500000, 0x300000), // union of the Q and R MBA reservations
            (0x8c415000, 0x2000),
        ] {
            if physical < base + bytes && base < end {
                return Err(Error::AccessDenied);
            }
        }
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(8192).map_err(|_| Error::NoMemory)?;
    bytes.resize(8192, 0);
    image.read(0, &mut bytes)?;
    if bytes[7452..].iter().any(|&v| v != 0) {
        return Err(Error::InvalidArgs);
    }
    let firmware = qcom_audio::adsp::validate_metadata(&bytes[..7452]).map_err(|_| Error::InvalidArgs)?;
    if !board.allows(firmware) {
        return Err(Error::InvalidArgs);
    }
    let metadata = Arc::new(Memory::dma_noncached_in(8192, process.account.clone())?);
    metadata.write(0, &bytes)?;
    let address = metadata
        .dma_noncached_physical()
        .ok_or(Error::AccessDenied)?;
    let charge = process.account.reserve(512)?;
    USED.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .map_err(|_| Error::Busy)?;
    let mut backend = match backend::Backend::claim() {
        Ok(v) => v,
        Err(e) => {
            USED.store(false, Ordering::Release);
            return Err(e);
        }
    };
    let guard = match qcom_watchdog_runtime::borrow_adsp_lifecycle() {
        Ok(v) => v,
        Err(e) => {
            let _ = backend.release_definitive();
            return Err(e);
        }
    };
    let guard = ManuallyDrop::new(guard);
    let sequence = match Sequence::new(crate::time::now_ns(), guard.deadline(), address) {
        Ok(v) => v,
        Err(e) => {
            let _ = backend.release_definitive();
            return Err(map_error(e));
        }
    };
    let session = Arc::new(InitializedSession {
        process: process.clone(),
        power,
        _image: image,
        metadata,
        inner: UnsafeCell::new(Inner {
            guard,
            backend,
            sequence,
            receipt: None,
            publication: Publication::Preparing,
        }),
        executing: AtomicBool::new(false),
        quarantined: AtomicBool::new(false),
        _charge: charge,
    });
    // Pin before even the first convention-probe instruction. A stopped CPU or
    // stuck SMC cannot unwind or discard the actual owners/continuation lane.
    *RETAINED.lock() = Some(session.clone());
    crate::println!(
        "qcom-adsp-prepare: session pinned; fixed convention then InitImage and MemSetup"
    );
    session.execute()?;
    Ok(PendingInitialized {
        session,
        complete: false,
    })
}
// No initialized-session destructor clears DSP/SMEM, drops power or resets a core.
// The static Arc retains process/lease/guard/backend/charge until hardware reset.
#[cfg(test)]
#[path = "qcom_adsp_prepare_tests.rs"]
mod qcom_adsp_prepare_tests;
