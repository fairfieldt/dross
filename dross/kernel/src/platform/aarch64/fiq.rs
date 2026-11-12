// SPDX-License-Identifier: GPL-2.0-only
//! Only CPU-local atomics in an EL1/I-masked urgent FIQ. Ordinary timer expiry
//! is clock-based and coalesces until an existing scheduler safe point.
use core::sync::atomic::{AtomicBool, Ordering};
static TIMERS: [AtomicBool; crate::cpu::MAX_CPUS] =
    [const { AtomicBool::new(false) }; crate::cpu::MAX_CPUS];
pub const fn urgent(pstate: u64) -> bool {
    pstate & 0xf == 5 && pstate & (1 << 7) != 0
}
pub fn defer_timer() {
    TIMERS[crate::cpu::index() as usize].store(true, Ordering::Release)
}
pub fn take_timer() -> bool {
    TIMERS[crate::cpu::index() as usize].swap(false, Ordering::AcqRel)
}
