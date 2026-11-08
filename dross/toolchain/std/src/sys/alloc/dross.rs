use crate::alloc::Layout;
use crate::sys::pal;
pub unsafe fn alloc(layout: Layout) -> *mut u8 {
    unsafe { pal::dross_host_alloc(layout.size(), layout.align(), false) }
}
pub unsafe fn alloc_zeroed(layout: Layout) -> *mut u8 {
    unsafe { pal::dross_host_alloc(layout.size(), layout.align(), true) }
}
pub unsafe fn dealloc(ptr: *mut u8, layout: Layout) {
    unsafe { pal::dross_host_dealloc(ptr, layout.size(), layout.align()) }
}
pub unsafe fn realloc(ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
    unsafe { super::realloc_fallback(ptr, layout, size) }
}
