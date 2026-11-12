//! Same-process power, signed MSS startup and read-only WLFW discovery.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);
fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("WLFW discovery bootstrap");
    let (Some(power), Some(start), Some(discover), Some(mba), Some(bundle), Some(wlan)) = (
        boot.handle("resource/qcom-mss-power"),
        boot.handle("resource/qcom-mss-start"),
        boot.handle("resource/qcom-wlfw-discovery"),
        boot.handle("firmware/mba"),
        boot.handle("firmware/modem-bundle"),
        boot.handle("firmware/wlanmdsp"),
    ) else {
        println!("qcom-wlfw-discovery-check: missing input");
        return 1;
    };
    let began = sys::clock();
    let lease = match sys::platform_power_acquire(power) {
        Ok(h) => h,
        Err(e) => {
            println!("qcom-wlfw-discovery-check: power {e:?}");
            return 1;
        }
    };
    if let Err(e) = sys::mss_start(start, mba, bundle) {
        println!("qcom-wlfw-discovery-check: MSS {e:?}");
        return 1;
    }
    let result = sys::wlfw_discover(discover,wlan);
    println!(
        "qcom-wlfw-discovery-check: {result:?} elapsed_ns={}",
        sys::clock().saturating_sub(began)
    );
    let _ = sys::close(lease);
    match result {
        Ok(session) => {
            let _ = sys::close(session);
            0
        }
        Err(_) => 1,
    }
}
