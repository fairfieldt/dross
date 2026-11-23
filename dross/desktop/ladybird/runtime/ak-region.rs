// Native implementation of AK's private region system interface.
#[cfg(all(target_os = "dross", not(miri)))]
mod system {
    use core::ffi::{CStr, c_void};
    use core::ptr::NonNull;

    unsafe extern "C" {
        fn dross_vm_reserve(hint: *mut c_void, length: usize) -> *mut c_void;
        fn dross_vm_commit(address: *mut c_void, length: usize, protection: u32) -> i32;
        fn dross_vm_decommit(address: *mut c_void, length: usize) -> i32;
        fn dross_vm_release(address: *mut c_void, length: usize) -> i32;
    }

    pub fn page_size() -> usize { 4096 }

    pub fn reserve(size: usize, _name: &CStr) -> NonNull<u8> {
        // SAFETY: A null hint asks for a fresh, inaccessible reservation.
        NonNull::new(unsafe { dross_vm_reserve(core::ptr::null_mut(), size) }.cast())
            .expect("reserving native address space for an AK region failed")
    }

    pub unsafe fn commit(address: NonNull<u8>, size: usize) {
        // SAFETY: AK supplies an uncommitted, page-aligned part of its reservation.
        assert_eq!(unsafe { dross_vm_commit(address.as_ptr().cast(), size, 3) }, 0,
                   "committing native memory for an AK region failed");
    }

    pub unsafe fn decommit(address: NonNull<u8>, size: usize, _name: &CStr) {
        // SAFETY: AK has retired every reference into this part of its reservation.
        assert_eq!(unsafe { dross_vm_decommit(address.as_ptr().cast(), size) }, 0,
                   "decommitting native memory for an AK region failed");
    }

    pub unsafe fn release(address: NonNull<u8>, size: usize) {
        // SAFETY: This is the complete reservation and no user of it remains.
        assert_eq!(unsafe { dross_vm_release(address.as_ptr().cast(), size) }, 0,
                   "releasing native address space for an AK region failed");
    }
}
