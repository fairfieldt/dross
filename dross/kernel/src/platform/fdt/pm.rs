//! Device-tree boards have no sleep states and no firmware-owned configuration space.
pub fn idle_safe_point() {}
/// No CPU is ever parked for a sleep state here (`watch::check`).
pub fn cpus_parked() -> bool {
    false
}
pub fn configuration_mmio_owned(_: u64, _: u64) -> bool {
    false
}
pub fn system_suspend_wire(_: &[u8]) -> Result<u64, dross_abi::Error> {
    Err(dross_abi::Error::NotFound)
}
