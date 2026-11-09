use std::{
    alloc::{Layout, alloc, alloc_zeroed, dealloc},
    cell::RefCell,
    collections::BTreeMap,
    ffi::{c_int, c_void},
};
#[repr(C)]
struct Header {
    base: *mut u8,
    size: usize,
    align: usize,
    length: usize,
}
unsafe fn allocate(size: usize, alignment: usize, zero: bool) -> *mut c_void {
    let align = alignment.max(std::mem::align_of::<Header>());
    if !alignment.is_power_of_two() {
        *super::__errno_location() = super::EINVAL;
        return std::ptr::null_mut();
    }
    let Some(total) = size
        .max(1)
        .checked_add(align)
        .and_then(|n| n.checked_add(std::mem::size_of::<Header>()))
    else {
        *super::__errno_location() = super::ENOMEM;
        return std::ptr::null_mut();
    };
    let Ok(layout) = Layout::from_size_align(total, align) else {
        *super::__errno_location() = super::ENOMEM;
        return std::ptr::null_mut();
    };
    let base = if zero {
        alloc_zeroed(layout)
    } else {
        alloc(layout)
    };
    if base.is_null() {
        *super::__errno_location() = super::ENOMEM;
        return base.cast();
    }
    let ptr =
        ((base as usize + std::mem::size_of::<Header>() + align - 1) & !(align - 1)) as *mut u8;
    ptr.cast::<Header>().sub(1).write(Header {
        base,
        size: total,
        align,
        length: size,
    });
    ptr.cast()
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
    if !p.is_null() {
        let h = p.cast::<Header>().sub(1).read();
        dealloc(h.base, Layout::from_size_align_unchecked(h.size, h.align));
    }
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
    let h = &*p.cast::<Header>().sub(1);
    let new = allocate(n, h.align, false);
    if !new.is_null() {
        std::ptr::copy_nonoverlapping(p.cast::<u8>(), new.cast(), h.length.min(n));
        free(p);
    }
    new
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
