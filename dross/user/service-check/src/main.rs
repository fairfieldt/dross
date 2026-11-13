//! A program for init's `service` lines and their tests (DRIVER-RESTART.md): it logs which run it is and
//! what the previous run handed it, and when asked to stop it hands the next run a few bytes and a page of
//! memory. `%exit-first=1` makes the first run exit with 3 on its own, as a crashed driver would.
#![no_std]
#![no_main]
extern crate alloc;
use dross_abi::vm;
use dross_rt::{Handle, bootstrap::Bootstrap, println, service::Service, sys};
dross_rt::main!(main);

const MARK: &[u8] = b"kept across a restart";

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("service-check bootstrap");
    let mut service = Service::from(&b);
    let start = service.start();
    match service.handoff() {
        Some(handoff) => {
            let page = handoff.handles.first().map_or(false, |&memory| {
                sys::vm_map(memory, 0, 4096, 0, vm::READ).is_ok_and(|at| {
                    // SAFETY: mapped just now for 4096 bytes.
                    unsafe { core::slice::from_raw_parts(at as *const u8, MARK.len()) == MARK }
                })
            });
            println!(
                "service-check: start {start}, handoff {:?} with {} handles, page {}",
                core::str::from_utf8(&handoff.bytes).unwrap_or("?"),
                handoff.handles.len(),
                if page { "intact" } else { "missing" }
            );
        }
        None => println!("service-check: start {start}, no handoff"),
    }
    if start == 1 && b.value_u64("exit-first") == Some(1) {
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(300));
        println!("service-check: exiting on my own");
        return 3;
    }
    loop {
        if service.stop_requested() {
            let memory = sys::mem_create(4096, 0).expect("handoff page");
            let at = sys::vm_map(memory, 0, 4096, 0, vm::READ | vm::WRITE).expect("handoff page mapping");
            // SAFETY: mapped just now, writable, 4096 bytes.
            unsafe { core::ptr::copy_nonoverlapping(MARK.as_ptr(), at as *mut u8, MARK.len()) };
            let words = alloc::format!("from start {start}");
            match service.stopped(words.as_bytes(), &[memory]) {
                Ok(()) => println!("service-check: stopped, handing over"),
                Err(error) => println!("service-check: could not hand over: {error:?}"),
            }
            return 0;
        }
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(50));
    }
}
