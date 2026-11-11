// SPDX-License-Identifier: GPL-2.0-or-later
//! Standalone host allocation-failure check, not a native/GPU backend.
#![allow(dead_code)]
extern crate alloc;
use apple_agx_service::lifetime::{Id, Mapping};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
#[path = "../src/submission.rs"]
mod submission;
static FAIL: AtomicUsize = AtomicUsize::new(0);
struct Fallible;
fn fail() -> bool {
    FAIL.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
        (n != 0).then(|| n - 1)
    }) == Ok(1)
}
// SAFETY: every successful operation delegates unchanged to System. A selected
// allocation fails by returning null, which try_reserve must report safely.
unsafe impl GlobalAlloc for Fallible {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if fail() {
            core::ptr::null_mut()
        } else {
            unsafe { System.alloc(l) }
        }
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        if fail() {
            core::ptr::null_mut()
        } else {
            unsafe { System.alloc_zeroed(l) }
        }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        if fail() {
            core::ptr::null_mut()
        } else {
            unsafe { System.realloc(p, l, n) }
        }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) }
    }
}
#[global_allocator]
static ALLOCATOR: Fallible = Fallible;
fn main() {
    const DATA: u64 = 0x1500000000;
    let mut bytes = [0u8; 72];
    bytes[..8].copy_from_slice(&[1, 0, 64, 0, 255, 255, 255, 255]);
    bytes[16..24].copy_from_slice(&DATA.to_le_bytes());
    bytes[24..32].copy_from_slice(&(DATA + 44).to_le_bytes());
    let map = [Mapping {
        bo: Id::from_raw(1),
        address: DATA,
        bytes: 16384,
        offset: 0,
        flags: 2,
    }];
    for nth in [1, 2] {
        FAIL.store(nth, Ordering::SeqCst);
        let result = submission::Plan::prepare(&bytes, &map, 0x1100000000);
        assert_eq!(FAIL.swap(0, Ordering::SeqCst), 0);
        assert_eq!(result.err(), Some(submission::Error::NoMemory));
    }
    let plan = submission::Plan::prepare(&bytes, &map, 0x1100000000)
        .ok()
        .unwrap();
    assert_eq!(plan.commands().len(), 1);
    println!(
        "PASS: both fallible host allocations return NoMemory; retry prepares one immutable command; no hardware effects"
    );
}
