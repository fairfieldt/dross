// SPDX-License-Identifier: GPL-2.0-or-later
//! One IRQ-masked actuator lock; no existing kernel lock may be held on entry.
use core::sync::atomic::{AtomicU64, Ordering};
use dross_abi::audio_cutoff::Snapshot;
use spin::Mutex;
#[path = "pending.rs"]
mod pending;
#[derive(Clone, Copy)]
pub struct Entry {
    pub requested_ns: u64,
    pub acquired_ns: u64,
    pub cpu: u64,
    pub saved_daif: u64,
}
pub struct Gate<S, A> {
    inner: Mutex<(S, A)>,
    pending: pending::Pending,
    max_wait: AtomicU64,
    max_hold: AtomicU64,
    last_wait: AtomicU64,
    last_hold: AtomicU64,
    last_cpu: AtomicU64,
    last_daif: AtomicU64,
}
impl<S, A> Gate<S, A> {
    pub const fn new(state: S, io: A) -> Self {
        Self {
            inner: Mutex::new((state, io)),
            pending: pending::Pending::new(),
            max_wait: AtomicU64::new(0),
            max_hold: AtomicU64::new(0),
            last_wait: AtomicU64::new(0),
            last_hold: AtomicU64::new(0),
            last_cpu: AtomicU64::new(0),
            last_daif: AtomicU64::new(0),
        }
    }
    /// Only fixed state/IO/atomics inside. Public callers reject wrong CPUs
    /// first. Kernel death/close may contend remotely and are part of the bound.
    pub fn with_lock<R>(&self, call: impl FnOnce(&mut S, &mut A, Entry) -> R) -> R {
        let requested_ns = crate::time::now_ns();
        let (irq, mut pair) = loop {
            let irq = IrqMask::new();
            if let Some(pair) = self.inner.try_lock() {
                break (irq, pair);
            }
            drop(irq);
            #[cfg(all(target_arch = "aarch64", target_os = "none"))]
            crate::irq::cutoff_checkpoint();
            core::hint::spin_loop();
        };
        let acquired_ns = crate::time::now_ns();
        let entry = Entry {
            requested_ns,
            acquired_ns,
            cpu: crate::cpu::index() as u64,
            saved_daif: irq.0,
        };
        let (state, io) = &mut *pair;
        let result = call(state, io, entry);
        let end = crate::time::now_ns();
        let wait = acquired_ns.saturating_sub(requested_ns);
        let hold = end.saturating_sub(acquired_ns);
        self.max_wait.fetch_max(wait, Ordering::Relaxed);
        self.max_hold.fetch_max(hold, Ordering::Relaxed);
        self.last_wait.store(wait, Ordering::Relaxed);
        self.last_hold.store(hold, Ordering::Relaxed);
        self.last_cpu.store(entry.cpu, Ordering::Relaxed);
        self.last_daif.store(entry.saved_daif, Ordering::Relaxed);
        // Restore I/F only after the mutex is released. Metrics omit this fixed
        // tail and are observations, not a pre-admitted worst-case lock bound.
        drop(pair);
        self.notify_pending();
        drop(irq);
        result
    }
    fn notify_pending(&self) {
        // Pair the release-unlock/store with Pending::request before its try.
        // Either this load sees the request, or that try sees the free Gate.
        core::sync::atomic::fence(Ordering::SeqCst);
        if self.pending.peek() != 0 {
            crate::platform::ipi::reschedule(0);
        }
    }
    pub fn pending_entry(&self) -> u64 {
        self.pending.peek()
    }
    pub fn take_pending(&self) -> Option<u64> {
        self.pending.take()
    }
    /// Reserved timer producer is CPU0 only. IRQ/FIQ remains masked while the
    /// state is held. Remote owner loss keeps its existing synchronous low path.
    pub fn try_timer(&self, entry_ns: u64, call: impl FnOnce(&mut S, &mut A, Entry, u64)) -> bool {
        let irq = IrqMask::new();
        let requested_ns = crate::time::now_ns();
        let Some(mut pair) = self.pending.request(entry_ns, || self.inner.try_lock()) else {
            return false;
        };
        let acquired_ns = crate::time::now_ns();
        let entry = Entry {
            requested_ns,
            acquired_ns,
            cpu: crate::cpu::index() as u64,
            saved_daif: irq.0,
        };
        let stamp = self.pending.take().unwrap_or(entry_ns);
        let (state, io) = &mut *pair;
        call(state, io, entry, stamp);
        let end = crate::time::now_ns();
        let wait = acquired_ns.saturating_sub(stamp);
        let hold = end.saturating_sub(acquired_ns);
        self.max_wait.fetch_max(wait, Ordering::Relaxed);
        self.max_hold.fetch_max(hold, Ordering::Relaxed);
        self.last_wait.store(wait, Ordering::Relaxed);
        self.last_hold.store(hold, Ordering::Relaxed);
        self.last_cpu.store(entry.cpu, Ordering::Relaxed);
        self.last_daif.store(entry.saved_daif, Ordering::Relaxed);
        drop(pair);
        self.notify_pending();
        drop(irq);
        true
    }
    pub fn metrics(&self, s: &mut Snapshot) {
        s.max_gate_wait_ns = self.max_wait.load(Ordering::Relaxed);
        s.max_gate_hold_ns = self.max_hold.load(Ordering::Relaxed);
        s.last_gate_wait_ns = self.last_wait.load(Ordering::Relaxed);
        s.last_gate_hold_ns = self.last_hold.load(Ordering::Relaxed);
        s.last_gate_cpu = self.last_cpu.load(Ordering::Relaxed);
        s.last_gate_daif = self.last_daif.load(Ordering::Relaxed);
    }
}
struct IrqMask(u64);
impl IrqMask {
    fn new() -> Self {
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        {
            let saved: u64;
            unsafe {
                core::arch::asm!("mrs {saved}, daif","msr daifset, #3","isb",saved=out(reg)saved,options(nostack,preserves_flags));
            }
            Self(saved)
        }
        #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
        {
            Self(0)
        }
    }
}
impl Drop for IrqMask {
    fn drop(&mut self) {
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        unsafe {
            core::arch::asm!("msr daif, {saved}","isb",saved=in(reg)self.0,options(nostack,preserves_flags));
        }
    }
}
