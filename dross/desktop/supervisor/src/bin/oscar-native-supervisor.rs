//! Shared native app owner; no engine or graphics implementation is embedded.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);

fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("native supervisor bootstrap");
    sys::close(handle).unwrap();
    match oscar_native_supervisor::supervise(boot) {
        Ok(exit) => {
            println!(
                "native-supervisor: child exit={} faults={} failure={:?}",
                exit.child_status, exit.faults, exit.failure
            );
            i32::from(!exit.clean())
        }
        Err(error) => {
            println!("native-supervisor: launch failed {error:?}");
            1
        }
    }
}
