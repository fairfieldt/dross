//! Witness the actual broker's image borrow when that same image is moved.
#![no_std]
#![no_main]
use dross_rt::{Handle, abi, deadline::{Deadline, Duration}, owned::{self, BorrowedHandle}, protocol::bootstrap::BootstrapV2, sys};
dross_rt::main!(main);
fn main(boot: Handle) -> i32 {
    // SAFETY: the entry endpoint remains owned by this process for the receive.
    let channel = unsafe { BorrowedHandle::from_raw(boot) };
    let message = owned::receive(channel, Deadline::from_now(Duration::from_secs(2))).unwrap();
    let mut seed = BootstrapV2::decode(message).unwrap();
    let image = seed.take("image").unwrap();
    let raw = image.handle.as_handle().as_raw();
    assert!(sys::mem_size(raw).unwrap() > 4096);
    let mut magic = [0u8; 4];
    sys::raw(abi::sys::MEM_READ, [raw.0 as u64, 0, magic.as_mut_ptr() as u64, 4, 0, 0]).unwrap();
    assert_eq!(&magic, b"\x7fELF");
    let report = seed.take("report").unwrap();
    sys::log("transfer CPU: actual broker duplicated its cached image before moving that image in the bootstrap PASS");
    sys::channel_write(report.handle.as_handle().as_raw(), b"broker-image", &[]).unwrap();
    0
}
