//! Fixed source attestation, private backing, authenticated MSS, real files/WLFW and WLFW start-up.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, println, sys};
dross_rt::main!(main);
fn retain_until_reset() -> ! {
    loop {
        sys::yield_now()
    }
}
#[cfg(target_arch = "aarch64")]
fn main(handle: Handle) -> i32 {
    use dross_rt::bootstrap::Bootstrap;
    use ufsd::{
        native::{Registers, sdm845_dma},
        probe::NvStaging,
        rfsa::{self, Inputs},
    };
    let boot = match Bootstrap::read(handle) {
        Ok(v) => v,
        Err(_) => return 1,
    };
    let (Some(inputs), Some(grant), Some(power)) = (Inputs::from_boot(&boot), rfsa::publisher(&boot), boot.handle("resource/qcom-ufs-power")) else {
        return 1;
    };
    let staging = match NvStaging::allocate_native() {
        Ok(v) => v,
        Err(_) => return 1,
    };
    let lease = match sys::platform_power_acquire(power) {
        Ok(v) => v,
        Err(_) => return 1,
    };
    let registers = match Registers::sdm845(&boot) {
        Ok(v) => v,
        Err(_) => return 1,
    };
    let mut space = match sdm845_dma(&boot) {
        Ok(v) => v,
        Err(_) => return 1,
    };
    let Some(started) = rfsa::start(&inputs, grant, staging, lease, registers, &mut space, retain_until_reset) else {
        return 1;
    };
    // An image made by tools/wifi-key-image.py carries the network key module.
    rfsa::wlan(started, boot.handle("firmware/wifikey"), retain_until_reset);
    0
}
#[cfg(not(target_arch = "aarch64"))]
fn main(_: Handle) -> i32 {
    1
}
