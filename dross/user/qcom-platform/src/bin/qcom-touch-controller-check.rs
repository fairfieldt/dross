//! Fixed controller-only GENI lease qualification. Kernel caches the seven
//! source-approved read-only registers; this process receives no MMIO authority.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);
fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("GENI controller bootstrap");
    let Some(authority) = boot.handle("resource/qcom-touch-power") else {
        println!("qcom-touch-check: no admitted controller authority");
        return 1;
    };
    let lease = match sys::platform_power_acquire(authority) {
        Ok(v) => v,
        Err(error) => {
            println!("qcom-touch-check: controller lease refused {error:?}");
            return 1;
        }
    };
    println!("qcom-touch-check: controller-only lease held; no peripheral/I2C authority");
    let _ = sys::close(lease);
    // The kernel ACK owner/clock votes remain retained until reset.
    0
}
