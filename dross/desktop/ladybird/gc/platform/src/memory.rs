use super::errno;
use core::ffi::c_void;
use dross_rt::{Handle, abi::vm, sys};

fn rounded(size: usize) -> Option<u64> {
    size.checked_add(4095).map(|n| (n & !4095) as u64)
}
#[unsafe(no_mangle)]
extern "C" fn ladybird_dross_memory_create(size: usize) -> i64 {
    let Some(size) = rounded(size.max(1)) else {
        return -75;
    };
    sys::mem_create(size, 0)
        .map(|handle| i64::from(handle.0))
        .unwrap_or_else(|e| -i64::from(errno(e)))
}
#[unsafe(no_mangle)]
extern "C" fn ladybird_dross_memory_size(handle: u32) -> i64 {
    match sys::mem_size(Handle(handle)) {
        Ok(size) => i64::try_from(size).unwrap_or(-75),
        Err(error) => -i64::from(errno(error)),
    }
}
#[unsafe(no_mangle)]
extern "C" fn ladybird_dross_memory_duplicate_readonly(handle: u32) -> i64 {
    use dross_rt::abi::rights;
    if let Err(error) = sys::mem_size(Handle(handle)) {
        return -i64::from(errno(error));
    }
    sys::dup(Handle(handle), rights::READ | rights::MAP | rights::TRANSFER | rights::DUPLICATE)
        .map(|handle| i64::from(handle.0))
        .unwrap_or_else(|error| -i64::from(errno(error)))
}
#[unsafe(no_mangle)]
extern "C" fn ladybird_dross_memory_map(handle: u32, size: usize) -> i64 {
    let Some(size) = rounded(size) else {
        return -75;
    };
    sys::vm_map(Handle(handle), 0, size, 0, vm::READ | vm::WRITE)
        .map(|address| address as i64)
        .unwrap_or_else(|e| -i64::from(errno(e)))
}
#[unsafe(no_mangle)]
extern "C" fn ladybird_dross_memory_map_readonly(handle: u32, offset: u64, size: usize) -> i64 {
    let Some(size) = rounded(size) else {
        return -75;
    };
    sys::vm_map(Handle(handle), offset, size, 0, vm::READ)
        .map(|address| address as i64)
        .unwrap_or_else(|e| -i64::from(errno(e)))
}
#[unsafe(no_mangle)]
extern "C" fn ladybird_dross_memory_unmap(address: *mut c_void, size: usize) -> i32 {
    let Some(size) = rounded(size) else {
        return -75;
    };
    sys::vm_unmap(address as u64, size)
        .map(|_| 0)
        .unwrap_or_else(|e| -errno(e))
}
