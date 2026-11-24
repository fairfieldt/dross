//! A snapshot of the root certificates explicitly delegated at native startup.
use dross_rt::{owned::OwnedHandle, sys};
use std::{io, sync::OnceLock};
static ROOTS: OnceLock<Box<[u8]>> = OnceLock::new();
/// Consume a Memory grant and snapshot its PEM bytes. A supplied size excludes
/// page padding; legacy grants without a size may contain only zero padding.
/// No filesystem path or ambient trust directory is consulted.
pub fn install_ca_roots(memory: OwnedHandle, length: Option<usize>) -> io::Result<()> {
    let handle = memory.as_handle().as_raw();
    let size = usize::try_from(
        sys::mem_size(handle).map_err(|e| io::Error::from_raw_os_error(super::errno(e)))?,
    )
    .map_err(|_| io::ErrorKind::InvalidData)?;
    if size == 0 || size > 8 * 1024 * 1024 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let length = length.unwrap_or(size);
    if length == 0 || length > size {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let address = sys::vm_map(handle, 0, size as u64, 0, dross_rt::abi::vm::READ)
        .map_err(|e| io::Error::from_raw_os_error(super::errno(e)))?;
    // Volatile reads snapshot the explicitly shared resource; no Rust reference
    // to an external writer's storage escapes this startup operation.
    let mut bytes = Vec::with_capacity(length);
    for index in 0..length {
        bytes.push(unsafe { (address as *const u8).add(index).read_volatile() });
    }
    sys::vm_unmap(address, size as u64)
        .map_err(|e| io::Error::from_raw_os_error(super::errno(e)))?;
    while bytes.last() == Some(&0) {
        bytes.pop();
    }
    if bytes.is_empty() || bytes.contains(&0) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    ROOTS
        .set(bytes.into_boxed_slice())
        .map_err(|_| io::ErrorKind::AlreadyExists.into())
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_dross_ca_roots(output: *mut *const u8) -> usize {
    if output.is_null() {
        return 0;
    }
    if let Some(roots) = ROOTS.get() {
        unsafe { *output = roots.as_ptr() };
        roots.len()
    } else {
        unsafe { *output = core::ptr::null() };
        0
    }
}
