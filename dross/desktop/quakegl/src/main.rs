//! QuakeSpasm in an Oscar window. The engine is unchanged: it renders with desktop OpenGL through Mesa, and calls SDL 2
//! for everything else. `platform/gl.c` gives it a context and copies each frame to the window's native Memory.
//! Bootstrap: `window`, and values `width` and `height`; `audio`, a stream from the launcher, gives it sound. The
//! argument `-basedir` says where the player's data is.
#[path = "../../quake/src/bin/oscar-quake/audio.rs"]
mod audio;
// oscar-quake's: QuakeGL uses its one-surface part, not the swapchain's surfaces.
#[allow(dead_code)]
#[path = "../../quake/src/bin/oscar-quake/platform.rs"]
mod platform;

use dross_rt::{Handle, bootstrap::Bootstrap, sys};
use oscar_desktop_native::window::Window;
use oscar_quake::data;
use std::{
    ffi::{CString, c_char, c_int},
    time::Duration,
};

const WIDTH: u32 = 640;
const HEIGHT: u32 = 400;

unsafe extern "C" {
    /// The engine's `main`; see `build.rs`.
    fn quake_main(argc: c_int, argv: *mut *mut c_char) -> c_int;
}

/// The window's Memory, for `gl.c`.
#[unsafe(no_mangle)]
pub extern "C" fn oscar_surface() -> *mut u8 {
    platform::surface_at(0).expect("window surface").0
}

/// Waits for the window server to take the last frame. Zero if it hasn't in `ms`, and this frame should be dropped.
#[unsafe(no_mangle)]
pub extern "C" fn oscar_wait_frame(ms: u64) -> c_int {
    platform::wait_for_frame(Duration::from_millis(ms)) as c_int
}

#[unsafe(no_mangle)]
pub extern "C" fn oscar_present() {
    platform::present_ready();
}

fn main() {
    let b = Bootstrap::read(Handle(1)).expect("Quake bootstrap");
    let _ = sys::close(Handle(1));
    let width = b.value_u64("width").map_or(WIDTH, |w| w as u32);
    let height = b.value_u64("height").map_or(HEIGHT, |h| h as u32);
    let window = Window::open(b.handle("window").expect("window capability"), width, height, "Quake").expect("Quake window");
    // QuakeGL draws on the CPU into the one surface, free again at FrameDone.
    platform::install(window, None);
    if let Some(stream) = b.handle("audio") {
        audio::install(stream);
    }
    let argv: Vec<String> = std::env::args().collect();
    let (arguments, directory) = data::engine_arguments(&argv, width, height, audio::available());
    if let Some(message) = data::missing(&directory) {
        println!("oscar-quakegl: {message}");
        platform::show(&message);
        return;
    }
    let arguments: Vec<CString> = arguments.into_iter().map(|a| CString::new(a).expect("argument contains NUL")).collect();
    let mut pointers: Vec<*mut c_char> = arguments.iter().map(|a| a.as_ptr() as *mut c_char).collect();
    pointers.push(std::ptr::null_mut());
    // SAFETY: the arguments outlive the engine, which ends the process itself.
    unsafe {
        quake_main(arguments.len() as c_int, pointers.as_mut_ptr());
    }
}
