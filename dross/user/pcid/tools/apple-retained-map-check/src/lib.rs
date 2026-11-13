#![no_std]
extern crate alloc;
#[path = "../../../src/apple/link/native.rs"]
#[allow(dead_code)]
mod native;
pub fn admits_dma_descriptor(bytes: &[u8], count: usize) -> bool {
    native::dma_descriptor(bytes, count).is_ok()
}
