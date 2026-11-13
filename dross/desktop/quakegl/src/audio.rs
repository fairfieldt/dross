//! QuakeGL has no audio stream: the shared SDL shim's audio calls report no device and do nothing,
//! and the engine runs with -nosound (see quake's engine_arguments).
use core::ffi::{c_int, c_void};

#[unsafe(no_mangle)]
pub extern "C" fn oscar_audio_open(_samples: c_int, _callback: Option<extern "C" fn(*mut c_void, *mut u8, c_int)>, _userdata: *mut c_void) -> c_int {
    -1
}
#[unsafe(no_mangle)]
pub extern "C" fn oscar_audio_close() {}
#[unsafe(no_mangle)]
pub extern "C" fn oscar_audio_pause(_pause: c_int) {}
#[unsafe(no_mangle)]
pub extern "C" fn oscar_audio_lock() {}
#[unsafe(no_mangle)]
pub extern "C" fn oscar_audio_unlock() {}
