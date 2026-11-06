//! SBI timer and IPI backend. Hardware IDs are hart IDs, not CPU indices.
use core::sync::atomic::{AtomicU64, Ordering};

// 0 means unknown; otherwise this CPU's last programmed native tick deadline.
static ARMED: [AtomicU64; crate::cpu::MAX_CPUS] =
    [const { AtomicU64::new(0) }; crate::cpu::MAX_CPUS];
fn armed() -> &'static AtomicU64 {
    &ARMED[crate::cpu::index() as usize]
}
/// Ensure the comparator fires by `at`, retaining an already earlier interrupt.
pub fn timer_arm_by(at: u64) {
    let current = armed().load(Ordering::Relaxed);
    if current == 0 || current > at {
        timer_arm(at);
    }
}
pub fn timer_arm(at: u64) {
    if armed().swap(at, Ordering::Relaxed) == at {
        return;
    }
    program(at);
}
fn program(at: u64) {
    let r = crate::board::sbi(0x54494d45, 0, [at, 0, 0, 0, 0, 0]);
    assert_eq!(r.0, 0, "SBI timer");
}
pub fn timer_disarm() {
    timer_arm(u64::MAX);
}
/// SBI's timer interrupt is level-triggered: acknowledge it in hardware before
/// the scheduler decides whether another deadline is needed.
pub fn timer_fired() {
    armed().store(u64::MAX, Ordering::Relaxed);
    program(u64::MAX);
}
pub fn send_ipi(hart: u32, _: u64) {
    let r = crate::board::sbi(0x735049, 0, [1, hart as u64, 0, 0, 0, 0]);
    assert_eq!(r.0, 0, "SBI IPI");
}
