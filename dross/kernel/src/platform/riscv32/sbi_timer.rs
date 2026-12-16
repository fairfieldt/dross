//! SBI timer backend for RV32 (passes 64-bit stime_value across a0:a1).
use core::sync::atomic::{AtomicU64, Ordering};

// 0 means unknown; otherwise this CPU's last programmed native tick deadline.
static ARMED: [AtomicU64; crate::cpu::MAX_CPUS] =
    [const { AtomicU64::new(0) }; crate::cpu::MAX_CPUS];

fn armed() -> &'static AtomicU64 {
    &ARMED[crate::cpu::index() as usize]
}

/// Ensure the comparator fires by `at`, retaining an already earlier interrupt.
pub fn arm_by(at: u64) {
    let current = armed().load(Ordering::Relaxed);
    if current == 0 || current > at {
        arm(at);
    }
}

pub fn arm(at: u64) {
    if armed().swap(at, Ordering::Relaxed) == at {
        return;
    }
    program(at);
}

fn program(at: u64) {
    // SBI TIME extension (EID 0x54494d45, FID 0): on RV32, stime_value is passed in (a0=lo, a1=hi).
    let r = crate::board::sbi(0x54494d45, 0, [at as u32, (at >> 32) as u32, 0, 0, 0, 0]);
    assert_eq!(r.0, 0, "SBI timer");
}

pub fn disarm() {
    arm(u64::MAX);
}

/// SBI's timer interrupt is level-triggered: acknowledge it in hardware before
/// the scheduler decides whether another deadline is needed.
pub fn fired() {
    armed().store(u64::MAX, Ordering::Relaxed);
    program(u64::MAX);
}
