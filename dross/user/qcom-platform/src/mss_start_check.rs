//! First native fixed MSS firmware proof, under the independent finite boot guard.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);
fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("MSS start bootstrap");
    let (Some(power), Some(authority), Some(mba), Some(bundle)) = (
        boot.handle("resource/qcom-mss-power"),
        boot.handle("resource/qcom-mss-start"),
        boot.handle("firmware/mba"),
        boot.handle("firmware/modem-bundle"),
    ) else {
        println!("qcom-mss-start-check: missing input");
        return 1;
    };
    let start = sys::clock();
    let lease = match sys::platform_power_acquire(power) {
        Ok(lease) => lease,
        Err(error) => {
            println!("qcom-mss-start-check: power refused {error:?}");
            return 1;
        }
    };
    println!("qcom-mss-start-check: fixed firmware start");
    let result = sys::mss_start(authority, mba, bundle);
    println!(
        "qcom-mss-start-check: {result:?} elapsed_ns={}",
        sys::clock().saturating_sub(start)
    );
    // Closing a user handle never releases the retained actual power/session.
    let _ = sys::close(lease);
    if result.is_ok() { 0 } else { 1 }
}
