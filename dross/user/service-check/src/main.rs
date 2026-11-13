//! A program for init's `service` lines and their tests (DRIVER-RESTART.md): it logs which run it is and
//! what the previous run handed it, and when asked to stop it hands the next run a few bytes and a page of
//! memory. `%exit-first=1` makes the first run exit with 3 on its own, as a crashed driver would. A `capsule`
//! handle is read as a hardware capsule: one message whose page must hold MARK. `%write-capsule=1` instead
//! writes such a message on `capsule` and exits, standing in for the kernel in a guest that has none.
#![no_std]
#![no_main]
extern crate alloc;
use dross_abi::vm;
use dross_rt::{Handle, bootstrap::Bootstrap, println, service::Service, sys};
dross_rt::main!(main);

const MARK: &[u8] = b"kept across a restart";

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("service-check bootstrap");
    if b.value_u64("write-capsule") == Some(1) {
        let channel = b.handle("capsule").expect("capsule channel");
        let written = sys::channel_write(channel, b"capsule", &[marked()]);
        println!("service-check: capsule written {written:?}");
        if let Some(done) = b.handle("done") { let _ = sys::channel_write(done, b"ok", &[]); }
        return 0;
    }
    let mut service = Service::from(&b);
    let start = service.start();
    match service.handoff() {
        Some(handoff) => {
            let page = !handoff.handles.is_empty() && handoff.handles.iter().all(|&memory| holds_mark(memory));
            println!(
                "service-check: start {start}, handoff {:?} with {} handles, page {}",
                core::str::from_utf8(&handoff.bytes).unwrap_or("?"),
                handoff.handles.len(),
                if page { "intact" } else { "missing" }
            );
        }
        None => println!("service-check: start {start}, no handoff"),
    }
    if let Some(channel) = b.handle("capsule") {
        let mut bytes = [0u8; 64];
        let mut handles = [Handle(0); 4];
        match sys::channel_read(channel, &mut bytes, &mut handles, 0) {
            Ok((n, nh)) => println!(
                "service-check: start {start}, capsule {:?} with {nh} handles, page {}",
                core::str::from_utf8(&bytes[..n]).unwrap_or("?"),
                if nh == 1 && holds_mark(handles[0]) { "intact" } else { "missing" }
            ),
            Err(error) => println!("service-check: start {start}, capsule unreadable: {error:?}"),
        }
    }
    if start == 1 && b.value_u64("exit-first") == Some(1) {
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(300));
        println!("service-check: exiting on my own");
        return 3;
    }
    loop {
        if service.stop_requested() {
            // `%handoff-pages=N`: that many pages, to cross one message's handle limit.
            let pages = b.value_u64("handoff-pages").unwrap_or(1).max(1);
            let memory: alloc::vec::Vec<Handle> = (0..pages).map(|_| marked()).collect();
            let words = alloc::format!("from start {start}");
            match service.stopped(words.as_bytes(), &memory) {
                Ok(()) => println!("service-check: stopped, handing over"),
                Err(error) => println!("service-check: could not hand over: {error:?}"),
            }
            return 0;
        }
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(50));
    }
}

/// A page of memory holding MARK.
fn marked() -> Handle {
    let memory = sys::mem_create(4096, 0).expect("page");
    let at = sys::vm_map(memory, 0, 4096, 0, vm::READ | vm::WRITE).expect("page mapping");
    // SAFETY: mapped just now, writable, 4096 bytes.
    unsafe { core::ptr::copy_nonoverlapping(MARK.as_ptr(), at as *mut u8, MARK.len()) };
    memory
}

fn holds_mark(memory: Handle) -> bool {
    sys::vm_map(memory, 0, 4096, 0, vm::READ).is_ok_and(|at| {
        // SAFETY: mapped just now for 4096 bytes.
        unsafe { core::slice::from_raw_parts(at as *const u8, MARK.len()) == MARK }
    })
}
