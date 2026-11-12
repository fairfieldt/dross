// SPDX-License-Identifier: GPL-2.0-only
//! One CPU0 producer. Publish BEFORE trying Gate: a remote owner either sees
//! this after unlock, or the timer takes the now-free Gate itself. Never spin.
use core::sync::atomic::{AtomicU64, Ordering};
pub struct Pending(AtomicU64);
impl Pending {
    pub const fn new() -> Self {
        Self(AtomicU64::new(0))
    }
    pub fn publish(&self, entry_ns: u64) {
        let _ = self
            .0
            .compare_exchange(0, entry_ns.max(1), Ordering::AcqRel, Ordering::Acquire);
    }
    pub fn request<T>(&self, entry_ns: u64, try_lock: impl FnOnce() -> Option<T>) -> Option<T> {
        self.publish(entry_ns);
        // Store/load handshake with notify_pending after the owner unlocks.
        core::sync::atomic::fence(Ordering::SeqCst);
        try_lock()
    }
    pub fn peek(&self) -> u64 {
        self.0.load(Ordering::Acquire)
    }
    pub fn take(&self) -> Option<u64> {
        match self.0.swap(0, Ordering::AcqRel) {
            0 => None,
            t => Some(t),
        }
    }
}
