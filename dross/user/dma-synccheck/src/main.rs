//! Native acceptance of privileged cache operations and capability refusals.
//! No device writes here: this is not a noncoherent DMA hardware test.
#![no_std]
#![no_main]
extern crate alloc;
use dross_abi::{dma::sync, rights, vm};
use dross_rt::{Error, Handle, sys};
dross_rt::main!(main);

fn main(_: Handle) -> i32 {
    match check() {
        Ok(()) => { dross_rt::println!("dma-sync: PoC operations and capability/bounds refusals PASS; no device DMA claimed"); 0 }
        Err(e) => { dross_rt::println!("dma-sync: FAIL {e:?}"); 1 }
    }
}

fn check() -> Result<(), Error> {
    let m = sys::mem_create(8192, 0)?;
    let p = sys::vm_map(m, 0, 8192, 0, vm::READ | vm::WRITE)?;
    for i in 0..8192usize {
        unsafe { (p as *mut u8).add(i).write_volatile((i as u8).wrapping_mul(37)); }
    }
    sys::dma_cache_sync(m, 0, 8192, sync::CLEAN)?;
    sys::dma_cache_sync(m, 0, 8192, sync::INVALIDATE)?;
    for i in 0..8192usize {
        if unsafe { (p as *const u8).add(i).read_volatile() } != (i as u8).wrapping_mul(37) {
            return Err(Error::InvalidArgs);
        }
    }
    sys::dma_cache_sync(m, 128, 128, sync::CLEAN_INVALIDATE)?;
    for (off, len, op) in [(1,128,sync::CLEAN),(0,1,sync::INVALIDATE),
        (0,0,sync::CLEAN),(8192,128,sync::CLEAN),(u64::MAX-127,256,sync::CLEAN),
        (0,128,0),(0,128,4)] {
        if sys::dma_cache_sync(m, off, len, op) != Err(Error::InvalidArgs) {
            return Err(Error::InvalidArgs);
        }
    }
    let read_only = sys::dup(m, rights::READ | rights::MAP)?;
    if sys::dma_cache_sync(read_only,0,128,sync::CLEAN) != Err(Error::AccessDenied) {
        return Err(Error::AccessDenied);
    }
    sys::close(read_only)?;
    sys::vm_unmap(p,8192)?;
    sys::close(m)
}
