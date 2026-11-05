//! Exclusive ownership across a private GPU pause. Dropping an unfinished
//! transition must never unblock client cleanup or retire its backing.
use std::sync::{
    RwLock, RwLockWriteGuard, TryLockError,
    atomic::{AtomicU8, Ordering},
};
use std::time::{Duration, Instant};

const RUNNING: u8 = 0;
const HELD: u8 = 1;
const QUARANTINED: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Fault {
    Busy,
    Quarantined,
    Poisoned,
}
pub(super) struct State(AtomicU8);
impl State {
    pub(super) fn new() -> Self {
        Self(AtomicU8::new(RUNNING))
    }
    pub(super) fn require_running(&self) -> Result<(), Fault> {
        match self.0.load(Ordering::Acquire) {
            RUNNING => Ok(()),
            HELD => Err(Fault::Busy),
            _ => Err(Fault::Quarantined),
        }
    }
    pub(super) fn acquire<'a, T>(
        &self,
        gate: &'a RwLock<T>,
        deadline: Instant,
    ) -> Result<RwLockWriteGuard<'a, T>, Fault> {
        loop {
            self.require_running()?;
            match gate.try_write() {
                Ok(guard) => return Ok(guard),
                Err(TryLockError::Poisoned(_)) => return Err(Fault::Poisoned),
                Err(TryLockError::WouldBlock) => {
                    if Instant::now() >= deadline {
                        return Err(Fault::Busy);
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
    }
    pub(super) fn hold<'a, T>(&'a self, guard: RwLockWriteGuard<'a, T>) -> Result<Held<'a, T>, Fault> {
        self.0
            .compare_exchange(RUNNING, HELD, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|phase| if phase == HELD { Fault::Busy } else { Fault::Quarantined })?;
        Ok(Held { guard: Some(guard), state: self })
    }
}
pub(super) struct Held<'a, T> {
    guard: Option<RwLockWriteGuard<'a, T>>,
    state: &'a State,
}
impl<T> Held<'_, T> {
    /// Only the caller that proved hardware resume may release this token.
    pub(super) fn release(mut self) {
        self.state.0.store(RUNNING, Ordering::Release);
        drop(self.guard.take());
    }
}
impl<T> Drop for Held<'_, T> {
    fn drop(&mut self) {
        if let Some(guard) = self.guard.take() {
            self.state.0.store(QUARANTINED, Ordering::Release);
            std::mem::forget(guard);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, mpsc};
    #[test]
    fn cleanup_stays_blocked_until_explicit_successful_release() {
        let gate = Arc::new(RwLock::new(true));
        let state = State::new();
        let guard = state.acquire(&gate, Instant::now() + Duration::from_secs(1)).unwrap();
        let held = state.hold(guard).unwrap();
        assert_eq!(state.require_running(), Err(Fault::Busy));
        assert!(gate.try_read().is_err());
        let (send, receive) = mpsc::channel();
        let reader = gate.clone();
        let cleanup = std::thread::spawn(move || {
            let _access = reader.read().unwrap();
            send.send("cleanup").unwrap();
        });
        assert!(receive.recv_timeout(Duration::from_millis(5)).is_err());
        held.release();
        assert_eq!(receive.recv_timeout(Duration::from_secs(1)), Ok("cleanup"));
        cleanup.join().unwrap();
        assert_eq!(state.require_running(), Ok(()));
        assert!(*gate.read().unwrap());
    }
    #[test]
    fn eof_or_transition_failure_quarantines_gate_and_backing() {
        // Production Shared remains owned by the server and blocked clients.
        // Keep this test's intentionally locked storage alive too.
        let gate = Box::leak(Box::new(RwLock::new(true)));
        let state = Box::leak(Box::new(State::new()));
        let held = state.hold(gate.write().unwrap()).unwrap();
        drop(held);
        assert_eq!(state.require_running(), Err(Fault::Quarantined));
        assert!(matches!(gate.try_read(), Err(TryLockError::WouldBlock)));
        assert!(matches!(gate.try_write(), Err(TryLockError::WouldBlock)));
        assert!(matches!(state.acquire(gate, Instant::now() + Duration::from_secs(1)), Err(Fault::Quarantined)));
    }
    #[test]
    fn unwinding_a_transition_does_not_release_or_poison_open_the_gate() {
        let gate = Box::leak(Box::new(RwLock::new(true)));
        let state = Box::leak(Box::new(State::new()));
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _held = state.hold(gate.write().unwrap()).unwrap();
            panic!("simulated interrupted transition");
        }));
        assert!(outcome.is_err());
        assert_eq!(state.require_running(), Err(Fault::Quarantined));
        assert!(!gate.is_poisoned(), "quarantine must keep the guard, not unlock a poisoned lock");
        assert!(matches!(gate.try_read(), Err(TryLockError::WouldBlock)));
    }
    #[test]
    fn ordinary_reader_contention_is_bounded_and_does_not_change_phase() {
        let gate = RwLock::new(true);
        let state = State::new();
        let reader = gate.read().unwrap();
        let deadline = Instant::now() + Duration::from_millis(5);
        assert!(matches!(state.acquire(&gate, deadline), Err(Fault::Busy)));
        assert!(Instant::now() >= deadline);
        assert_eq!(state.require_running(), Ok(()));
        drop(reader);
        assert!(state.acquire(&gate, Instant::now() + Duration::from_secs(1)).is_ok());
    }
    #[test]
    fn live_pause_rejects_another_transition_without_waiting_on_itself() {
        let gate = RwLock::new(true);
        let state = State::new();
        let held = state.hold(gate.write().unwrap()).unwrap();
        assert!(matches!(state.acquire(&gate, Instant::now() + Duration::from_secs(1)), Err(Fault::Busy)));
        held.release();
        assert!(gate.try_write().is_ok());
    }
}
