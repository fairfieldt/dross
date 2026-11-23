//! A stand-in for user/unixd/tests/mount-stall-vm.py: the filesystem server of a `mount` line (`@NAME=service`) that
//! answers its first request, as fsd would a read-only filesystem asked whether it writes, and never another. It keeps
//! its end open, so unixd's callers wait for an answer rather than see the server gone. Shutdown tests can
//! supply `%unmount-status=STATUS` and an optional `%unmount-delay-ms=MS` to answer UNMOUNT.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("hung-fs bootstrap");
    let service = b.handle("service").expect("hung-fs service channel");
    let unmount_status = b.value("unmount-status").and_then(|status| status.parse::<i64>().ok());
    let mut request = [0u8; dross_abi::MSG_BYTES];
    let mut handles = [Handle(0); 4];
    let mut answered = false;
    loop {
        let Ok((n, _)) = sys::channel_read(service, &mut request, &mut handles, dross_rt::FOREVER) else { continue };
        let op = request.get(..4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()));
        if answered {
            if op == 19 && let Some(status) = unmount_status {
                if let Some(ms) = b.value_u64("unmount-delay-ms") {
                    dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(ms));
                }
                sys::channel_write(service, &status.to_le_bytes(), &[]).expect("unmount reply");
                println!("hung-fs: replied to unmount with {status}");
                return 0;
            }
            println!("hung-fs: request {op} ({n} bytes) not answered");
            continue;
        }
        answered = true;
        // Status 0, then for WRITABLE (11) whether it writes: no.
        let written = sys::channel_write(service, &[0u8; 9], &[]);
        println!("hung-fs: answered request {op}: {written:?}; no more answers");
    }
}
