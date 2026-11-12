//! Native current-process VM and entropy adapters. No Process capability or Unix namespace.
use core::ffi::{c_int, c_uint, c_void};
use dross_rt::{Error, abi::task, sys};

fn failure(error: Error) -> c_int {
    let errno = match error {
        Error::AccessDenied => 13,
        Error::NoMemory | Error::NoResources => 12,
        Error::Busy => 16,
        Error::ShouldWait => 11,
        Error::TimedOut => 110,
        Error::PeerClosed => 32,
        Error::NotSupported | Error::BadSyscall => 95,
        _ => 22,
    };
    unsafe { *crate::__errno_location() = errno; }
    -1
}
fn control(operation: u64, address: *mut c_void, length: usize, flags: u64) -> c_int {
    match sys::vm_control(operation, address as u64, length as u64, flags) {
        Ok(_) => 0,
        Err(error) => failure(error),
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn dross_vm_address_limit() -> u64 {
    dross_rt::abi::USER_TOP
}
#[unsafe(no_mangle)]
pub extern "C" fn dross_vm_reserve(hint: *mut c_void, length: usize) -> *mut c_void {
    match sys::vm_control(task::RESERVE, hint as u64, length as u64, 0) {
        Ok(address) => address as *mut c_void,
        Err(error) => { failure(error); core::ptr::null_mut() }
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn dross_vm_commit(address: *mut c_void, length: usize, flags: c_uint) -> c_int {
    control(task::PROTECT, address, length, flags as u64)
}
#[unsafe(no_mangle)]
pub extern "C" fn dross_vm_protect(address: *mut c_void, length: usize, flags: c_uint) -> c_int {
    control(task::PROTECT, address, length, flags as u64)
}
#[unsafe(no_mangle)]
pub extern "C" fn dross_vm_decommit(address: *mut c_void, length: usize) -> c_int {
    control(task::DECOMMIT, address, length, 0)
}
#[unsafe(no_mangle)]
pub extern "C" fn dross_vm_release(address: *mut c_void, length: usize) -> c_int {
    control(task::UNMAP, address, length, 0)
}
#[unsafe(no_mangle)]
pub extern "C" fn dross_vm_sync_instruction_cache(address: *const c_void, length: usize) -> c_int {
    if length == 0 { return 0; }
    control(task::SYNC_ICACHE, address.cast_mut(), length, 0)
}
#[unsafe(no_mangle)]
pub extern "C" fn dross_vm_sync_execution() -> c_int {
    control(task::SYNC_EXECUTION, core::ptr::null_mut(), 0, 0)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_thread_stack_bounds(low: *mut *mut c_void, high: *mut *mut c_void) -> c_int {
    if low.is_null() || high.is_null() { return failure(Error::InvalidArgs); }
    match sys::thread_stack_bounds() {
        Ok((bottom, top)) => {
            low.write(bottom as *mut c_void);
            high.write(top as *mut c_void);
            0
        }
        Err(error) => failure(error),
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_random_bytes(output: *mut c_void, length: usize) -> c_int {
    if length == 0 { return 0; }
    if output.is_null() || length > isize::MAX as usize { return failure(Error::InvalidArgs); }
    // C callers may pass fresh, uninitialized malloc storage. Initialize through
    // the raw pointer before forming a Rust slice of initialized u8 values.
    core::ptr::write_bytes(output.cast::<u8>(), 0, length);
    let bytes = core::slice::from_raw_parts_mut(output.cast::<u8>(), length);
    match sys::random(bytes) {
        Ok(()) => 0,
        Err(error) => {
            // A later chunk failing must not leave a partly filled entropy buffer.
            for byte in bytes { core::ptr::write_volatile(byte, 0); }
            failure(error)
        }
    }
}
