//! Striped-spinlock 64-bit atomic libcalls for RV32GC userspace programs.
use core::sync::atomic::{AtomicU32, Ordering};

const STRIPES: usize = 64;
static LOCKS: [AtomicU32; STRIPES] = [const { AtomicU32::new(0) }; STRIPES];

struct Guard(usize);

#[inline(always)]
fn lock(ptr: usize) -> Guard {
    let slot = (ptr >> 3) & (STRIPES - 1);
    let mut spins = 0u32;
    while LOCKS[slot].swap(1, Ordering::Acquire) != 0 {
        spins += 1;
        if spins >= 64 {
            crate::sys::yield_now();
            spins = 0;
        } else {
            core::hint::spin_loop();
        }
    }
    Guard(slot)
}

impl Drop for Guard {
    #[inline(always)]
    fn drop(&mut self) {
        LOCKS[self.0].store(0, Ordering::Release);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __atomic_load_8(ptr: *const u64, _order: i32) -> u64 {
    let _g = lock(ptr as usize);
    unsafe { ptr.read_volatile() }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __atomic_store_8(ptr: *mut u64, val: u64, _order: i32) {
    let _g = lock(ptr as usize);
    unsafe { ptr.write_volatile(val) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __atomic_exchange_8(ptr: *mut u64, val: u64, _order: i32) -> u64 {
    let _g = lock(ptr as usize);
    unsafe {
        let old = ptr.read_volatile();
        ptr.write_volatile(val);
        old
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __atomic_compare_exchange_8(
    ptr: *mut u64,
    expected: *mut u64,
    desired: u64,
    _success: i32,
    _failure: i32,
) -> bool {
    let _g = lock(ptr as usize);
    unsafe {
        let cur = ptr.read_volatile();
        if cur == expected.read() {
            ptr.write_volatile(desired);
            true
        } else {
            expected.write(cur);
            false
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __atomic_fetch_add_8(ptr: *mut u64, val: u64, _order: i32) -> u64 {
    let _g = lock(ptr as usize);
    unsafe {
        let old = ptr.read_volatile();
        ptr.write_volatile(old.wrapping_add(val));
        old
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __atomic_fetch_sub_8(ptr: *mut u64, val: u64, _order: i32) -> u64 {
    let _g = lock(ptr as usize);
    unsafe {
        let old = ptr.read_volatile();
        ptr.write_volatile(old.wrapping_sub(val));
        old
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __atomic_fetch_and_8(ptr: *mut u64, val: u64, _order: i32) -> u64 {
    let _g = lock(ptr as usize);
    unsafe {
        let old = ptr.read_volatile();
        ptr.write_volatile(old & val);
        old
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __atomic_fetch_or_8(ptr: *mut u64, val: u64, _order: i32) -> u64 {
    let _g = lock(ptr as usize);
    unsafe {
        let old = ptr.read_volatile();
        ptr.write_volatile(old | val);
        old
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __atomic_fetch_xor_8(ptr: *mut u64, val: u64, _order: i32) -> u64 {
    let _g = lock(ptr as usize);
    unsafe {
        let old = ptr.read_volatile();
        ptr.write_volatile(old ^ val);
        old
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __atomic_fetch_nand_8(ptr: *mut u64, val: u64, _order: i32) -> u64 {
    let _g = lock(ptr as usize);
    unsafe {
        let old = ptr.read_volatile();
        ptr.write_volatile(!(old & val));
        old
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __atomic_fetch_max_8(ptr: *mut i64, val: i64, _order: i32) -> i64 {
    let _g = lock(ptr as usize);
    unsafe {
        let old = ptr.read_volatile();
        ptr.write_volatile(old.max(val));
        old
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __atomic_fetch_min_8(ptr: *mut i64, val: i64, _order: i32) -> i64 {
    let _g = lock(ptr as usize);
    unsafe {
        let old = ptr.read_volatile();
        ptr.write_volatile(old.min(val));
        old
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __atomic_fetch_umax_8(ptr: *mut u64, val: u64, _order: i32) -> u64 {
    let _g = lock(ptr as usize);
    unsafe {
        let old = ptr.read_volatile();
        ptr.write_volatile(old.max(val));
        old
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __atomic_fetch_umin_8(ptr: *mut u64, val: u64, _order: i32) -> u64 {
    let _g = lock(ptr as usize);
    unsafe {
        let old = ptr.read_volatile();
        ptr.write_volatile(old.min(val));
        old
    }
}
