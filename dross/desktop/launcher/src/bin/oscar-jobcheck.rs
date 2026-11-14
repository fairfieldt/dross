//! jobcheck: an app that leaves a process running, for the launcher's job tests (aarch64/test-virtio.py session-end).
//! Given its own image as `image` (a launcher grant), it starts a child from it and then, given `stay`, stays and
//! ignores being asked to close; without it, it exits at once and leaves the child behind. The child (bootstrap value
//! `child`) says it is running every half second until it is ended. Nothing it starts is tracked by it: only the
//! launcher's job (the account the app is charged to) can end the child.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::deadline::Duration;
use dross_rt::{Handle, bootstrap::{Bootstrap, Builder}, println, sys, thread};

dross_rt::main!(main);
fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("bootstrap");
    let _ = sys::close(bootstrap);
    if b.value("child").is_some() {
        loop {
            println!("jobcheck: child {} running", sys::process_self_id());
            thread::sleep(Duration::from_millis(500));
        }
    }
    let Some(image) = b.handle("image") else {
        println!("jobcheck: no image to start a child from");
        return 1;
    };
    let started = Builder::default().value("child", "1").send().and_then(|boot| sys::spawn(image, "oscar-jobcheck-child", Some(boot), u64::MAX));
    match started {
        Ok(child) => {
            println!("jobcheck: started child {}", sys::process_info(child).map(|info| info.pid).unwrap_or(0));
            // Its handle goes: the child is no longer this program's to end.
            let _ = sys::close(child);
        }
        Err(error) => {
            println!("jobcheck: no child: {error:?}");
            return 1;
        }
    }
    if b.handle("stay").is_none() {
        println!("jobcheck: leaving the child running");
        return 0;
    }
    println!("jobcheck: staying, and not closing when asked");
    loop {
        thread::sleep(Duration::from_secs(60));
    }
}
