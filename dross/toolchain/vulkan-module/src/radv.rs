//! Mesa's RADV on AMD GCN, through gpud: one fresh gpud connection.
use std::ffi::{CStr, c_char, c_void};
use std::sync::atomic::{AtomicBool, Ordering};

pub const NAME: &CStr = c"radv";
pub const SHUTDOWN: Option<unsafe extern "C" fn()> = None;

static ADMITTED: AtomicBool = AtomicBool::new(false);

unsafe extern "C" {
    fn radv_GetInstanceProcAddr(instance: *mut c_void, name: *const c_char) -> *const c_void;
}

/// The program's one `gpu` handle is its own gpud connection.
pub fn initialize(gpus: &[u32]) -> i32 {
    let [gpu] = gpus else {
        for &g in gpus {
            let _ = dross_rt::sys::close(dross_rt::sys::Handle(g));
        }
        return 22;
    };
    match dross_native_mesa::initialize_channel(*gpu) {
        0 => {
            ADMITTED.store(true, Ordering::Release);
            0
        }
        status => status.abs().max(1),
    }
}

pub unsafe extern "C" fn get_instance_proc_addr(instance: *mut c_void, name: *const c_char) -> *const c_void {
    if !ADMITTED.load(Ordering::Acquire) {
        return std::ptr::null();
    }
    unsafe { radv_GetInstanceProcAddr(instance, name) }
}
