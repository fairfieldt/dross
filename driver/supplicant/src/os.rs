// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2026 Tom Fairfield
//! Freestanding memory/string/entropy adapter for the unchanged hostap code.
use alloc::alloc::{Layout, alloc, dealloc};
use core::ffi::{c_char, c_int, c_void};
#[cfg(not(target_os = "none"))]
extern crate std;
const HEADER: usize = 16;
const MAX_ALLOCATION: usize = 1 << 20;
pub(crate) fn wipe(bytes: &mut [u8]) {
    unsafe { wipe_raw(bytes.as_mut_ptr(), bytes.len()) };
}
/// Clear writable raw storage, including uninitialized C allocation padding.
pub(crate) unsafe fn wipe_raw(bytes: *mut u8, size: usize) {
    for index in 0..size {
        unsafe { bytes.add(index).write_volatile(0) };
    }
}
pub(crate) fn clock_us() -> u64 {
    #[cfg(target_os = "none")]
    {
        dross_rt::sys::clock() / 1000
    }
    #[cfg(not(target_os = "none"))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_micros()
            .min(u64::MAX as u128) as u64
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn os_malloc(size: usize) -> *mut c_void {
    if size > MAX_ALLOCATION {
        return core::ptr::null_mut();
    }
    let Some(total) = size.checked_add(HEADER) else {
        return core::ptr::null_mut();
    };
    let Ok(layout) = Layout::from_size_align(total, 16) else {
        return core::ptr::null_mut();
    };
    let base = unsafe { alloc(layout) };
    if base.is_null() {
        return base.cast();
    }
    unsafe {
        base.cast::<usize>().write(total);
        base.add(HEADER).cast()
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn os_zalloc(size: usize) -> *mut c_void {
    let p = unsafe { os_malloc(size) };
    if !p.is_null() && size != 0 {
        unsafe { p.cast::<u8>().write_bytes(0, size) };
    }
    p
}
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn os_free(p: *mut c_void) {
    if p.is_null() {
        return;
    }
    let base = unsafe { p.cast::<u8>().sub(HEADER) };
    let total = unsafe { base.cast::<usize>().read() };
    // Every hostap allocation is private to this adapter. Clear secrets on
    // every release, including realloc and failed EAPOL parsing paths.
    unsafe { wipe_raw(base, total) };
    unsafe { dealloc(base, Layout::from_size_align_unchecked(total, 16)) };
}
#[unsafe(no_mangle)]
unsafe extern "C" fn os_realloc(p: *mut c_void, size: usize) -> *mut c_void {
    if p.is_null() {
        return unsafe { os_malloc(size) };
    }
    if size == 0 {
        unsafe { os_free(p) };
        return core::ptr::null_mut();
    }
    let next = unsafe { os_malloc(size) };
    if next.is_null() {
        return next;
    }
    let old = unsafe { p.cast::<u8>().sub(HEADER).cast::<usize>().read() } - HEADER;
    unsafe {
        core::ptr::copy_nonoverlapping(p.cast::<u8>(), next.cast::<u8>(), old.min(size));
        os_free(p)
    };
    next
}
#[unsafe(no_mangle)]
unsafe extern "C" fn os_memcpy(dst: *mut c_void, src: *const c_void, size: usize) -> *mut c_void {
    if size != 0 {
        unsafe { core::ptr::copy_nonoverlapping(src.cast::<u8>(), dst.cast::<u8>(), size) };
    }
    dst
}
#[unsafe(no_mangle)]
unsafe extern "C" fn os_memmove(dst: *mut c_void, src: *const c_void, size: usize) -> *mut c_void {
    if size != 0 {
        unsafe { core::ptr::copy(src.cast::<u8>(), dst.cast::<u8>(), size) };
    }
    dst
}
#[unsafe(no_mangle)]
unsafe extern "C" fn os_memset(dst: *mut c_void, value: c_int, size: usize) -> *mut c_void {
    if size != 0 {
        unsafe { dst.cast::<u8>().write_bytes(value as u8, size) };
    }
    dst
}
#[unsafe(no_mangle)]
unsafe extern "C" fn os_memcmp(a: *const c_void, b: *const c_void, size: usize) -> c_int {
    for i in 0..size {
        let av = unsafe { a.cast::<u8>().add(i).read() };
        let bv = unsafe { b.cast::<u8>().add(i).read() };
        if av != bv {
            return av as c_int - bv as c_int;
        }
    }
    0
}
#[unsafe(no_mangle)]
unsafe extern "C" fn os_memcmp_const(a: *const c_void, b: *const c_void, size: usize) -> c_int {
    let mut difference = 0;
    for i in 0..size {
        let av = unsafe { a.cast::<u8>().add(i).read_volatile() };
        let bv = unsafe { b.cast::<u8>().add(i).read_volatile() };
        difference |= av ^ bv;
    }
    difference as c_int
}
#[unsafe(no_mangle)]
unsafe extern "C" fn os_memdup(src: *const c_void, size: usize) -> *mut c_void {
    let dst = unsafe { os_malloc(size) };
    if !dst.is_null() {
        unsafe { os_memcpy(dst, src, size) };
    }
    dst
}
#[unsafe(no_mangle)]
unsafe extern "C" fn os_strlen(s: *const c_char) -> usize {
    let mut size = 0;
    while unsafe { s.add(size).read() } != 0 {
        size += 1;
    }
    size
}
#[unsafe(no_mangle)]
unsafe extern "C" fn os_strdup(s: *const c_char) -> *mut c_char {
    if s.is_null() {
        return core::ptr::null_mut();
    }
    let size = unsafe { os_strlen(s) } + 1;
    unsafe { os_memdup(s.cast(), size).cast() }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn os_strncmp(a: *const c_char, b: *const c_char, size: usize) -> c_int {
    for i in 0..size {
        let av = unsafe { a.add(i).read() } as u8;
        let bv = unsafe { b.add(i).read() } as u8;
        if av != bv {
            return av as c_int - bv as c_int;
        }
        if av == 0 {
            break;
        }
    }
    0
}
#[unsafe(no_mangle)]
unsafe extern "C" fn os_strcmp(a: *const c_char, b: *const c_char) -> c_int {
    let mut i = 0;
    loop {
        let av = unsafe { a.add(i).read() } as u8;
        let bv = unsafe { b.add(i).read() } as u8;
        if av != bv {
            return av as c_int - bv as c_int;
        }
        if av == 0 {
            return 0;
        }
        i += 1;
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn os_strchr(s: *const c_char, value: c_int) -> *mut c_char {
    let mut at = s;
    loop {
        let byte = unsafe { at.read() } as u8;
        if byte == value as u8 {
            return at.cast_mut();
        }
        if byte == 0 {
            return core::ptr::null_mut();
        }
        at = unsafe { at.add(1) };
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn os_strrchr(s: *const c_char, value: c_int) -> *mut c_char {
    let mut at = s;
    let mut found = core::ptr::null_mut();
    loop {
        let byte = unsafe { at.read() } as u8;
        if byte == value as u8 {
            found = at.cast_mut();
        }
        if byte == 0 {
            return found;
        }
        at = unsafe { at.add(1) };
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn os_strstr(s: *const c_char, needle: *const c_char) -> *mut c_char {
    let length = unsafe { os_strlen(needle) };
    let mut at = s;
    loop {
        if unsafe { os_strncmp(at, needle, length) } == 0 {
            return at.cast_mut();
        }
        if unsafe { at.read() } == 0 {
            return core::ptr::null_mut();
        }
        at = unsafe { at.add(1) };
    }
}
#[repr(C)]
struct Time {
    sec: i64,
    usec: i64,
}
#[unsafe(no_mangle)]
unsafe extern "C" fn os_get_time(out: *mut Time) -> c_int {
    let now = clock_us();
    unsafe { out.write(Time { sec: (now / 1_000_000) as i64, usec: (now % 1_000_000) as i64 }) };
    0
}
#[unsafe(no_mangle)]
unsafe extern "C" fn os_get_random(out: *mut u8, len: usize) -> c_int {
    if len == 0 {
        return 0;
    }
    let bytes = unsafe { core::slice::from_raw_parts_mut(out, len) };
    #[cfg(target_os = "none")]
    let result = dross_rt::sys::random(bytes).map_err(|_| ());
    #[cfg(not(target_os = "none"))]
    let result = {
        use std::io::Read;
        std::fs::File::open("/dev/urandom").and_then(|mut file| file.read_exact(bytes)).map_err(|_| ())
    };
    if result.is_ok() {
        0
    } else {
        wipe(bytes);
        -1
    }
}
#[unsafe(no_mangle)]
extern "C" fn deck_rsn_abort() -> ! {
    panic!("RSN buffer invariant")
}
