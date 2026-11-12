//! Root-reviewed fixed8MiB destructive provisioning, no caller media operands.
#![no_std]
#![no_main]
extern crate alloc;
#[path = "../scratch_image.rs"]
mod image;
#[path = "../scratch_native.rs"]
mod native;
use dross_rt::{bootstrap::Bootstrap, println, sys, Handle};
use sha2::{Digest, Sha256};
dross_rt::main!(main);
fn main(h: Handle) -> i32 {
    let boot = Bootstrap::read(h).expect("Fixed scratch bootstrap");
    let Some(source) = boot.handle("filesystem") else {
        return 1;
    };
    if sys::mem_size(source) != Ok(image::BYTES as u64) {
        return 1;
    }
    let at = match sys::vm_map(source, 0, image::BYTES as u64, 0, dross_abi::vm::READ) {
        Ok(v) => v,
        Err(_) => return 1,
    };
    let mut bytes = alloc::vec![0;image::BYTES];
    for (i, b) in bytes.iter_mut().enumerate() {
        // SAFETY: exact immutable boot-module mapping; copy before power/I/O.
        *b = unsafe { (at as *const u8).add(i).read_volatile() };
    }
    if sys::vm_unmap(at, image::BYTES as u64).is_err()
        || Sha256::digest(&bytes)[..] != image::SHA256
    {
        return 1;
    }
    let mut disk = match native::open(&boot) {
        Ok(d) => d,
        Err(e) => {
            println!("scratch-provision: prewrite refusal {e:?}");
            return 1;
        }
    };
    println!("scratch-provision: exact odm_a1550144..1552191;2048 WRITE10 +flush +readback");
    let start = sys::clock();
    let result = disk.provision(&bytes);
    let elapsed = sys::clock().saturating_sub(start);
    println!("scratch-provision: cached {:?}", disk.stats());
    if result.is_err() {
        println!("scratch-provision: {result:?} elapsed_ns{elapsed}");
        if disk.uncertain() {
            native::retain()
        }
    }
    let stopped = disk.stop();
    println!("scratch-provision: result{result:?} stop{stopped:?} elapsed_ns{elapsed}");
    if stopped.is_err() {
        native::retain()
    }
    if result.is_ok() {
        0
    } else {
        1
    }
}
