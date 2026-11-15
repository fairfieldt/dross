//! Trusted finite user-publisher content attestation + private CPU copies only.
//! No kernel media reader, per-CDB proof, MSS/RFSA/SCM/service or payload export.
use super::{
    qcom_power::Lease,
    qcom_watchdog_runtime::{self, FiniteGuard},
};
use crate::{
    account::{Account, Charge},
    iommu::Domain,
    memory::Memory,
    process::Process,
    resource::{Kind, Resource},
};
use alloc::{sync::Arc, vec::Vec};
use core::{
    mem::ManuallyDrop,
    sync::atomic::{AtomicBool, Ordering},
};
use dross_abi::Error;
use spin::Mutex;
pub(crate) const IMAGE_BYTES: [u64; 4] = [2097152, 2097152, 2097152, 131072];
const COPY_NS: u64 = 250_000_000;
const CHUNK: usize = 65536;
static ZERO: [u8; 4096] = [0; 4096];
static ADMITTED: AtomicBool = AtomicBool::new(false);
static USED: AtomicBool = AtomicBool::new(false);
// Permanent actual process/power custody even if user closes its issuer. The Apps/UFS domain is held only until the
// seal succeeds (`PendingSeal::complete_after_install`): the backing is private CPU copies no device maps, so nothing
// after it needs the domain, and its owner (ufsd) can then release it to its next run (smmu.rs `release`). A
// failed or uncertain attempt keeps the domain for the boot, as before.
static ISSUER: Mutex<Option<Arc<Issuer>>> = Mutex::new(None);
static QUARANTINE: Mutex<Option<Arc<Backing>>> = Mutex::new(None);
#[derive(Clone, Copy, Eq, PartialEq)]
enum Phase {
    Pending,
    Bound,
    Copying,
    Sealed,
    Poisoned,
}
struct Inner {
    phase: Phase,
    guard: Option<FiniteGuard>,
}
pub(crate) struct Issuer {
    process: Arc<Process>,
    lease: Arc<Lease>,
    /// The publisher's Apps/UFS domain, until the seal succeeds.
    domain: Mutex<Option<Arc<Domain>>>,
    inner: Mutex<Inner>,
    _charge: Charge,
}
pub(crate) struct Backing {
    // Expected handset identity under trusted publisher attestation; never
    // presented as kernel-observed GPT or per-command provenance.
    _expected: qcom_rmtfs::metadata::Metadata<'static>,
    _issuer: Arc<Issuer>,
    images: ManuallyDrop<[Memory; 4]>,
    ready: AtomicBool,
    _charge: Charge,
}
impl Drop for Backing {
    fn drop(&mut self) {
        // No device mapping ever existed. Zero before releasing private CPU frames.
        for image in self.images.iter() {
            for at in (0..image.size()).step_by(4096) {
                if image.write(at, &ZERO).is_err() {
                    return;
                }
            }
        }
        unsafe { ManuallyDrop::drop(&mut self.images) }
    }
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
/// Exact runtime metadata, including lengths. ABL changes the preloader board
/// from 0/0 to observed 8/0; see results/oneplus-6/port-20261111/cold-metadata-1/.
fn admission_mask(tree: &fdt::Fdt<'_>) -> u8 {
    let root = tree.find_node("/");
    let ufs = tree.find_node("/soc/ufshc@1d84000");
    (if root.is_none() { 1 } else { 0 })
        | (if ufs.is_none() { 2 } else { 0 })
        | (if !root.as_ref().is_some_and(|n| {
            n.compatible()
                .is_some_and(|c| c.all().any(|s| s == "qcom,sdm845"))
        }) {
            4
        } else {
            0
        })
        | (if !root
            .as_ref()
            .is_some_and(|n| cells(n, "qcom,msm-id", &[321, 0x20001]))
        {
            8
        } else {
            0
        })
        | (if !root
            .as_ref()
            .is_some_and(|n| cells(n, "qcom,board-id", &[8, 0]))
        {
            16
        } else {
            0
        })
        | (if !ufs.as_ref().is_some_and(|n| {
            n.compatible()
                .is_some_and(|c| c.all().any(|s| s == "qcom,ufshc"))
        }) {
            32
        } else {
            0
        })
        | (if !ufs
            .as_ref()
            .is_some_and(|n| cells(n, "reg", &[0x1d84000, 0x2500]))
        {
            64
        } else {
            0
        })
}
fn diagnostic_property(label: &str, value: Option<&[u8]>) {
    let mut prefix = [0u8; 24];
    let bytes = value.unwrap_or(&[]);
    let n = bytes.len().min(prefix.len());
    prefix[..n].copy_from_slice(&bytes[..n]);
    let w = |i| u32::from_be_bytes(prefix[i..i + 4].try_into().unwrap());
    crate::println!(
        "rmtfs-meta: {label} p={} n={} {:08x} {:08x} {:08x} {:08x}",
        value.is_some() as u8,
        bytes.len(),
        w(0),
        w(4),
        w(8),
        w(12)
    );
    if bytes.len() > 16 {
        crate::println!("rmtfs-meta: {label}+16 {:08x} {:08x}", w(16), w(20));
    }
}
/// Bounded FDT bytes only, never a device/firmware/MMIO read. Prefixes are
/// capped at24 bytes; exact original lengths and presence remain observable.
pub(super) fn metadata_diagnostic(tree: &fdt::Fdt<'_>) {
    let root = tree.find_node("/");
    let ufs = tree.find_node("/soc/ufshc@1d84000");
    crate::println!(
        "rmtfs-meta: mask={:02x} root={} ufs={}",
        admission_mask(tree),
        root.is_some(),
        ufs.is_some()
    );
    diagnostic_property(
        "rc",
        root.as_ref()
            .and_then(|n| n.property("compatible"))
            .map(|p| p.value),
    );
    diagnostic_property(
        "msm",
        root.as_ref()
            .and_then(|n| n.property("qcom,msm-id"))
            .map(|p| p.value),
    );
    diagnostic_property(
        "board",
        root.as_ref()
            .and_then(|n| n.property("qcom,board-id"))
            .map(|p| p.value),
    );
    diagnostic_property(
        "uc",
        ufs.as_ref()
            .and_then(|n| n.property("compatible"))
            .map(|p| p.value),
    );
    diagnostic_property(
        "reg",
        ufs.as_ref()
            .and_then(|n| n.property("reg"))
            .map(|p| p.value),
    );
    if ufs.is_none() {
        if let Some(n) = tree.all_nodes().find(|n| {
            n.reg().is_some_and(|mut r| {
                r.next()
                    .is_some_and(|r| r.starting_address as u64 == 0x1d84000)
            })
        }) {
            diagnostic_property("candidate", Some(n.name.as_bytes()));
            diagnostic_property("candidate-reg", n.property("reg").map(|p| p.value));
        }
    }
}
/// Exact stock metadata; surrounding qcom registration additionally requires the
/// actual UFS DMA registration and profile1 power metadata before issuing grant.
pub(super) fn register(tree: &fdt::Fdt<'_>) -> Result<(), Error> {
    let mask = admission_mask(tree);
    if mask != 0 {
        crate::println!("qcom-rmtfs: admission refused mask={mask:02x}");
        return Err(Error::NotSupported);
    }
    ADMITTED.store(true, Ordering::Release);
    Ok(())
}

fn authority(a: &Resource) -> Result<(), Error> {
    if a.kind != Kind::RmtfsPublisher {
        return Err(Error::WrongType);
    }
    if a.base != 1 || a.size != 1 {
        return Err(Error::AccessDenied);
    }
    if !ADMITTED.load(Ordering::Acquire) {
        return Err(Error::NotSupported);
    }
    Ok(())
}
impl Issuer {
    fn owner(&self, p: &Arc<Process>) -> Result<(), Error> {
        if !Arc::ptr_eq(p, &self.process) {
            return Err(Error::AccessDenied);
        }
        self.lease.verify_rmtfs_source(p)?;
        self.domain.lock().as_ref().ok_or(Error::AccessDenied)?.verify_rmtfs_source()
    }
    fn poison(&self) {
        let guard = {
            let mut i = self.inner.lock();
            i.phase = Phase::Poisoned;
            i.guard.take()
        };
        drop(guard);
    }
    fn confirm_bind(&self) -> Result<(), Error> {
        let mut i = self.inner.lock();
        if i.phase != Phase::Pending {
            return Err(Error::AccessDenied);
        }
        let g = i.guard.as_ref().ok_or(Error::AccessDenied)?;
        g.verify_deadline(crate::time::now_ns(), g.deadline())?;
        self.owner(&self.process)?;
        g.verify_deadline(crate::time::now_ns(), g.deadline())?;
        i.phase = Phase::Bound;
        Ok(())
    }
}
pub(crate) struct PendingBind {
    issuer: Arc<Issuer>,
    completed: bool,
}
impl PendingBind {
    pub(crate) fn issuer(&self) -> Arc<Issuer> {
        self.issuer.clone()
    }
    /// Bind publishes custody; the SAME four-second guard stays active across
    /// trusted user reads. Only seal can hand that ticket back healthy.
    pub(crate) fn complete_after_install(&mut self) -> Result<(), Error> {
        self.issuer.confirm_bind()?;
        self.completed = true;
        Ok(())
    }
}
impl Drop for PendingBind {
    fn drop(&mut self) {
        if !self.completed {
            self.issuer.poison()
        }
    }
}
pub(crate) fn bind(
    p: &Arc<Process>,
    grant: &Resource,
    lease: Arc<Lease>,
    domain: Arc<Domain>,
) -> Result<PendingBind, Error> {
    authority(grant)?;
    lease.verify_rmtfs_source(p)?;
    domain.rmtfs_source_scope()?;
    let charge = p
        .account
        .reserve(core::mem::size_of::<Issuer>() as u64 + 64)?;
    // Deliberate one-ATTEMPT-per-boot policy: a provider/contention rejection
    // also burns this grant. Never infer a retry-safe epoch from an error.
    USED.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .map_err(|_| Error::AccessDenied)?;
    let guard = qcom_watchdog_runtime::borrow_rmtfs_snapshot()?;
    let issuer = Arc::new(Issuer {
        process: p.clone(),
        lease,
        domain: Mutex::new(Some(domain)),
        inner: Mutex::new(Inner {
            phase: Phase::Pending,
            guard: Some(guard),
        }),
        _charge: charge,
    });
    *ISSUER.lock() = Some(issuer.clone());
    let pending = PendingBind {
        issuer,
        completed: false,
    };
    {
        let i = pending.issuer.inner.lock();
        let g = i.guard.as_ref().ok_or(Error::AccessDenied)?;
        g.verify_deadline(crate::time::now_ns(), g.deadline())?;
        pending.issuer.owner(p)?;
    }
    Ok(pending)
}
struct Attempt {
    issuer: Arc<Issuer>,
    guard: Option<FiniteGuard>,
    complete: bool,
}
impl Attempt {
    fn verify(&self, deadline: u64) -> Result<(), Error> {
        self.guard
            .as_ref()
            .ok_or(Error::AccessDenied)?
            .verify_deadline(crate::time::now_ns(), deadline)
    }
    fn owners(&self, deadline: u64) -> Result<(), Error> {
        self.verify(deadline)?;
        self.issuer.owner(&self.issuer.process)?;
        self.verify(deadline)
    }
}
impl Drop for Attempt {
    fn drop(&mut self) {
        if !self.complete {
            self.issuer.poison();
            drop(self.guard.take());
        }
    }
}
struct Scratch {
    bytes: Vec<u8>,
    _charge: Charge,
}
impl Scratch {
    fn new(account: &Arc<Account>) -> Result<Self, Error> {
        let charge = account.reserve(CHUNK as u64 + 128)?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(CHUNK)
            .map_err(|_| Error::NoMemory)?;
        bytes.resize(CHUNK, 0);
        Ok(Self {
            bytes,
            _charge: charge,
        })
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        for b in &mut self.bytes {
            unsafe { core::ptr::write_volatile(b, 0) }
        }
    }
}
pub(crate) struct PendingSeal {
    copy_deadline: u64,
    attempt: Attempt,
    backing: Arc<Backing>,
}
impl PendingSeal {
    pub(crate) fn backing(&self) -> Arc<Backing> {
        self.backing.clone()
    }
    pub(crate) fn complete_after_install(&mut self) -> Result<(), Error> {
        self.attempt.owners(self.copy_deadline)?;
        self.attempt
            .guard
            .as_mut()
            .ok_or(Error::AccessDenied)?
            .complete_after_healthy_operation()?;
        self.attempt.issuer.inner.lock().phase = Phase::Sealed;
        self.backing.ready.store(true, Ordering::Release);
        self.attempt.complete = true;
        // Sealed: the domain goes back to its owner alone (its own handle keeps it until it closes).
        let domain = self.attempt.issuer.domain.lock().take();
        drop(domain);
        Ok(())
    }
}
impl Drop for PendingSeal {
    fn drop(&mut self) {
        if !self.attempt.complete {
            *QUARANTINE.lock() = Some(self.backing.clone());
        }
    }
}
pub(crate) fn seal(
    p: &Arc<Process>,
    issuer: Arc<Issuer>,
    sources: [Arc<Memory>; 4],
) -> Result<PendingSeal, Error> {
    if !Arc::ptr_eq(p, &issuer.process) {
        return Err(Error::AccessDenied);
    }
    for (m, n) in sources.iter().zip(IMAGE_BYTES) {
        if !m.is_private_output(n) {
            return Err(Error::AccessDenied);
        }
    }
    let guard = {
        let mut i = issuer.inner.lock();
        if i.phase != Phase::Bound {
            return Err(Error::AccessDenied);
        }
        let guard = i.guard.take().ok_or(Error::AccessDenied)?;
        i.phase = Phase::Copying;
        guard
    };
    let attempt = Attempt {
        issuer,
        guard: Some(guard),
        complete: false,
    };
    let start = crate::time::now_ns();
    let whole = attempt.guard.as_ref().unwrap().deadline();
    if whole.checked_sub(start).is_none_or(|left| left < COPY_NS) {
        return Err(Error::TimedOut);
    }
    let copy_deadline = start
        .checked_add(COPY_NS)
        .ok_or(Error::OutOfRange)?
        .min(whole);
    attempt.owners(copy_deadline)?;
    // All outputs/account/scratch allocations precede the first source read.
    let charge = p.account.reserve(
        (core::mem::size_of::<Backing>() + 4 * core::mem::size_of::<Memory>() + 128) as u64,
    )?;
    let mut outputs = Vec::new();
    outputs.try_reserve_exact(4).map_err(|_| Error::NoMemory)?;
    for bytes in IMAGE_BYTES {
        attempt.verify(copy_deadline)?;
        outputs.push(Memory::anonymous_preemptible(
            bytes,
            false,
            false,
            p.account.clone(),
        )?);
    }
    let mut scratch = Scratch::new(&p.account)?;
    attempt.owners(copy_deadline)?;
    let images: [Memory; 4] = outputs.try_into().map_err(|_| Error::InvalidArgs)?;
    let backing = Arc::new(Backing {
        _expected: qcom_rmtfs::metadata::CAPTURED,
        _issuer: attempt.issuer.clone(),
        images: ManuallyDrop::new(images),
        ready: AtomicBool::new(false),
        _charge: charge,
    });
    let pending = PendingSeal {
        attempt,
        backing,
        copy_deadline,
    };
    // From the first source read onward every private copy is owned by the
    // pending publication, whose Drop retains it if any result is uncertain.
    for (src, dst) in sources.iter().zip(pending.backing.images.iter()) {
        for at in (0..src.size()).step_by(CHUNK) {
            pending.attempt.verify(copy_deadline)?;
            let n = (src.size() - at).min(CHUNK as u64) as usize;
            src.read(at, &mut scratch.bytes[..n])?;
            dst.write(at, &scratch.bytes[..n])?;
        }
    }
    pending.attempt.owners(copy_deadline)?;
    Ok(pending)
}

#[path="qcom_rmtfs_attachment.rs"]pub(crate) mod attachment;
