//! Generic virtual timer backend.
use core::arch::asm;
use core::sync::atomic::{AtomicU64, Ordering};

// 0 means unknown; otherwise this CPU's last programmed counter deadline.
static ARMED: [AtomicU64; crate::cpu::MAX_CPUS] =
    [const { AtomicU64::new(0) }; crate::cpu::MAX_CPUS];
fn armed() -> &'static AtomicU64 {
    &ARMED[crate::cpu::index() as usize]
}
// The cache and sysreg programming form one local transaction. An urgent FIQ
// must not disarm/re-arm between the relaxed cache update and CVAL/CTL stores.
struct Mask(u64);
impl Mask {
    fn new() -> Self {
        let saved;
        unsafe {
            asm!("mrs {s},daif","msr daifset,#3","isb",s=out(reg)saved,options(nostack,preserves_flags))
        }
        Self(saved)
    }
}
impl Drop for Mask {
    fn drop(&mut self) {
        unsafe { asm!("msr daif,{s}","isb",s=in(reg)self.0,options(nostack,preserves_flags)) }
    }
}
/// Ensure the comparator fires by `at`, retaining an already earlier interrupt.
pub fn arm_by(at: u64) {
    let _mask = Mask::new();
    let current = armed().load(Ordering::Relaxed);
    if current == 0 || current > at {
        arm(at);
    }
}
pub fn arm(at: u64) {
    let _mask = Mask::new();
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
pub fn disarm() {
    arm(u64::MAX);
}
/// The timer's interrupt is level-triggered: lower the line before the scheduler decides on another deadline.
pub fn fired() {
    let _mask = Mask::new();
    armed().store(u64::MAX, Ordering::Relaxed);
    program(u64::MAX);
}
