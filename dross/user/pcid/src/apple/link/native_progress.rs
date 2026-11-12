// SPDX-License-Identifier: GPL-2.0-or-later
//! Private same-process observer. No factory ownership or device operation.
use super::*;
use core::sync::atomic::{AtomicBool, Ordering};
use link::cold_progress::USER;

static READY: AtomicBool = AtomicBool::new(false);
/// Kernel publication uses the existing kmsg ring with a bounded try-lock;
/// there is no formatting allocation, LOG path or console drain in this thread.
fn log(factory_slot: Handle, user: u64) -> Result<u64, Error> {
    sys::raw(number::PCIE_COLD_DENY,
        dross_abi::pcie_cold_deny::arguments(factory_slot.0 as u64,
            dross_abi::pcie_cold_deny::PROGRESS_LOG,
            dross_abi::pcie_cold_deny::EPOCH, user, 0, 0))
}

struct CachedObserver { factory_slot: Handle }
impl link::cold_progress::ObserverIo for CachedObserver {
    // Only the observer's own lifetime reads the monotonic clock.
    fn now(&mut self) -> u64 { sys::clock() }
    fn user(&mut self) -> u64 { USER.snapshot() }
    fn kernel(&mut self) -> Result<u64, Error> {
        sys::raw(number::PCIE_COLD_DENY,
            dross_abi::pcie_cold_deny::arguments(self.factory_slot.0 as u64,
                dross_abi::pcie_cold_deny::PROGRESS,
                dross_abi::pcie_cold_deny::EPOCH, 0, 0, 0))
    }
    fn publish(&mut self, user: u64) -> Result<u64, Error> { log(self.factory_slot, user) }
    fn ready(&mut self) { READY.store(true, Ordering::Release); }
    fn wait_until(&mut self, wake: u64) {
        link::cold_progress::cooperative_wait_until(wake, sys::clock, sys::yield_now);
    }
}

impl<P: PinCtrl> Native<P> {
    /// Called before the original deadline/admission. Thread closure and stack
    /// allocation happen here, never from the admitted operation or observer.
    /// Native and its exact factory slot must remain retained until reset,
    /// including on a startup-handshake timeout; this is the runner's contract.
    pub fn start_progress_observer(&self) -> Result<bool, Error> {
        if self.mode != link::cold_deny::Mode::ColdPassive1Progress { return Ok(true); }
        let factory_slot = self.deny.as_ref().ok_or(Error::AccessDenied)?
            .diagnostic_factory_slot();
        USER.enable();
        let worker = dross_rt::thread::spawn_joinable(dross_rt::thread::ANY_CPU,
            move || link::cold_progress::observe(&mut CachedObserver { factory_slot }))?;
        // Dropping the status handle does not close the borrowed factory slot
        // or cancel the thread. Its user stack is reaped when it exits.
        drop(worker);
        for _ in 0..1000 {
            if READY.load(Ordering::Acquire) { return Ok(true); }
            dross_rt::thread::sleep(Duration::from_millis(1));
        }
        Ok(READY.load(Ordering::Acquire))
    }
}
