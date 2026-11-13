//! vkQuake in an Oscar window. The engine is unchanged: it renders with Vulkan through Mesa, and calls SDL 2 for
//! everything else. Here is what those calls reach: `platform/sdl.c` and `platform.rs`, and `wsi.rs`, a Vulkan
//! swapchain whose frames land in the window's native Memory. Bootstrap: `window`, and values `width` and `height`.
//! The argument `-basedir` says where the player's data is. An `audio` stream from the launcher gives it sound.
//!
//! The M2 build is native, on static Honeykrisp (`gpu`: the launcher's renderer connection to the AGX owner). Its data
//! comes as read-only Memory the launcher grants, `quake/PATH` for each file below the value `quake` (default
//! `/root/quake`); `platform/native.c` serves those to the engine.
mod audio;
mod platform;
mod wsi;

use dross_rt::bootstrap::Bootstrap;
use oscar_desktop_native::window::Window;
use oscar_quake::data;
use std::ffi::{CString, c_char, c_int};

const WIDTH: u32 = 960;
const HEIGHT: u32 = 600;

unsafe extern "C" {
    /// The engine's `main`; see `build.rs`.
    fn quake_main(argc: c_int, argv: *mut *mut c_char) -> c_int;
}

#[cfg(not(target_os = "dross"))]
fn bootstrap() -> Bootstrap {
    use dross_rt::{Handle, sys};
    let b = Bootstrap::read(Handle(1)).expect("Quake bootstrap");
    let _ = sys::close(Handle(1));
    b
}

#[cfg(target_os = "dross")]
fn bootstrap() -> Bootstrap {
    dross_native_vulkan::take_bootstrap().expect("Quake bootstrap")
}

/// The engine's arguments and data directory. Natively the arguments are the launcher's `arg` values and the directory
/// its value `quake`; as a Linux program the launcher puts `-basedir` in argv.
fn arguments(b: &Bootstrap, width: u32, height: u32) -> (Vec<String>, String) {
    let mut argv: Vec<String> = std::env::args().collect();
    if cfg!(target_os = "dross") {
        argv.extend(["-basedir".to_string(), b.value("quake").unwrap_or(data::DEFAULT_DIRECTORY).to_string()]);
    }
    data::engine_arguments(&argv, width, height, audio::available())
}

#[cfg(not(target_os = "dross"))]
fn prepare(_: &Bootstrap, directory: &str) -> Result<(), String> {
    data::missing(directory).map_or(Ok(()), Err)
}

/// Admits the GPU, then maps each granted file and hands it to `native.c` under `directory`.
#[cfg(target_os = "dross")]
fn prepare(b: &Bootstrap, directory: &str) -> Result<(), String> {
    use dross_rt::sys;
    unsafe extern "C" {
        fn oq_vfs_add(path: *const c_char, data: *const u8, size: usize) -> c_int;
    }
    dross_c_runtime::link();
    if let Err(error) = dross_native_vulkan::initialize(b) {
        println!("oscar-quake: GPU: {error}");
        return Err(String::from("Quake needs the GPU, which this desktop doesn't give it."));
    }
    let mut pak = false;
    for (name, handle) in &b.handles {
        let Some(path) = name.strip_prefix("quake/") else { continue };
        let Ok(size) = sys::mem_size(*handle) else { continue };
        let Ok(at) = sys::vm_map(*handle, 0, size, 0, dross_abi::vm::READ) else { continue };
        // Granted Memory is whole pages; a text file's tail is zeros.
        // SAFETY: the read-only mapping just made, kept for the life of the process.
        let bytes = unsafe { std::slice::from_raw_parts(at as *const u8, size as usize) };
        let length = if path.ends_with(".pak") { bytes.len() } else { bytes.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1) };
        let Ok(full) = CString::new(format!("{directory}/{path}")) else { continue };
        // SAFETY: a C string and the mapping above, which outlives the engine.
        if unsafe { oq_vfs_add(full.as_ptr(), bytes.as_ptr(), length) } == 0 {
            pak |= path == "id1/pak0.pak";
        }
    }
    if pak { Ok(()) } else { Err(String::from("Quake data not found. This desktop was built without pak0.pak.")) }
}

fn main() {
    let b = bootstrap();
    let width = b.value_u64("width").map_or(WIDTH, |w| w as u32);
    let height = b.value_u64("height").map_or(HEIGHT, |h| h as u32);
    let window = Window::open(b.handle("window").expect("window capability"), width, height, "Quake").expect("Quake window");
    platform::install(window);
    if let Some(stream) = b.handle("audio") {
        audio::install(stream);
    }
    let (arguments, directory) = arguments(&b, width, height);
    if let Err(message) = prepare(&b, &directory) {
        println!("oscar-quake: {message}");
        platform::show(&message);
        return;
    }
    let run = move || {
        let arguments: Vec<CString> = arguments.into_iter().map(|a| CString::new(a).expect("argument contains NUL")).collect();
        let mut pointers: Vec<*mut c_char> = arguments.iter().map(|a| a.as_ptr() as *mut c_char).collect();
        pointers.push(std::ptr::null_mut());
        // SAFETY: the arguments outlive the engine, which ends the process itself.
        unsafe {
            quake_main(arguments.len() as c_int, pointers.as_mut_ptr());
        }
    };
    if cfg!(target_os = "dross") {
        // The engine keeps large arrays on its stack, sized for a Linux main thread's 8 MiB; a native main thread's
        // is the runtime's choice, so it runs on a thread whose size is given here.
        let engine = std::thread::Builder::new().name("quake".into()).stack_size(16 << 20).spawn(run).expect("engine thread");
        let _ = engine.join();
    } else {
        run();
    }
}
