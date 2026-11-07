//! One Oscar window for a C program started with a `window` bootstrap handle.
//! Pixels are 32-bit BGRX, in rows of the window's own width.
use dross_rt::{Handle, bootstrap::Bootstrap, sys};
use oscar_desktop_native::window::Window;
use std::ffi::{CStr, c_char};

static mut WINDOW: Option<Window> = None;

/// Open the window. Returns its pixels, or null when this process has none.
///
/// # Safety
/// Single-threaded; `title` is a C string. Call once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oscar_window_open(width: u32, height: u32, title: *const c_char) -> *mut u32 {
    let Ok(boot) = Bootstrap::read(Handle(1)) else { return std::ptr::null_mut() };
    let _ = sys::close(Handle(1));
    let Some(channel) = boot.handle("window") else { return std::ptr::null_mut() };
    let title = unsafe { CStr::from_ptr(title) }.to_str().unwrap_or("OpenGL");
    let Ok(window) = Window::open(channel, width, height, title) else { return std::ptr::null_mut() };
    let pixels = window.shared_memory().0.cast();
    unsafe { *(&raw mut WINDOW) = Some(window) };
    pixels
}

/// Show what the pixels hold and wait for the compositor to take it, up to `ms`.
/// Returns 0 once acknowledged.
///
/// # Safety
/// After `oscar_window_open` succeeded, on the same thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oscar_window_present(ms: u64) -> i32 {
    let Some(window) = (unsafe { (*(&raw mut WINDOW)).as_mut() }) else { return -1 };
    if window.present_ready().is_err() {
        return -2;
    }
    let deadline = sys::after_ms(ms);
    while !window.can_present() {
        if window.poll(deadline).is_err() {
            return -3;
        }
    }
    0
}
