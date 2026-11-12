// SPDX-License-Identifier: GPL-2.0-only
//! One fixed PREPARE -> PAS1 Shutdown -> opaque stopped session, retained until
//! reset. No START, firmware, DSP/SMEM/IPC/lock3/MMIO mapping or IRQ operation.
use super::{
    qcom_power::LeaseArc,
    qcom_watchdog_runtime::{self, FiniteGuard},
};
#[path = "qcom_adsp_stop_backend.rs"]
mod backend;
use crate::{
    account::Charge,
    process::Process,
    resource::{Kind, Resource},
};
use alloc::sync::Arc;
use core::{
    cell::UnsafeCell,
    mem::ManuallyDrop,
    ops::{Deref, DerefMut},
    sync::atomic::{AtomicBool, Ordering},
};
use dross_abi::Error;
use qcom_audio::pas_stop::{Phase, Sequence};
use spin::Mutex;
static ADMITTED: AtomicBool = AtomicBool::new(false);
static USED: AtomicBool = AtomicBool::new(false);
static RETAINED: Mutex<Option<Arc<StoppedSession>>> = Mutex::new(None);
/// Fixed two-handle boundary. No address, PAS selector, size, timer or optional
/// operands exist. Object kind/rights checks follow under the handle-table lock.
pub(crate) fn input_handles(args: [u64; 6]) -> Result<(u32, u32), Error> {
    if args[2..].iter().any(|&word| word != 0) || args[0] == args[1] {
        return Err(Error::InvalidArgs);
    }
    let authority = u32::try_from(args[0]).map_err(|_| Error::BadHandle)?;
    let lease = u32::try_from(args[1]).map_err(|_| Error::BadHandle)?;
    Ok((authority, lease))
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Publication {
    Preparing,
    Stopped,
    Published,
    Quarantined,
}
struct Inner {
    guard: ManuallyDrop<FiniteGuard>,
    backend: backend::Backend,
    sequence: Sequence,
    receipt: Option<backend::ShutdownReturn>,
    publication: Publication,
}
pub(crate) struct StoppedSession {
    process: Arc<Process>,
    power: LeaseArc,
    inner: UnsafeCell<Inner>,
    executing: AtomicBool,
    quarantined: AtomicBool,
    _charge: Charge,
}
// The static session pins every owner. Inner is accessed only through the
// non-spinning exclusive transaction below. Contenders return Busy, including
// an observer scheduled on the same CPU while secure work is preemptible.
unsafe impl Send for StoppedSession {}
unsafe impl Sync for StoppedSession {}
struct Transaction<'a> {
    session: &'a StoppedSession,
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
/// Metadata only. A power profile or a generic/no-auth PIL node is not shutdown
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
    if !root
        .compatible()
        .is_some_and(|c| c.all().any(|s| s == "qcom,sdm845"))
        || !cells(&root, "qcom,msm-id", &[321, 0x20001])
        || !cells(&root, "qcom,board-id", &[8, 0])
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
    let region = matches.next().ok_or(Error::NotSupported)?;
    if matches.next().is_some()
        || !property(&region, "no-map", b"")
        || !region.reg().is_some_and(|mut r| {
            r.next().is_some_and(|v| {
                v.starting_address as u64 == 0x8c500000 && v.size == Some(0x1a00000)
            }) && r.next().is_none()
        })
    {
        return Err(Error::NotSupported);
    }
    if ADMITTED.swap(true, Ordering::AcqRel) {
        return Err(Error::Busy);
    }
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
fn map_error(e: qcom_audio::pas_stop::Error) -> Error {
    use qcom_audio::pas_stop::Error as E;
    match e {
        E::Deadline => Error::TimedOut,
        E::Unsupported | E::Transport(-4) => Error::NotSupported,
        E::Transport(_) | E::Secure(_) => Error::AccessDenied,
        E::State => Error::InvalidArgs,
        E::Uncertain => Error::Busy,
    }
}
impl StoppedSession {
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
            || i.sequence.phase() != Phase::Stopped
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
    fn execute(&self) -> Result<(), Error> {
        let mut i = self.transaction()?;
        let result = (|| {
            if i.publication != Publication::Preparing {
                return Err(Error::Busy);
            }
            for _ in 0..2 {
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
                backend.execute(call, |deadline| {
                    self.check(guard, deadline)
                })?;
                let Inner {
                    backend, sequence, ..
                } = &mut *i;
                sequence
                    .complete(backend.call()?, crate::time::now_ns())
                    .map_err(map_error)?;
            }
            if i.sequence.phase() != Phase::Stopped {
                return Err(Error::AccessDenied);
            }
            self.check(&i.guard, i.guard.deadline())?;
            i.receipt = Some(i.backend.shutdown_return()?);
            i.backend.release_definitive()?;
            i.publication = Publication::Stopped;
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
            "qcom-adsp-prepare: actual PAS1 shutdown issued; transport0/result0; stopped session retained raw={:?}",
            diagnostic.response
        );
        Ok(())
    }
}
pub(crate) struct PendingStopped {
    session: Arc<StoppedSession>,
    complete: bool,
}
impl PendingStopped {
    pub(crate) fn session(&self) -> Arc<StoppedSession> {
        self.session.clone()
    }
    /// The SAME lifecycle ticket remains active. Publication neither completes
    /// the finite session nor pets/disarms/renews the whole-boot watchdog.
    pub(crate) fn complete_after_install(&mut self) -> Result<(), Error> {
        let mut i = self.session.transaction()?;
        if i.publication != Publication::Stopped
            || i.receipt.is_none()
            || i.sequence.phase() != Phase::Stopped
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
impl Drop for PendingStopped {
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
) -> Result<PendingStopped, Error> {
    if authority.kind != Kind::AdspPrepare {
        return Err(Error::WrongType);
    }
    if authority.base != 1 || authority.size != 1 {
        return Err(Error::AccessDenied);
    }
    if !ADMITTED.load(Ordering::Acquire) {
        return Err(Error::NotSupported);
    }
    power.verify_adsp_owner(process)?;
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
    let sequence = match Sequence::new(crate::time::now_ns(), guard.deadline()) {
        Ok(v) => v,
        Err(e) => {
            let _ = backend.release_definitive();
            return Err(map_error(e));
        }
    };
    let session = Arc::new(StoppedSession {
        process: process.clone(),
        power,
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
    crate::println!("qcom-adsp-prepare: session pinned; fixed convention then shutdown");
    session.execute()?;
    Ok(PendingStopped {
        session,
        complete: false,
    })
}
// No stopped-session destructor clears DSP/SMEM, drops power or resets a core.
// The static Arc retains process/lease/guard/backend/charge until hardware reset.
#[cfg(test)]
#[path = "qcom_adsp_stop_tests.rs"]
mod qcom_adsp_stop_tests;
