//! Device-tree boards have no sleep states and no firmware-owned configuration space.
pub fn idle_safe_point() {}
pub fn configuration_mmio_owned(_: u64, _: u64) -> bool {
    false
}
pub fn system_suspend(_: dross_abi::pm::Request) -> Result<u64, dross_abi::Error> {
    Err(dross_abi::Error::NotFound)
}
