//! Feed only the loader's already-armed 60-second T8112 recovery watchdog.
//! Expiring a session asks init to stop applications and unmount filesystems before reset.
#![no_std]
#![no_main]
extern crate alloc;
use dross_abi::{io, vm};
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);
fn feed_until(at: u64, hz: u64, wake: Handle, deadline: u64) {
    while sys::clock() < deadline {
        assert_eq!(io::read32(at + 0x1c), 4, "primary watchdog policy changed");
        assert_eq!(
            io::read32(at + 0x14),
            hz as u32 * 60,
            "primary watchdog timeout changed"
        );
        io::write32(at + 0x10, 0);
        io::device_fence();
        let _ = sys::notify_wait(wake, sys::after_ms(1000).min(deadline));
    }
}
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("Apple watchdog bootstrap");
    let seconds = b.value_u64("seconds").expect("watchdog session lifetime");
    // u64::MAX is an open-ended session: fed until powerd ends it. A hang still stops the feeding, and the timer resets.
    let open = seconds == u64::MAX;
    assert!(seconds <= 86400 || open, "watchdog lifetime");
    let done = b.handle("done").expect("init session completion channel");
    let wake = sys::notify_create().unwrap();
    if seconds == 0 {
        // Keep init's completion endpoint open while the unchanged loader watchdog bounds the short probe.
        loop {
            let _ = sys::notify_wait(wake, dross_rt::FOREVER);
        }
    }
    let hz = b.value_u64("hz").unwrap();
    let base = b.value_u64("base").unwrap();
    assert!(
        hz == 24_000_000 && base == 0x23d2b0000,
        "T8112 watchdog identity"
    );
    let memory = sys::mem_physical(b.handle("resource/mmio").unwrap(), base, 4096)
        .expect("primary watchdog authority");
    let at = sys::vm_map(memory, 0, 4096, 0, vm::READ | vm::WRITE).unwrap();
    let deadline = if open { u64::MAX } else { sys::after_ms(seconds * 1000) };
    if open {
        println!("watchdog: open-ended session, 60-second recovery timer");
    } else {
        println!("watchdog: interactive session for {seconds} seconds, 60-second recovery timer");
    }
    feed_until(at, hz, wake, deadline);
    println!("watchdog: session ended; requesting clean shutdown");
    sys::channel_write(done, b"done", &[]).expect("init shutdown request");
    // Allow normal application/FS drain and the kernel's 30-second result hold. A stuck shutdown still resets.
    feed_until(at, hz, wake, sys::after_ms(45_000));
    0
}
