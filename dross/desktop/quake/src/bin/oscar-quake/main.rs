//! vkQuake in an Oscar window. The engine is unchanged: it renders with Vulkan through Mesa, and calls SDL 2 for
//! everything else. Here is what those calls reach: `platform/sdl.c` and `platform.rs`, and `wsi.rs`, a Vulkan
//! swapchain whose frames land in the window's native Memory. Bootstrap: `window`, and values `width` and `height`.
//! The argument `-basedir` says where the player's data is. An `audio` stream from the launcher gives it sound.
//!
//! The native build links no driver: it loads the Vulkan driver module the platform grants (`vulkan-driver`, with its
//! `gpu` connections) through dross-native-vulkan, one binary per CPU architecture. Its data, saves and config.cfg are
//! in the folder the launcher grants as `files` (`folder:Quake`, the user's Quake folder), which is the engine's base
//! directory, `/`; `files.rs` gives `platform/native.c` that folder's directories. The Linux build is the older one.
mod audio;
#[cfg(target_os = "dross")]
mod files;
mod platform;
mod wsi;

use dross_rt::bootstrap::Bootstrap;
use oscar_desktop::protocol::UNDERSTANDS_ADJUSTED;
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
        argv.extend(["-basedir".to_string(), "/".to_string()]);
        // A timedemo the desktop asks for (desktop.py --quake-demo).
        if let Some(demo) = b.value("demo") {
            argv.extend(["+timedemo".to_string(), demo.to_string()]);
        }
    }
    data::engine_arguments(&argv, width, height, audio::available())
}

#[cfg(not(target_os = "dross"))]
fn prepare(_: &Bootstrap, directory: &str) -> Result<(), String> {
    data::missing(directory).map_or(Ok(()), Err)
}

/// Admits the GPU, and checks the data is in the folder.
#[cfg(target_os = "dross")]
fn prepare(b: &Bootstrap, _: &str) -> Result<(), String> {
    dross_c_runtime::link();
    // The engine ends the process itself (Sys_Quit); this line is how a benchmark knows it did (deck/build-desktop.py).
    unsafe extern "C" {
        fn atexit(f: extern "C" fn()) -> c_int;
    }
    extern "C" fn quit() {
        println!("oscar-quake: quit");
    }
    // SAFETY: registers a function with no preconditions, run once at exit.
    unsafe { atexit(quit) };
    if let Err(error) = dross_native_vulkan::initialize(b) {
        println!("oscar-quake: GPU: {error}");
        return Err(String::from("Quake can't use the GPU."));
    }
    if !std::fs::metadata("/id1/pak0.pak").is_ok_and(|m| m.is_file()) {
        return Err(String::from("Quake data not found. Copy pak0.pak to Quake/id1 in your files."));
    }
    Ok(())
}

fn main() {
    let b = bootstrap();
    let width = b.value_u64("width").map_or(WIDTH, |w| w as u32);
    let height = b.value_u64("height").map_or(HEIGHT, |h| h as u32);
    let understands = if b.value("window-adjusted").is_some() { UNDERSTANDS_ADJUSTED } else { 0 };
    let window = Window::open_reading(b.handle("window").expect("window capability"), width, height, "Quake", understands)
        .expect("Quake window");
    // The server may have made it fit the screen.
    let (width, height) = window.dimensions();
    platform::install(window, b.value_u64("window-surfaces").map(|n| n as u32));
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
