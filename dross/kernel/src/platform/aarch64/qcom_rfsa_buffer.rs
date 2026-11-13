// SPDX-License-Identifier: GPL-2.0-only
//! Unregistered fixed RFSA buffer factory, intended as a qcom_wlfw child.
//! No ABI, service advertisement, user mapping or raw-address operation.
use super::super::super::{
    qcom_power::LeaseArc, qcom_scm::Serialization, qcom_watchdog_runtime::FiniteGuard,
};
use super::{Owned, Process, RETAINED, asset, live, mss_error};
use crate::memory::Memory;
use alloc::sync::Arc;
use core::{
    mem::ManuallyDrop,
    sync::atomic::{AtomicBool, Ordering},
};
use dross_abi::Error;
use spin::Mutex;
#[path = "qcom_rfsa_transaction.rs"]
mod transaction;
#[path = "../../../../../driver/qcom-rmtfs/src/shared.rs"]
mod wire;
pub(crate) fn transaction_busy() -> bool {
    transaction::busy()
}
static USED: AtomicBool = AtomicBool::new(false);
static RETAINED_BUFFER: Mutex<Option<Arc<Buffer>>> = Mutex::new(None);
/// FDT-only opaque admission, independently of actual current MSS ownership.
#[derive(Clone, Copy)]
pub(super) struct Metadata(());
impl Metadata {
    pub(super) fn admit(tree: &fdt::Fdt<'_>) -> Result<Self, Error> {
        let n = tree
            .find_node("/soc/qcom,rmtfs_sharedmem@0")
            .ok_or(Error::NotSupported)?;
        for (key, value) in [
            ("compatible", &b"qcom,sharedmem-uio\0"[..]),
            ("reg", &[0, 0, 0, 0, 0, 0x20, 0, 0][..]),
            ("reg-names", &b"rmtfs\0"[..]),
            ("qcom,client-id", &[0, 0, 0, 1][..]),
            ("qcom,guard-memory", &[][..]),
        ] {
            if n.property(key).is_none_or(|p| p.value != value) {
                return Err(Error::NotSupported);
            }
        }
        Ok(Self(()))
    }
}
/// All three pins survive forever after first issue, including a known rejection:
/// no reset/reclaim lifetime is inferred from transport return. The two padding
/// pages are not assigned to Q6. They are XPU separation, not unmapped EL1 guards.
pub(crate) struct Buffer {
    process: Arc<Process>,
    epoch: u64,
    _power: ManuallyDrop<LeaseArc>,
    _firmware: ManuallyDrop<Arc<asset::Asset>>,
    memory: ManuallyDrop<Arc<Memory>>,
    descriptor: ManuallyDrop<Arc<Memory>>,
    interior: u64,
    issued: AtomicBool,
    ready: AtomicBool,
}
impl Drop for Buffer {
    fn drop(&mut self) {
        if !self.issued.load(Ordering::Acquire) {
            unsafe {
                ManuallyDrop::drop(&mut self.memory);
                ManuallyDrop::drop(&mut self.descriptor);
                ManuallyDrop::drop(&mut self._power);
                ManuallyDrop::drop(&mut self._firmware);
            }
        }
    }
}
fn mapped(e: wire::Error) -> Error {
    match e {
        wire::Error::Range => Error::InvalidArgs,
        wire::Error::Deadline => Error::TimedOut,
        wire::Error::Rejected => Error::AccessDenied,
        _ => Error::Busy,
    }
}
fn at<T>(stage: &str, result: Result<T, Error>) -> Result<T, Error> {
    result.inspect_err(|e| {
        crate::println!("qcom-rfsa: refused {stage} {e:?}");
    })
}
fn current<T>(
    process: &Arc<Process>,
    epoch: Option<u64>,
    guard: &FiniteGuard,
    f: impl FnOnce(u64, LeaseArc) -> Result<T, Error>,
) -> Result<T, Error> {
    guard.verify_deadline(crate::time::now_ns(), guard.deadline())?;
    if transaction_busy() {
        return Err(Error::Busy);
    }
    let mut retained = RETAINED.lock();
    if transaction_busy() {
        return Err(Error::Busy);
    }
    let mss = retained.as_mut().ok_or_else(|| {
        if transaction_busy() {
            Error::Busy
        } else {
            Error::AccessDenied
        }
    })?;
    if epoch.is_some_and(|e| e != mss.epoch) {
        return Err(Error::AccessDenied);
    }
    let backend = mss.startup.running_backend().map_err(mss_error)?;
    live(&mut backend.owned, process)?;
    let result = f(mss.epoch, backend.owned.power.clone())?;
    live(&mut backend.owned, process)?;
    guard.verify_deadline(crate::time::now_ns(), guard.deadline())?;
    Ok(result)
}
/// Called only by a future reviewed discovery attachment: mandatory exact typed
/// immutable OEM asset is retained before allocation/SCM. Actual authenticated
/// MSS epoch is obtained from RETAINED, never supplied by a caller. The borrowed
/// finite discovery guard must remain alive through protocol use/publication.
pub(super) fn acquire(
    _: &Metadata,
    process: &Arc<Process>,
    firmware: Arc<asset::Asset>,
    guard: &FiniteGuard,
) -> Result<Arc<Buffer>, Error> {
    let (epoch, power) = at(
        "current authenticated MSS",
        current(process, None, guard, |e, p| Ok((e, p))),
    )?;
    if USED
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err(Error::Busy);
    }
    // Fresh owned pool allocations are zeroed/private NC and have no WB alias.
    // This is not a claim about inherited firmware RAM's initial ownership.
    let memory = Arc::new(Memory::dma_noncached_in(
        wire::OWNED_BYTES,
        process.account.clone(),
    )?);
    let descriptor = Arc::new(at(
        "private SCM descriptor",
        Memory::dma_noncached_in(4096, process.account.clone()),
    )?);
    if !memory.is_dma_noncached() || !descriptor.is_dma_noncached() {
        return Err(Error::AccessDenied);
    }
    let plan = wire::Plan::new(
        memory.dma_noncached_physical().ok_or(Error::AccessDenied)?,
        memory.size(),
        descriptor
            .dma_noncached_physical()
            .ok_or(Error::AccessDenied)?,
    )
    .map_err(mapped)?;
    at("SCM descriptor staging", descriptor.write(0, plan.bytes()))?;
    let buffer = Arc::new(Buffer {
        process: process.clone(),
        epoch,
        _power: ManuallyDrop::new(power),
        _firmware: ManuallyDrop::new(firmware),
        memory: ManuallyDrop::new(memory),
        descriptor: ManuallyDrop::new(descriptor),
        interior: plan.interior(),
        issued: AtomicBool::new(false),
        ready: AtomicBool::new(false),
    });
    *RETAINED_BUFFER.lock() = Some(buffer.clone());
    // Move the exact owner into CAS-exclusive static custody. No spinmutex
    // spans preemptible SCM; uncertainty never restores or drops the owner.
    let mut transaction = at(
        "exclusive MSS transaction",
        transaction::Transaction::begin(process, epoch, guard),
    )?;
    let result = (|| {
        let mut call =
            wire::Call::new(plan, crate::time::now_ns(), guard.deadline()).map_err(mapped)?;
        let lane = Serialization::acquire().map_err(|_| Error::Busy)?;
        let result = (|| {
            loop {
                transaction.verify()?;
                let Some(mut frame) = call.next(crate::time::now_ns()).map_err(mapped)? else {
                    break;
                };
                buffer.issued.store(true, Ordering::Release);
                unsafe { invoke(&mut frame) };
                call.returned(frame, crate::time::now_ns())
                    .map_err(mapped)?;
            }
            if !call.shared() {
                return Err(Error::Busy);
            }
            Ok(())
        })();
        if result.is_err() {
            let response = call.last_response();
            crate::println!(
                "qcom-rfsa: assignment {result:?} frames={} a0={:016x} a1={:016x} returned={}",
                call.frames(),
                response.map_or(0, |r| r[0]),
                response.map_or(0, |r| r[1]),
                response.is_some()
            );
        }
        if call.lane_releasable() {
            unsafe { lane.release_definitive() }
        }
        result
    })();
    at("shared receipt", result)?;
    at("restore same MSS epoch", transaction.complete())?;
    buffer.ready.store(true, Ordering::Release);
    Ok(buffer)
}
/// Cannot be constructed outside this child. Its lifetime retains the actual
/// MSS backend borrow and guard, so no global lock is reacquired at publication.
pub(crate) struct ReadyReceipt<'a> {
    buffer: &'a Buffer,
    owned: &'a mut Owned,
    process: &'a Arc<Process>,
    guard: &'a FiniteGuard,
    deadline: u64,
}
impl ReadyReceipt<'_> {
    pub(crate) fn validate(
        self,
        buffer: &Arc<Buffer>,
        process: &Arc<Process>,
    ) -> Result<(), Error> {
        if !core::ptr::eq(self.buffer, Arc::as_ptr(buffer)) || !Arc::ptr_eq(self.process, process) {
            return Err(Error::AccessDenied);
        }
        self.buffer
            .verify_owned(self.owned, process, self.guard, self.deadline)
    }
}

