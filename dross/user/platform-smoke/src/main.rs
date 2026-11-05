//! Minimal native bring-up check without PCI or DMA access. Boot as the init module.
#![no_std]
#![no_main]
extern crate alloc;

use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};

dross_rt::main!(main);

fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("platform bootstrap");
    println!(
        "platform-smoke: native process running, cpus {:?}",
        boot.value("cpus")
    );
    let system = boot.handle("resource/system").expect("system resource");
    // Leave the platform log visible for the external camera before returning to the ordinary OS.
    println!("platform-smoke: waiting 20 seconds before reset");
    let wake = sys::notify_create().expect("notification");
    assert_eq!(
        sys::notify_wait(wake, sys::clock() + 20_000_000_000),
        Err(dross_rt::Error::TimedOut)
    );
    println!("platform-smoke: timer wake passed; returning to firmware");
    sys::system_exit(system, 0);
}
