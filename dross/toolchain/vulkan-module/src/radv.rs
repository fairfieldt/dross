//! Mesa's RADV on AMD GCN, through gpud: one fresh gpud connection, and gpud's factory to connect again.
use std::ffi::{CStr, c_char, c_void};
use std::sync::atomic::{AtomicBool, Ordering};

pub const NAME: &CStr = c"radv";
pub const SHUTDOWN: Option<unsafe extern "C" fn()> = None;
pub const DIAGNOSTICS: Option<unsafe extern "C" fn(*mut u8, usize) -> usize> = Some(diagnostics);
pub const HOLD_FACTORY: Option<unsafe extern "C" fn(u32) -> i32> = Some(hold_factory);

unsafe extern "C" fn diagnostics(out: *mut u8, capacity: usize) -> usize {
    use std::fmt::Write;
    let mut text = String::new();
    for (name, (count, total, max)) in ["SubmitSuccess", "WaitSuccess"]
        .into_iter()
        .zip(dross_native_mesa::successful_work())
    {
        let _ = writeln!(text, "{name} {count} {total} {max}");
    }
    let copied = text.len().min(capacity);
    if copied > 0 {
        unsafe { std::ptr::copy_nonoverlapping(text.as_ptr(), out, copied) };
    }
    text.len()
}

/// gpud's factory, kept by the adapter to connect again if gpud restarts.
unsafe extern "C" fn hold_factory(channel: u32) -> i32 {
    dross_native_mesa::hold_factory(channel).abs()
}

static ADMITTED: AtomicBool = AtomicBool::new(false);

unsafe extern "C" {
    // Mesa's common implementation, which the driver installs in its device dispatch table.
    fn vk_common_GetDeviceProcAddr(device: *mut c_void, name: *const c_char) -> *const c_void;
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

pub unsafe extern "C" fn get_instance_proc_addr(
    instance: *mut c_void,
    name: *const c_char,
) -> *const c_void {
    if !ADMITTED.load(Ordering::Acquire) {
        return std::ptr::null();
    }
    unsafe { radv_GetInstanceProcAddr(instance, name) }
}

pub unsafe extern "C" fn get_device_proc_addr(
    device: *mut c_void,
    name: *const c_char,
) -> *const c_void {
    if !ADMITTED.load(Ordering::Acquire) {
        return std::ptr::null();
    }
    unsafe { vk_common_GetDeviceProcAddr(device, name) }
}
