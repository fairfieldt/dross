//! Native dross host ABI. No Linux syscall numbers or Unix process environment.
use crate::io;

unsafe extern "C" {
    pub fn dross_host_alloc(size: usize, align: usize, zero: bool) -> *mut u8;
    pub fn dross_host_dealloc(ptr: *mut u8, size: usize, align: usize);
    pub fn dross_host_write(bytes: *const u8, len: usize) -> isize;
    pub fn dross_host_clock() -> u64;
    pub fn dross_host_random(bytes: *mut u8, len: usize) -> bool;
    pub fn dross_host_exit(code: i32) -> !;
    pub fn dross_host_yield();
    pub fn dross_host_sleep(ns: u64);
    pub fn dross_host_thread_self() -> u64;
    pub fn dross_host_cpu_count() -> u32;
    pub fn dross_host_thread_try_start(entry: extern "C" fn(usize), arg: usize, stack: usize) -> i64;
    pub fn dross_host_thread_join(handle: u32);
    pub fn dross_host_thread_close(handle: u32);
    pub fn dross_host_park(word: *const u32, expected: u32, deadline: u64) -> bool;
    pub fn dross_host_unpark(word: *const u32, count: u64) -> u64;
    pub fn dross_host_tls_create(dtor: Option<unsafe extern "C" fn(*mut u8)>) -> usize;
    pub fn dross_host_tls_destroy(key: usize);
    pub fn dross_host_tls_get(key: usize) -> *mut u8;
    pub fn dross_host_tls_set(key: usize, value: *mut u8);
    pub fn dross_host_tls_cleanup();
}

pub unsafe fn init(_: isize, _: *const *const u8, _: u8) {}
pub unsafe fn cleanup() {
    unsafe { dross_host_tls_cleanup() };
}
pub fn unsupported<T>() -> io::Result<T> {
    Err(unsupported_err())
}
pub fn unsupported_err() -> io::Error {
    io::Error::UNSUPPORTED_PLATFORM
}
pub fn abort_internal() -> ! {
    unsafe { dross_host_exit(101) }
}
