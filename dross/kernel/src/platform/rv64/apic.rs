//! SBI timer and IPI backend. Hardware IDs are hart IDs, not CPU indices.
pub fn timer_arm(at: u64) {
    let r = super::rv64::sbi(0x54494d45, 0, [at, 0, 0, 0, 0, 0]);
    assert_eq!(r.0, 0, "SBI timer");
}
pub fn timer_disarm() {
    timer_arm(u64::MAX);
}
pub fn send_ipi(hart: u32, _: u64) {
    let r = super::rv64::sbi(0x735049, 0, [1, hart as u64, 0, 0, 0, 0]);
    assert_eq!(r.0, 0, "SBI IPI");
}
