//! QEMU check for atad's CMS-capture handoff. The host preloads the source range with `pattern`.
#![no_std]
#![no_main]
extern crate alloc;

use atad::cms;
use dross_rt::{FOREVER, Handle, abi::vm, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);

fn pattern(at: usize) -> u8 {
    (at ^ at >> 8 ^ at >> 16 ^ 0x6d) as u8
}

fn run(boot: &Bootstrap) -> Result<(), &'static str> {
    let channel = boot.handle("cms").ok_or("no cms channel")?;
    let mut bytes = [0u8; cms::MESSAGE_BYTES];
    let mut handles = [Handle(0)];
    let count = sys::channel_read(channel, &mut bytes, &mut handles, FOREVER).map_err(|_| "receiving the capture")?;
    if count != (cms::MESSAGE_BYTES, 1) {
        if count.1 == 1 {
            let _ = sys::close(handles[0]);
        }
        return Err("wrong reply size");
    }
    let message = cms::Message::decode(&bytes).ok_or("malformed reply")?;
    if message.status != 0 || message.bytes as usize != cms::BYTES || message.source != cms::SOURCE {
        let _ = sys::close(handles[0]);
        return Err("capture failed or names the wrong range");
    }
    if sys::mem_size(handles[0]) != Ok(cms::BYTES as u64) {
        let _ = sys::close(handles[0]);
        return Err("wrong memory size");
    }
    let mapped = match sys::vm_map(handles[0], 0, cms::BYTES as u64, 0, vm::READ) {
        Ok(mapped) => mapped,
        Err(_) => {
            let _ = sys::close(handles[0]);
            return Err("mapping the capture");
        }
    };
    // SAFETY: the received memory was size-checked and this read-only mapping covers it.
    let found = unsafe { core::slice::from_raw_parts(mapped as *const u8, cms::BYTES) };
    let mismatch = found.iter().enumerate().position(|(at, byte)| *byte != pattern(at));
    let _ = sys::vm_unmap(mapped, cms::BYTES as u64);
    let _ = sys::close(handles[0]);
    if let Some(at) = mismatch {
        println!("CMS capture byte {at} differs");
        return Err("captured bytes differ");
    }
    println!(
        "CMS capture matches {} preloaded bytes; scratch sector {:#x} was restored",
        cms::BYTES,
        message.scratch_lba
    );
    Ok(())
}

fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("cms-check bootstrap");
    let _ = sys::close(handle);
    match run(&boot) {
        Ok(()) => 0,
        Err(error) => {
            println!("CMS capture check failed: {error}");
            1
        }
    }
}
