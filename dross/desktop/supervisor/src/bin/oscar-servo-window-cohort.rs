//! Private cohort carrier; never forwards factory/device/display authority.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);
fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("cohort bootstrap");
    sys::close(handle).unwrap();
    match oscar_native_supervisor::servo_cohort::supervise_window(boot) {
        Ok(exit) => {
            println!("servo-supervisor: child exit={} faults={} failure={:?}", exit.child_status, exit.faults, exit.failure);
            i32::from(!exit.clean())
        }
        Err(error) => { println!("servo-supervisor: startup denied {error:?}"); 1 }
    }
}
