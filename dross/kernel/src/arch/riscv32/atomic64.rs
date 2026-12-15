//! Interrupt- and SMP-safe 64-bit atomic libcalls for RV32GC (without requiring Zacas).
//!
//! LLVM lowers `AtomicU64` / `AtomicI64` on RV32 (with `max-atomic-width = 64`) to
//! `__atomic_*_8` calls. Each call disables S-mode interrupts on the local hart and
//! acquires a striped RV32A spinlock indexed by address so 64-bit atomics are safe
//! across both harts and nested interrupt handlers.
use core::arch::asm;
use core::sync::atomic::{AtomicU32, Ordering};

const STRIPES: usize = 64;
static LOCKS: [AtomicU32; STRIPES] = [const { AtomicU32::new(0) }; STRIPES];

struct Guard {
    slot: usize,
    saved_sstatus: u32,
}

#[inline(always)]
fn lock(ptr: usize) -> Guard {
    let saved_sstatus: u32;
    // SAFETY: clears sstatus.SIE and returns the prior sstatus.
    unsafe {
        asm!("csrrci {}, sstatus, 2", out(reg) saved_sstatus, options(nomem, nostack));
    }
    let slot = (ptr >> 3) & (STRIPES - 1);
    while LOCKS[slot].swap(1, Ordering::Acquire) != 0 {
        core::hint::spin_loop();
    }
    Guard { slot, saved_sstatus }
}

impl Drop for Guard {
    #[inline(always)]
    fn drop(&mut self) {
        LOCKS[self.slot].store(0, Ordering::Release);
        if self.saved_sstatus & 2 != 0 {
            // SAFETY: restores sstatus.SIE when it was enabled on entry.
            unsafe {
                asm!("csrsi sstatus, 2", options(nomem, nostack));
            }
        }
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