impl Buffer {
    /// Actual receipt only, no bare epoch/address exported. Future service code
    /// must recheck this around every operation and retain this guard/session.
    pub(super) fn verify(&self, process: &Arc<Process>, guard: &FiniteGuard) -> Result<(), Error> {
        if !Arc::ptr_eq(process, &self.process) || !self.ready.load(Ordering::Acquire) {
            return Err(Error::AccessDenied);
        }
        current(process, Some(self.epoch), guard, |_, _| Ok(()))
    }
    pub(crate) fn geometry(
        &self,
        process: &Arc<Process>,
        guard: &FiniteGuard,
    ) -> Result<u32, Error> {
        self.verify(process, guard)?;
        Ok(self.interior as u32)
    }
    /// The caller already holds the actual RETAINED lifecycle lock. Never
    /// re-lock it here; Owned is the private real running backend borrow.
    pub(super) fn verify_owned(
        &self,
        owned: &mut Owned,
        process: &Arc<Process>,
        guard: &FiniteGuard,
        deadline: u64,
    ) -> Result<(), Error> {
        if !self.ready.load(Ordering::Acquire)
            || !Arc::ptr_eq(process, &self.process)
            || owned.epoch != self.epoch
        {
            return Err(Error::AccessDenied);
        }
        guard.verify_deadline(crate::time::now_ns(), deadline)?;
        live(owned, process)?;
        guard.verify_deadline(crate::time::now_ns(), deadline)
    }
    fn range(offset: usize, bytes: usize) -> Result<u64, Error> {
        if bytes > 65536
            || offset
                .checked_add(bytes)
                .is_none_or(|end| end > wire::INTERIOR_BYTES as usize)
        {
            return Err(Error::InvalidArgs);
        }
        Ok(wire::PAGE + offset as u64)
    }
    pub(super) fn receipt_owned<'a>(
        &'a self,
        owned: &'a mut Owned,
        process: &'a Arc<Process>,
        guard: &'a FiniteGuard,
        deadline: u64,
    ) -> Result<ReadyReceipt<'a>, Error> {
        self.verify_owned(owned, process, guard, deadline)?;
        Ok(ReadyReceipt {
            buffer: self,
            owned,
            process,
            guard,
            deadline,
        })
    }
    /// Between full checks: this buffer is still ready, for this process and epoch, inside the request's window.
    /// Reads no device and no shared memory; the full check (`verify_owned`) does.
    fn quick(&self, owned: &Owned, process: &Arc<Process>, deadline: u64) -> Result<(), Error> {
        if !self.ready.load(Ordering::Acquire)
            || !Arc::ptr_eq(process, &self.process)
            || owned.epoch != self.epoch
            || crate::time::now_ns() >= deadline
        {
            return Err(Error::AccessDenied);
        }
        Ok(())
    }
    /// `full` makes the access verify ownership before and after it (`verify_owned`); otherwise `quick`.
    pub(super) fn read_owned(
        &self,
        owned: &mut Owned,
        process: &Arc<Process>,
        guard: &FiniteGuard,
        deadline: u64,
        offset: usize,
        out: &mut [u8],
        full: bool,
    ) -> Result<(), Error> {
        let at = Self::range(offset, out.len())?;
        if full { self.verify_owned(owned, process, guard, deadline)? } else { self.quick(owned, process, deadline)? }
        self.memory.read(at, out)?;
        if full { self.verify_owned(owned, process, guard, deadline) } else { self.quick(owned, process, deadline) }
    }
    pub(super) fn write_owned(
        &self,
        owned: &mut Owned,
        process: &Arc<Process>,
        guard: &FiniteGuard,
        deadline: u64,
        offset: usize,
        bytes: &[u8],
        full: bool,
    ) -> Result<(), Error> {
        let at = Self::range(offset, bytes.len())?;
        if full { self.verify_owned(owned, process, guard, deadline)? } else { self.quick(owned, process, deadline)? }
        self.memory.write(at, bytes)?;
        if full { self.verify_owned(owned, process, guard, deadline) } else { self.quick(owned, process, deadline) }
    }
}
#[cfg(not(test))]
unsafe fn invoke(frame: &mut [u64; 8]) {
    let saved_daif: u64;
    // Matching standard R11 scm_call2 requires preemptible caller context.
    // CAS-private transaction holds no spinmutex here. Never use a scheduler
    // preemption_window while custody is locked; restore exact caller flags.
    unsafe {
        core::arch::asm!("mrs {saved}, daif","msr daifclr, #3","isb",saved=out(reg)saved_daif,options(nostack));
        core::arch::asm!("smc #0",inlateout("x0")frame[0],inlateout("x1")frame[1],inlateout("x2")frame[2],inlateout("x3")frame[3],inlateout("x4")frame[4],inlateout("x5")frame[5],inlateout("x6")frame[6],inlateout("x7")frame[7],clobber_abi("C"),options(nostack));
        core::arch::asm!("msr daif, {saved}","isb",saved=in(reg)saved_daif,options(nostack));
    }
}
#[cfg(test)]
unsafe fn invoke(frame: &mut [u64; 8]) {
    crate::fixture::invoke(frame)
}
