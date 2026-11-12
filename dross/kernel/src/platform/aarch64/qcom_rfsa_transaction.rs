//! One fixed RFSA startup transaction. No spinlock spans preemptible SCM.
use super::super::super::super::qcom_watchdog_runtime::FiniteGuard;
use super::super::super::{RETAINED, Session};
use super::super::{Process, live, mss_error};
use alloc::{boxed::Box, sync::Arc};
use core::{
    cell::UnsafeCell,
    marker::PhantomData,
    sync::atomic::{AtomicU8, Ordering},
};
use dross_abi::Error;
const EMPTY: u8 = 0;
const ACTIVE: u8 = 1;
const RESTORED: u8 = 2;
const QUARANTINED: u8 = 255;
struct Cell(UnsafeCell<Option<Box<Session>>>);
// SAFETY: only the one successful EMPTY->ACTIVE holder accesses this cell.
// Its non-Send/non-Sync token never exposes a pointer or reference externally.
// After uncertainty no other token can be minted; the static cell pins owners.
unsafe impl Sync for Cell {}
static OWNER: Cell = Cell(UnsafeCell::new(None));
static STATE: AtomicU8 = AtomicU8::new(EMPTY);
pub(super) fn busy() -> bool {
    matches!(STATE.load(Ordering::Acquire), ACTIVE | QUARANTINED)
}
pub(super) struct Transaction<'a> {
    process: Arc<Process>,
    epoch: u64,
    guard: &'a FiniteGuard,
    done: bool,
    _exclusive: PhantomData<*mut ()>,
}
impl<'a> Transaction<'a> {
    pub(super) fn begin(
        process: &Arc<Process>,
        epoch: u64,
        guard: &'a FiniteGuard,
    ) -> Result<Self, Error> {
        STATE
            .compare_exchange(EMPTY, ACTIVE, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| Error::Busy)?;
        let mut transaction = Self {
            process: process.clone(),
            epoch,
            guard,
            done: false,
            _exclusive: PhantomData,
        };
        {
            let mut slot = RETAINED.lock();
            let session = slot.as_mut().ok_or(Error::AccessDenied)?;
            if session.epoch != epoch {
                return Err(Error::AccessDenied);
            }
            guard.verify_deadline(crate::time::now_ns(), guard.deadline())?;
            let backend = session.startup.running_backend().map_err(mss_error)?;
            live(&mut backend.owned, process)?;
            guard.verify_deadline(crate::time::now_ns(), guard.deadline())?;
            // No preemption/SMC here. Publish private static custody while this lock
            // excludes every ordinary RETAINED accessor; release it before secure work.
            unsafe {
                *OWNER.0.get() = slot.take();
            }
        }
        transaction.verify()?;
        Ok(transaction)
    }
    pub(super) fn verify(&mut self) -> Result<(), Error> {
        self.guard
            .verify_deadline(crate::time::now_ns(), self.guard.deadline())?;
        // SAFETY: this unique ACTIVE token exclusively owns static custody. There
        // is no access during a call, and no escaping lifetime across restoration.
        let session = unsafe { &mut *OWNER.0.get() }
            .as_mut()
            .ok_or(Error::AccessDenied)?;
        if session.epoch != self.epoch {
            return Err(Error::AccessDenied);
        }
        let backend = session.startup.running_backend().map_err(mss_error)?;
        live(&mut backend.owned, &self.process)?;
        self.guard
            .verify_deadline(crate::time::now_ns(), self.guard.deadline())
    }
    pub(super) fn complete(mut self) -> Result<(), Error> {
        self.verify()?;
        let mut slot = RETAINED.lock();
        if slot.is_some() {
            return Err(Error::Busy);
        }
        // Same Box, backend, resources and epoch. No constructor/reset/rebind occurs.
        let owner = unsafe { &mut *OWNER.0.get() }
            .take()
            .ok_or(Error::AccessDenied)?;
        *slot = Some(owner);
        STATE.store(RESTORED, Ordering::Release);
        self.done = true;
        Ok(())
    }
}
impl Drop for Transaction<'_> {
    fn drop(&mut self) {
        if !self.done {
            STATE.store(QUARANTINED, Ordering::Release)
        }
    }
}
