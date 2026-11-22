//! Fixed profile9 IPA qualification: the IP0 core clock and the nine interconnect-path BCMs at their boot floor.
//! No IPA, GSI or GCC register is read, no firmware is loaded, no DMA domain or interrupt is taken; it acquires
//! the lease, prints the acknowledged result and closes its handle, so the boot can end right after it.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);

fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("IPA power check bootstrap");
    let Some(authority) = boot.handle("resource/qcom-ipa-power") else {
        println!("qcom-ipa-power-check: missing power authority");
        return 1;
    };
    println!("qcom-ipa-power-check: request profile9 IP0+BCMs");
    let start = sys::clock();
    match sys::platform_power_acquire(authority) {
        Ok(lease) => {
            // The lease is held until this handle closes or the process exits; power stays as it was either way.
            println!("qcom-ipa-power-check: held elapsed_ns={}", sys::clock().saturating_sub(start));
            let _ = sys::close(lease);
            0
        }
        Err(error) => {
            println!(
                "qcom-ipa-power-check: refused {error:?} elapsed_ns={}",
                sys::clock().saturating_sub(start)
            );
            1
        }
    }
}
