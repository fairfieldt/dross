#[cfg(target_os = "dross")]
mod platform {
    use core::ptr::NonNull;
    use ladybird_dross_platform::*;
    pub fn reserve_zeroed(size: usize) -> Option<NonNull<u8>> {
        NonNull::new(map_zeroed(size, READ | WRITE))
    }
    pub unsafe fn release(address: NonNull<u8>, size: usize) {
        assert_eq!(unsafe { dross_vm_release(address.as_ptr().cast(), size) }, 0, "release GC reservation");
    }
    pub unsafe fn commit_reserved_zeroed(address: NonNull<u8>, size: usize) {
        assert_eq!(unsafe { dross_vm_commit(address.as_ptr().cast(), size, READ | WRITE) }, 0, "commit GC descriptors");
    }
    pub unsafe fn commit(address: NonNull<u8>, size: usize) {
        assert_eq!(unsafe { dross_vm_commit(address.as_ptr().cast(), size, READ | WRITE) }, 0, "commit GC heap");
    }
    // Populate/reuse are optional performance advice. Dross faults committed
    // anonymous pages on demand and needs no paired advisory accounting.
    pub unsafe fn populate(_address: NonNull<u8>, _size: usize) {}
    pub unsafe fn reuse(_address: NonNull<u8>, _size: usize) {}
    pub unsafe fn mark_reusable(_address: NonNull<u8>, _size: usize) {}
    pub unsafe fn discard(address: NonNull<u8>, size: usize) {
        if !address.addr().get().is_multiple_of(PAGE_SIZE) || !size.is_multiple_of(PAGE_SIZE) { return; }
        assert_eq!(unsafe { dross_vm_decommit(address.as_ptr().cast(), size) }, 0, "discard unused GC pages");
        assert_eq!(unsafe { dross_vm_commit(address.as_ptr().cast(), size, READ | WRITE) }, 0, "restore zero-filled GC pages");
    }
    pub unsafe fn return_to_system(address: NonNull<u8>, size: usize) { unsafe { discard(address, size) } }
}
