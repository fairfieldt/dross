//! getrandom's native kernel CSPRNG backend, without filenames or a local seed.
use core::mem::MaybeUninit;

use crate::Error;

pub use crate::util::{inner_u32, inner_u64};

#[inline]
pub fn fill_inner(dest: &mut [MaybeUninit<u8>]) -> Result<(), Error> {
    // The native Rust syscall wrapper takes initialized bytes. Initialize every
    // element before creating that slice, including on a later error path.
    for byte in dest.iter_mut() {
        byte.write(0);
    }
    // SAFETY: every element was initialized above; no uninitialized read occurs.
    let bytes = unsafe { crate::util::slice_assume_init_mut(dest) };
    match dross_rt::sys::random(bytes) {
        Ok(()) => Ok(()),
        Err(error) => {
            // A later kernel chunk failing must not expose partially filled
            // entropy. Do not substitute a clock/CPU-seeded userspace RNG.
            for byte in bytes {
                // SAFETY: these initialized writable bytes belong to dest.
                unsafe { core::ptr::write_volatile(byte, 0) };
            }
            // Native ABI statuses are negative and are not POSIX errno values.
            // Preserve their magnitude in a distinct custom-error namespace.
            let native_status = (-(error as i64)) as u16;
            Err(Error::new_custom(0xD000 | native_status))
        }
    }
}
