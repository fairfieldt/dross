//! Dies of a fault on purpose, for the kernel's crash report (kernel/src/crash.rs): a read of an unmapped address two
//! calls deep. `aarch64/test-virtio.py crash-reports` checks the report names this program, the address and pc, and
//! shows the registers, frames, code on its stack and code mappings.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, println};
dross_rt::main!(main);

/// Well above the null page, so the report's address is unmistakable.
const ADDRESS: usize = 0xdead_0000;

#[inline(never)]
fn inner(at: usize) -> u64 {
    // SAFETY: none; this is the fault the test wants.
    unsafe { core::ptr::read_volatile(at as *const u64) }
}

#[inline(never)]
fn outer(at: usize) -> u64 {
    inner(core::hint::black_box(at)).wrapping_add(1)
}

fn main(_: Handle) -> i32 {
    println!("crash-check: reading {ADDRESS:#x}");
    let value = outer(core::hint::black_box(ADDRESS));
    println!("crash-check: read {value:#x}, which should have faulted");
    0
}
