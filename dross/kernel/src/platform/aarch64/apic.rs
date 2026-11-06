//! Generic virtual timer and software-generated interrupts. Hardware IDs are MPIDR affinities, not CPU indices.
use core::arch::asm;
use core::sync::atomic::{AtomicU64, Ordering};

// 0 means unknown; otherwise this CPU's last programmed counter deadline.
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
    unsafe {
        asm!("msr cntv_cval_el0, {at}", "msr cntv_ctl_el0, {on}", "isb", at = in(reg) at, on = in(reg) 1u64);
    }
}
pub fn timer_disarm() {
    timer_arm(u64::MAX);
}
/// The timer's interrupt is level-triggered: lower the line before the scheduler decides on another deadline.
pub fn timer_fired() {
    armed().store(u64::MAX, Ordering::Relaxed);
    program(u64::MAX);
}
pub fn send_ipi(affinity: u32, sgi: u64) {
    let value = (affinity as u64 >> 8 & 0xff) << 16
        | (affinity as u64 >> 16 & 0xff) << 32
        | (affinity as u64 >> 24 & 0xff) << 48
        | sgi << 24
        | 1 << (affinity & 15);
    unsafe {
        asm!("dsb ishst", "msr s3_0_c12_c11_5, {}", "isb", in(reg) value);
    }
}
