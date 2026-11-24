#[cfg(target_os = "dross")]
fn thread_stack_lowest_address() -> Option<usize> {
    use core::ffi::c_void;
    unsafe extern "C" {
        fn dross_thread_stack_bounds(low: *mut *mut c_void, high: *mut *mut c_void) -> i32;
    }
    let (mut low, mut high) = (core::ptr::null_mut(), core::ptr::null_mut());
    // SAFETY: The native runtime writes only these two live output pointers.
    let result = unsafe { dross_thread_stack_bounds(&raw mut low, &raw mut high) };
    (result == 0 && low.addr() < high.addr()).then_some(low.addr())
}
