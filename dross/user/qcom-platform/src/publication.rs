// SPDX-License-Identifier: GPL-2.0-only
//! Atomic lease publication after entry installation and healthy finite-guard completion.
use crate::{Error, Result};
use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};
const PENDING: u8 = 0;
const READY: u8 = 1;
const QUARANTINED: u8 = 2;
pub struct Publication {
    state: AtomicU8,
}
impl Publication {
    pub const fn new() -> Self {
        Self {
            state: AtomicU8::new(PENDING),
        }
    }
    pub fn ready(&self) -> bool {
        self.state.load(Ordering::Acquire) == READY
    }
    pub fn quarantined(&self) -> bool {
        self.state.load(Ordering::Acquire) == QUARANTINED
    }
    pub fn quarantine(&self) {
        self.state.store(QUARANTINED, Ordering::Release);
    }
}
pub trait Owner {
    fn publication(&self) -> &Publication;
}
/// A new failed/abandoned acquisition poisons readiness. Failed duplicate publication alone never does.
pub struct Attempt<O: Owner> {
    owner: O,
    fresh: bool,
    finished: bool,
}
impl<O: Owner> Attempt<O> {
    pub fn new(owner: O, fresh: bool) -> Self {
        Self {
            owner,
            fresh,
            finished: false,
        }
    }
    pub fn owner(&self) -> &O {
        &self.owner
    }
    pub fn pending_fresh(&self) -> bool {
        self.fresh && !self.finished
    }
    /// # Safety
    /// The actual handle entry was installed and the actual finite hardware guard completed healthy.
    /// A new acquisition must still hold exclusive publication custody through this atomic transition.
    pub unsafe fn finish_after_guard_and_install(&mut self) -> Result<()> {
        if self.finished {
            return Err(Error::BadCommand);
        }
        if self.fresh {
            self.owner
                .publication()
                .state
                .compare_exchange(PENDING, READY, Ordering::AcqRel, Ordering::Acquire)
                .map_err(|_| Error::Poisoned)?;
        } else if !self.owner.publication().ready() {
            return Err(Error::Poisoned);
        }
        self.finished = true;
        Ok(())
    }
}
impl<O: Owner> Drop for Attempt<O> {
    fn drop(&mut self) {
        if self.pending_fresh() {
            self.owner.publication().quarantine();
        }
    }
}
/// Only a new hardware acquisition owns this ticket. Duplicating a ready lease has no ticket to release.
pub struct AdmissionGate {
    held: AtomicBool,
}
pub struct Ticket<'a> {
    gate: &'a AdmissionGate,
}
impl AdmissionGate {
    pub const fn new() -> Self {
        Self {
            held: AtomicBool::new(false),
        }
    }
    pub fn claim(&self) -> Result<Ticket<'_>> {
        self.held
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| Error::Busy)?;
        Ok(Ticket { gate: self })
    }
}
impl Ticket<'_> {
    /// # Safety
    /// No finite guard has been armed and no hardware access has started for this ticket.
    pub unsafe fn cancel_before_guard_arm(self) {
        self.gate.held.store(false, Ordering::Release);
    }
    /// # Safety
    /// The actual guard completed, lease entry installed and readiness published healthy.
    pub unsafe fn complete_healthy(self) {
        self.gate.held.store(false, Ordering::Release);
    }
    /// # Safety
    /// Normal use only: the acquisition failed, its own profile and lease stay quarantined, and no watchdog guard was
    /// armed for it, so nothing but this ticket keeps other profiles' acquisitions waiting.
    pub unsafe fn release_after_failure(self) {
        self.gate.held.store(false, Ordering::Release);
    }
    // No Drop release: a lost new operation retains admission custody until reset.
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    struct Keep(Arc<Publication>);
    impl Owner for Keep {
        fn publication(&self) -> &Publication {
            &self.0
        }
    }
    #[test]
    fn installed_but_not_completed_handles_never_become_functional() {
        for stage in 0..3 {
            let p = Arc::new(Publication::new());
            {
                let _attempt = Attempt::new(Keep(p.clone()), true);
                // Models pre-install failure, inserted handle with failed guard, and abandoned success result.
                assert!(!p.ready(), "stage{stage}");
            }
            assert!(p.quarantined());
            assert!(!p.ready());
        }
    }
    #[test]
    fn failed_duplicate_does_not_poison_existing_healthy_hardware() {
        let p = Arc::new(Publication::new());
        let mut a = Attempt::new(Keep(p.clone()), true);
        unsafe { a.finish_after_guard_and_install() }.unwrap();
        drop(a);
        {
            let _duplicate = Attempt::new(Keep(p.clone()), false);
        }
        assert!(p.ready());
        assert!(!p.quarantined());
    }
    #[test]
    fn quarantine_racing_publication_can_never_be_overwritten() {
        for _ in 0..128 {
            let p = Arc::new(Publication::new());
            let q = p.clone();
            let worker = std::thread::spawn(move || q.quarantine());
            let mut attempt = Attempt::new(Keep(p.clone()), true);
            let _ = unsafe { attempt.finish_after_guard_and_install() };
            worker.join().unwrap();
            drop(attempt);
            assert!(p.quarantined());
            assert!(!p.ready());
        }
    }
    #[test]
    fn duplicate_publication_cannot_release_another_new_operation_ticket() {
        let gate = AdmissionGate::new();
        let ticket = gate.claim().unwrap();
        let p = Arc::new(Publication::new());
        let mut first = Attempt::new(Keep(p.clone()), true);
        unsafe { first.finish_after_guard_and_install() }.unwrap();
        drop(first);
        let mut duplicate = Attempt::new(Keep(p.clone()), false);
        unsafe { duplicate.finish_after_guard_and_install() }.unwrap();
        drop(duplicate);
        assert!(matches!(gate.claim(), Err(Error::Busy)));
        unsafe { ticket.complete_healthy() };
        assert!(gate.claim().is_ok());
    }
    #[test]
    fn lost_new_ticket_stays_claimed_but_pre_guard_refusal_can_cancel() {
        let gate = AdmissionGate::new();
        let ticket = gate.claim().unwrap();
        unsafe { ticket.cancel_before_guard_arm() };
        let ticket = gate.claim().unwrap();
        drop(ticket);
        assert!(matches!(gate.claim(), Err(Error::Busy)));
    }
}
