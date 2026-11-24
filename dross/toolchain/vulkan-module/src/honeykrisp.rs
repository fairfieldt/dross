//! Mesa's Honeykrisp on the M2's AGX, through agxd: one renderer connection, admitted by native-agx.
use std::ffi::{CStr, c_char, c_void};
use std::sync::atomic::{AtomicBool, Ordering};

pub const NAME: &CStr = c"honeykrisp";
pub const SHUTDOWN: Option<unsafe extern "C" fn()> = None;
pub const DIAGNOSTICS: Option<unsafe extern "C" fn(*mut u8, usize) -> usize> = Some(diagnostics);
pub const HOLD_FACTORY: Option<unsafe extern "C" fn(u32) -> i32> = Some(hold_factory);

/// agxd's factory, kept by native-agx to connect again if agxd restarts.
unsafe extern "C" fn hold_factory(channel: u32) -> i32 {
    // SAFETY: the module owns this handle; native-agx consumes it on every path.
    match unsafe { dross_native_agx::hold_factory(channel) } {
        Ok(()) => 0,
        Err(e) => e.0.max(1),
    }
}

/// native-agx's timing of each agxd call: `OPERATION COUNT TOTAL_NS MAX_NS` lines.
unsafe extern "C" fn diagnostics(out: *mut u8, capacity: usize) -> usize {
    use std::fmt::Write;
    let mut text = String::new();
    for (op, count, total, max) in dross_native_agx::timing::snapshot() {
        let _ = writeln!(text, "{op:?} {count} {total} {max}");
    }
    for (name, (count, total, max)) in ["SubmitSuccess", "WaitSuccess"]
        .into_iter()
        .zip(dross_native_agx::timing::successful_work())
    {
        let _ = writeln!(text, "{name} {count} {total} {max}");
    }
    let n = text.len().min(capacity);
    if n > 0 {
        unsafe { std::ptr::copy_nonoverlapping(text.as_ptr(), out, n) };
    }
    text.len()
}

static ADMITTED: AtomicBool = AtomicBool::new(false);

unsafe extern "C" {
    // Mesa's common implementation, which the driver installs in its device dispatch table.
    fn vk_common_GetDeviceProcAddr(device: *mut c_void, name: *const c_char) -> *const c_void;
    fn hk_GetInstanceProcAddr(instance: *mut c_void, name: *const c_char) -> *const c_void;
}

/// The program's one `gpu` handle is its agxd renderer connection.
pub fn initialize(gpus: &[u32]) -> i32 {
    let [gpu] = gpus else {
        for &g in gpus {
            let _ = dross_rt::sys::close(dross_rt::sys::Handle(g));
        }
        return 22;
    };
    // SAFETY: the module owns this handle; native-agx consumes it on every path.
    match unsafe { dross_native_agx::initialize_channel(*gpu) } {
        Ok(()) => {
            ADMITTED.store(true, Ordering::Release);
            0
        }
        Err(e) => e.0.max(1),
    }
}

pub unsafe extern "C" fn get_instance_proc_addr(
    instance: *mut c_void,
    name: *const c_char,
) -> *const c_void {
    if !ADMITTED.load(Ordering::Acquire) {
        return std::ptr::null();
    }
    unsafe { hk_GetInstanceProcAddr(instance, name) }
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
