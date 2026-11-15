//! Unregistered one-shot sealed-Backing attachment. Intended child of qcom_rmtfs.
//! No service advertisement, SMC or storage operation is implemented here.
use super::super::{
    qcom_mss_session::wlfw::rfsa::{Buffer, ReadyReceipt},
    qcom_watchdog_runtime::FiniteGuard,
};
use super::{Backing, IMAGE_BYTES, Phase};
use crate::{account::Charge, process::Process};
use alloc::{sync::Arc, vec::Vec};
use core::{
    mem::ManuallyDrop,
    sync::atomic::{AtomicU8, Ordering},
};
use dross_abi::Error;
use qcom_rmtfs::{image::Images, plan::Geometry, service::Service};
use spin::Mutex;
const PREPARING: u8 = 0;
const PREPARED: u8 = 1;
const BOUND: u8 = 2;
const TAKEN: u8 = 3;
const PUBLISHED: u8 = 4;
const POISONED: u8 = 255;
// One global native MSS/discovery attempt. Every duplicate shares this claim;
// no global slot/backing mutex is held during MSS/power/guard operations.
static CLAIM: Mutex<Option<Arc<Claim>>> = Mutex::new(None);
const CPU_BUDGET_NS: u64 = 250_000_000;
// Fixed96MiB accounts baseline6.125MiB+overlays64MiB+bitmap128KiB+bounce2MiB,
// scratch64KiB+Model retained/read/write/replay segments and bounded queues.
const RUNTIME_BYTES: u64 = 96 * 1024 * 1024;
pub(crate) struct Claim {
    backing: Arc<Backing>,
    process: Arc<Process>,
    phase: AtomicU8,
    service: Mutex<ManuallyDrop<Option<Service>>>,
    buffer: Mutex<Option<Arc<Buffer>>>,
    _charge: Charge,
}
struct Baselines([Vec<u8>; 4]);
impl Drop for Baselines {
    fn drop(&mut self) {
        for v in &mut self.0 {
            for b in v.iter_mut() {
                unsafe { core::ptr::write_volatile(b, 0) }
            }
        }
        core::sync::atomic::compiler_fence(Ordering::SeqCst);
    }
}
fn check_time(end: u64) -> Result<(), Error> {
    if crate::time::now_ns() >= end {
        Err(Error::TimedOut)
    } else {
        Ok(())
    }
}
fn mapped(_: qcom_rmtfs::Error) -> Error {
    Error::NoMemory
}
/// The backing was published whole. The process using it need not be the one that published it: the UFS owner
/// (ufsd) reads and seals the NV images, and the modem owner, which holds the WLFW authority and started MSS, attaches
/// them. Sealed copies are private CPU memory that no device maps, so nothing of the publisher's is needed any more.
fn sealed(backing: &Backing) -> Result<(), Error> {
    if !backing.ready.load(Ordering::Acquire)
        || backing._issuer.inner.lock().phase != Phase::Sealed
    {
        return Err(Error::AccessDenied);
    }
    Ok(())
}
impl Claim {
    pub(crate) fn prepare(
        process: &Arc<Process>,
        backing: Arc<Backing>,
    ) -> Result<Arc<Self>, Error> {
        if !backing.ready.load(Ordering::Acquire) {
            return Err(Error::AccessDenied);
        }
        sealed(&backing)?;
        let charge = process.account.reserve(RUNTIME_BYTES)?;
        let claim = Arc::new(Self {
            backing,
            process: process.clone(),
            phase: AtomicU8::new(PREPARING),
            service: Mutex::new(ManuallyDrop::new(None)),
            buffer: Mutex::new(None),
            _charge: charge,
        });
        {
            let mut slot = CLAIM.lock();
            if slot.is_some() {
                return Err(Error::AccessDenied);
            }
            *slot = Some(claim.clone());
        }
        let result = (|| {
            let end = crate::time::now_ns().saturating_add(CPU_BUDGET_NS);
            let mut inputs = Baselines(core::array::from_fn(|_| Vec::new()));
            for (index, bytes) in IMAGE_BYTES.into_iter().enumerate() {
                check_time(end)?;
                inputs.0[index]
                    .try_reserve_exact(bytes as usize)
                    .map_err(|_| Error::NoMemory)?;
                inputs.0[index].resize(bytes as usize, 0);
                for at in (0..bytes as usize).step_by(65536) {
                    check_time(end)?;
                    let n = (bytes as usize - at).min(65536);
                    claim.backing.images[index]
                        .read(at as u64, &mut inputs.0[index][at..at + n])?;
                }
            }
            let images = Images::new(core::mem::replace(
                &mut inputs.0,
                core::array::from_fn(|_| Vec::new()),
            ))
            .map_err(mapped)?;
            check_time(end)?;
            let service = Service::prepare(images).map_err(mapped)?;
            check_time(end)?;
            sealed(&claim.backing)?;
            **claim.service.lock() = Some(service);
            claim.phase.store(PREPARED, Ordering::Release);
            Ok(())
        })();
        if let Err(e) = result {
            claim.poison();
            return Err(e);
        }
        Ok(claim)
    }
    pub(crate) fn bind(
        &self,
        process: &Arc<Process>,
        buffer: Arc<Buffer>,
        guard: &FiniteGuard,
    ) -> Result<(), Error> {
        if !Arc::ptr_eq(process, &self.process) || self.phase.load(Ordering::Acquire) != PREPARED {
            return Err(Error::AccessDenied);
        }
        // Retain actual assigned buffer even if a following observation fails.
        *self.buffer.lock() = Some(buffer.clone());
        let result = (|| {
            let base = buffer.geometry(process, guard)?;
            sealed(&self.backing)?;
            let mut slot = self.service.lock();
            let service = slot.as_mut().ok_or(Error::AccessDenied)?;
            service
                .install_geometry(Geometry::new(u64::from(base)).map_err(mapped)?)
                .map_err(mapped)?;
            self.phase
                .compare_exchange(PREPARED, BOUND, Ordering::AcqRel, Ordering::Acquire)
                .map_err(|_| Error::AccessDenied)?;
            Ok(())
        })();
        if result.is_err() {
            self.poison()
        }
        result
    }
    pub(crate) fn take(&self) -> Result<Service, Error> {
        self.phase
            .compare_exchange(BOUND, TAKEN, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| Error::AccessDenied)?;
        self.service.lock().take().ok_or(Error::AccessDenied)
    }
    /// Must consume a receipt from the actual currently borrowed MSS Owned+guard;
    /// this performs no global RETAINED re-lock or caller-selected epoch check.
    pub(crate) fn complete(&self, receipt: ReadyReceipt<'_>) -> Result<(), Error> {
        let buffer = self.buffer.lock().clone().ok_or(Error::AccessDenied)?;
        let result = (|| {
            receipt.validate(&buffer, &self.process)?;
            sealed(&self.backing)?;
            self.phase
                .compare_exchange(TAKEN, PUBLISHED, Ordering::AcqRel, Ordering::Acquire)
                .map_err(|_| Error::AccessDenied)?;
            Ok(())
        })();
        if result.is_err() {
            self.poison()
        }
        result
    }
    pub(crate) fn poison(&self) {
        self.phase.store(POISONED, Ordering::Release);
        if let Some(service) = self.service.lock().as_mut() {
            use wcn3990::file_service::Services;
            service.quarantine();
        }
    }
}
