//! What is mapped in this process, for the game's checks of its function pointers (`IsBadCodePtr`).
use dross_rt::{abi::rights, sys};
use std::ffi::c_int;

const PAGE: usize = 4096;
/// The bits the game's Win32 layer knows, which are Mach's.
const ACCESS: [(u32, c_int); 3] = [(rights::READ, 1), (rights::WRITE, 2), (rights::EXECUTE, 4)];

/// The mapping that holds `address`, from that page on, and what it allows. False where nothing is mapped.
///
/// # Safety
/// The pointers are writable.
#[unsafe(no_mangle)]
unsafe extern "C" fn od_region(
    address: usize,
    start: *mut usize,
    end: *mut usize,
    access: *mut c_int,
) -> bool {
    let Ok((memory, _, rest)) = sys::vm_memory(address as u64) else {
        return false;
    };
    // The handle has the mapping's access: a copy with a right it lacks is refused.
    let allowed = ACCESS
        .into_iter()
        .filter(|&(right, _)| sys::dup(memory, right).is_ok_and(|copy| sys::close(copy).is_ok()))
        .fold(0, |all, (_, bit)| all | bit);
    let _ = sys::close(memory);
    // SAFETY: the caller's.
    unsafe { (*start, *end, *access) = (address & !(PAGE - 1), address + rest as usize, allowed) };
    true
}
