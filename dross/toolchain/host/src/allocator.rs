//! One allocation provenance for native std/System and the native C runtime.
//! Metadata belongs to this allocator; callers never infer a pointer's origin.
use core::{
    alloc::{GlobalAlloc, Layout},
    mem::{align_of, size_of},
    ptr,
};

static HEAP: dross_rt::heap::ProgramHeap = dross_rt::heap::ProgramHeap::new();

struct Header {
    base: *mut u8,
    layout: Layout,
    length: usize,
}

/// Allocate `size` writable bytes, aligned to `align`. Invalid layouts and
/// allocation failures return null. A successful zero-byte request is owned
/// and may be freed, but exposes zero writable bytes.
#[unsafe(no_mangle)]
pub extern "C" fn dross_host_alloc(size: usize, align: usize, zero: bool) -> *mut u8 {
    if Layout::from_size_align(size, align).is_err() {
        return ptr::null_mut();
    }
    let alignment = align.max(align_of::<Header>());
    let Some(total) = size
        .max(1)
        .checked_add(size_of::<Header>())
        .and_then(|n| n.checked_add(alignment - 1))
    else {
        return ptr::null_mut();
    };
    let Ok(layout) = Layout::from_size_align(total, alignment) else {
        return ptr::null_mut();
    };
    // SAFETY: layout is nonzero and valid; HEAP owns a distinct allocation.
    let base = unsafe {
        if zero {
            HEAP.alloc_zeroed(layout)
        } else {
            HEAP.alloc(layout)
        }
    };
    if base.is_null() {
        return base;
    }
    // SAFETY: total includes a header, alignment padding and at least one
    // payload byte. The aligned header and payload remain in this allocation.
    unsafe {
        let after_header = base.add(size_of::<Header>());
        let payload = after_header.add(after_header.align_offset(alignment));
        payload.cast::<Header>().sub(1).write(Header {
            base,
            layout,
            length: size,
        });
        payload
    }
}

/// Return the exact requested writable byte count, excluding allocator metadata
/// and padding. Null reports zero.
///
/// # Safety
/// A nonnull pointer must be the live start of an allocation from this allocator
/// (including native std/System and C allocations), with no concurrent free.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_host_allocation_size(pointer: *const u8) -> usize {
    if pointer.is_null() {
        0
    } else {
        // SAFETY: the caller supplies the live payload start owned by us.
        unsafe { (*pointer.cast::<Header>().sub(1)).length }
    }
}

/// Release an allocation, or do nothing for null.
///
/// # Safety
/// A nonnull pointer must be the live start of an allocation from this allocator,
/// and no other thread may access or free it afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_host_free(pointer: *mut u8) {
    if !pointer.is_null() {
        // SAFETY: our live metadata holds the original backing allocation's
        // exact Layout, including over-alignment, padding and large mappings.
        let header = unsafe { pointer.cast::<Header>().sub(1).read() };
        unsafe { HEAP.dealloc(header.base, header.layout) };
    }
}

/// Release a native std/System allocation using its stored backing layout.
///
/// # Safety
/// As `GlobalAlloc::dealloc`: pointer and the caller's original layout must
/// describe a live allocation from this allocator.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_host_dealloc(pointer: *mut u8, _size: usize, _align: usize) {
    unsafe { dross_host_free(pointer) };
}

/// Resize an allocation while preserving its alignment and existing bytes.
/// A failed nonzero request leaves the original allocation untouched. A zero
/// request frees a nonnull pointer and returns null; a null pointer allocates
/// with C malloc alignment.
///
/// # Safety
/// As `dross_host_free`, except a nonnull result replaces the caller's pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_host_realloc(pointer: *mut u8, size: usize) -> *mut u8 {
    if pointer.is_null() {
        return dross_host_alloc(size, 16, false);
    }
    if size == 0 {
        unsafe { dross_host_free(pointer) };
        return ptr::null_mut();
    }
    // SAFETY: metadata is live until a successful replacement frees pointer.
    let header = unsafe { &*pointer.cast::<Header>().sub(1) };
    let replacement = dross_host_alloc(size, header.layout.align(), false);
    if !replacement.is_null() {
        // SAFETY: distinct allocations, both covering the preserved byte count.
        unsafe {
            ptr::copy_nonoverlapping(pointer, replacement, header.length.min(size));
            dross_host_free(pointer);
        }
    }
    replacement
}
