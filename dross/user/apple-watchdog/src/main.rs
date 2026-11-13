//! Feed only the loader's already-armed 60-second T8112 recovery watchdog.
//! Expiring a session asks init to stop applications and unmount filesystems before reset.
//! Under an init `service` line a restart keeps the session: a stopping run hands its deadline, and whether
//! the session has already ended, to the next one, which feeds the same timer to the same deadline.
#![no_std]
#![no_main]
extern crate alloc;
use dross_abi::{io, vm};
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);
/// Feeds until `deadline`; false if init asked this run to stop first.
fn feed_until(at: u64, hz: u64, wake: Handle, deadline: u64, service: &dross_rt::service::Service) -> bool {
    while sys::clock() < deadline {
        if service.stop_requested() {
            return false;
        }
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
    true
}
/// Leaves the session's state for the next run and ends this one.
fn hand_over(service: &dross_rt::service::Service, deadline: u64, ended: bool) -> i32 {
    let mut handoff = dross_rt::service::Writer::default();
    handoff.u64(deadline).u64(ended as u64);
    let _ = service.stopped(&handoff.bytes, &[]);
    println!("watchdog: stopping for a restart; the session continues");
    0
}
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("Apple watchdog bootstrap");
    let mut service = dross_rt::service::Service::from(&b);
    // A previous run's session: its deadline and whether it already asked init to end.
    let previous = service.handoff().and_then(|h| {
        let mut r = dross_rt::service::Reader::new(&h);
        Some((r.u64()?, r.u64()? != 0))
    });
    let seconds = b.value_u64("seconds").expect("watchdog session lifetime");
    // u64::MAX is an open-ended session: fed until powerd ends it. A hang still stops the feeding, and the timer resets.
    let open = seconds == u64::MAX;
    assert!(seconds <= 86400 || open, "watchdog lifetime");
    let done = b.handle("done").expect("init session completion channel");
    let wake = sys::notify_create().unwrap();
    if let Some(stop) = service.stop_channel() {
        let _ = sys::channel_bind(stop, wake, 1);
    }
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
    let (deadline, ended) = match previous {
        Some(state) => {
            println!("watchdog: continuing the session after a restart");
            state
        }
        None => {
            if open {
                println!("watchdog: open-ended session, 60-second recovery timer");
            } else {
                println!("watchdog: interactive session for {seconds} seconds, 60-second recovery timer");
            }
            (if open { u64::MAX } else { sys::after_ms(seconds * 1000) }, false)
        }
    };
    if !ended {
        if !feed_until(at, hz, wake, deadline, &service) {
            return hand_over(&service, deadline, false);
        }
        println!("watchdog: session ended; requesting clean shutdown");
        sys::channel_write(done, b"done", &[]).expect("init shutdown request");
    }
    // Allow normal application/FS drain and the kernel's 30-second result hold. A stuck shutdown still resets.
    // After a restart in this phase the drain window starts again: the timer was fed throughout.
    let drain = sys::after_ms(45_000);
    if !feed_until(at, hz, wake, drain, &service) {
        return hand_over(&service, drain, true);
    }
    0
}
