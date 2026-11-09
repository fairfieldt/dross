use dross_rt::sys;
use std::{
    ffi::c_void,
    sync::{Mutex, OnceLock, atomic::AtomicU32},
};
unsafe extern "C" {
    static __init_array_start: usize;
    static __init_array_end: usize;
}
static INITIALIZED: OnceLock<()> = OnceLock::new();
pub(crate) fn initialize() {
    INITIALIZED.get_or_init(|| unsafe {
        let start = std::ptr::addr_of!(__init_array_start);
        let end = std::ptr::addr_of!(__init_array_end);
        let count = (end as usize - start as usize) / std::mem::size_of::<usize>();
        for &entry in std::slice::from_raw_parts(start, count) {
            if entry != 0 {
                let f: unsafe extern "C" fn() = std::mem::transmute(entry);
                f();
            }
        }
    });
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_c_park_u32(p: *const AtomicU32, value: u32) -> i32 {
    sys::park(&*p, value, u64::MAX)
        .err()
        .map_or(0, |e| e as i32)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_c_wake_u32(p: *const AtomicU32) {
    let _ = sys::unpark(&*p, u64::MAX);
}
static DESTRUCTORS: Mutex<Vec<(unsafe extern "C" fn(*mut c_void), usize, usize)>> =
    Mutex::new(Vec::new());
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __cxa_atexit(
    f: unsafe extern "C" fn(*mut c_void),
    arg: *mut c_void,
    dso: *mut c_void,
) -> i32 {
    DESTRUCTORS
        .lock()
        .unwrap()
        .push((f, arg as usize, dso as usize));
    0
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __cxa_finalize(dso: *mut c_void) {
    loop {
        let entry = {
            let mut entries = DESTRUCTORS.lock().unwrap();
            entries
                .iter()
                .rposition(|e| dso.is_null() || e.2 == dso as usize)
                .map(|i| entries.remove(i))
        };
        let Some((f, arg, _)) = entry else {
            break;
        };
        f(arg as *mut c_void);
    }
}
pub fn finish() {
    unsafe {
        __cxa_finalize(std::ptr::null_mut());
    }
}

unsafe extern "C" fn at_exit_thunk(p: *mut c_void) {
    let f: unsafe extern "C" fn() = unsafe { std::mem::transmute(p) };
    unsafe {
        f();
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn atexit(f: unsafe extern "C" fn()) -> i32 {
    unsafe { __cxa_atexit(at_exit_thunk, f as *mut c_void, std::ptr::null_mut()) }
}
