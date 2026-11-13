//! Fixed profile3 QMP/ARC qualification. No modem boot or DMA interface is used.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);
fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("MSS power check bootstrap");
    let Some(authority) = boot.handle("resource/qcom-mss-power") else {
        println!("qcom-mss-power-check: missing power authority");
        return 1;
    };
    println!("qcom-mss-power-check: request profile3 QMP/ARC");
    let start = sys::clock();
    match sys::platform_power_acquire(authority) {
        Ok(lease) => {
            println!(
                "qcom-mss-power-check: held elapsed_ns={}",
                sys::clock().saturating_sub(start)
            );
            let _ = sys::close(lease);
            0
        }
        Err(error) => {
            println!(
                "qcom-mss-power-check: refused {error:?} elapsed_ns={}",
                sys::clock().saturating_sub(start)
            );
            1
        }
    }
}
