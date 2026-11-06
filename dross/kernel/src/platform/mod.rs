//! Execution mechanisms supplied by the selected board/firmware backend.
/// Monotonic counter ticks. Units are converted by `time`, never assumed to be CPU cycles.
pub fn ticks() -> u64 {
    crate::cpu::rdtsc()
}
pub fn arm_timer(deadline: u64) {
    crate::apic::timer_arm(deadline);
}
/// Keep an earlier timer armed; one obsolete deadline may fire before the next one.
pub fn arm_timer_by(deadline: u64) {
    crate::apic::timer_arm_by(deadline);
}
pub fn disarm_timer() {
    crate::apic::timer_disarm();
}
pub fn reschedule(cpu: u32) {
    let pc = crate::cpu::get(cpu as usize).expect("online target CPU");
    crate::apic::send_ipi(pc.apic_id, crate::interrupts::RESCHED as u64);
}
