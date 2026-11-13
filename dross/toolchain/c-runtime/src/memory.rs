unsafe extern "C" {
    fn dross_host_alloc(size: usize, align: usize, zero: bool) -> *mut u8;
    fn dross_host_allocation_size(pointer: *const u8) -> usize;
    fn dross_host_free(pointer: *mut u8);
    fn dross_host_realloc(pointer: *mut u8, size: usize) -> *mut u8;
}
use std::{
    cell::RefCell,
    collections::BTreeMap,
    ffi::{c_int, c_void},
};
unsafe fn allocate(size: usize, alignment: usize, zero: bool) -> *mut c_void {
    if !alignment.is_power_of_two() {
        *super::__errno_location() = super::EINVAL;
        return std::ptr::null_mut();
    }
    let pointer = dross_host_alloc(size, alignment, zero);
    if pointer.is_null() {
        *super::__errno_location() = super::ENOMEM;
    }
    pointer.cast()
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn malloc(n: usize) -> *mut c_void {
    allocate(n, 16, false)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn calloc(n: usize, size: usize) -> *mut c_void {
    match n.checked_mul(size) {
        Some(n) => allocate(n, 16, true),
        None => {
            *super::__errno_location() = super::ENOMEM;
            std::ptr::null_mut()
        }
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn free(p: *mut c_void) {
    dross_host_free(p.cast());
}
/// Exact requested writable bytes for a live native C or std/System allocation.
/// Null reports zero; other pointers must have this allocator's provenance.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn malloc_usable_size(p: *mut c_void) -> usize {
    dross_host_allocation_size(p.cast())
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn realloc(p: *mut c_void, n: usize) -> *mut c_void {
    if p.is_null() {
        return malloc(n);
    }
    if n == 0 {
        free(p);
        return std::ptr::null_mut();
    }
    let new = dross_host_realloc(p.cast(), n);
    if new.is_null() {
        *super::__errno_location() = super::ENOMEM;
    }
    new.cast()
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aligned_alloc(a: usize, n: usize) -> *mut c_void {
    if a == 0 || n % a != 0 {
        *super::__errno_location() = super::EINVAL;
        return std::ptr::null_mut();
    }
    allocate(n, a, false)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn posix_memalign(out: *mut *mut c_void, a: usize, n: usize) -> c_int {
    if a < std::mem::size_of::<usize>() || !a.is_power_of_two() {
        return super::EINVAL;
    }
    let p = allocate(n, a, false);
    if p.is_null() {
        super::ENOMEM
    } else {
        *out = p;
        0
    }
}
#[repr(C)]
pub struct EmuTlsControl {
    size: usize,
    align: usize,
    index: usize,
    template: *const u8,
}
struct Slot(*mut c_void);
impl Drop for Slot {
    fn drop(&mut self) {
        unsafe { free(self.0) }
    }
}
thread_local! {static EMUTLS:RefCell<BTreeMap<usize,Slot>>=const{RefCell::new(BTreeMap::new())};}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __emutls_get_address(control: *const EmuTlsControl) -> *mut c_void {
    EMUTLS.with(|slots| {
        let mut slots = slots.borrow_mut();
        let slot = slots.entry(control as usize).or_insert_with(|| {
            let c = &*control;
            let p = allocate(c.size, c.align, true);
            if p.is_null() {
                super::abort();
            }
            if !c.template.is_null() {
                std::ptr::copy_nonoverlapping(c.template, p.cast(), c.size);
            }
            Slot(p)
        });
        slot.0
    })
}
