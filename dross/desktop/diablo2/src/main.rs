//! Diablo II in an Oscar window: Redivivus, the 1.14d game rebuilt from source, with its software renderer on SDL 3
//! (`../sdl3`). Its Win32 layer reaches `platform/posix.c` and `files.rs`.
//!
//! Bootstrap: `window`, and values `width` and `height`; `files`, the user's Diablo2 folder, which holds the player's
//! own MPQ archives and gets the saves and settings; and `audio-view`, without which the game is silent.
mod files;
mod memory;

use oscar_desktop::protocol::{UNDERSTANDS_ADJUSTED, UNDERSTANDS_SECONDARY};
use oscar_desktop_native::window::Window;
use std::ffi::{CString, c_char, c_int};

const WIDTH: u32 = 800;
const HEIGHT: u32 = 600;
/// What the game won't start without: every archive but `d2video.mpq`, the first game's videos.
const ARCHIVES: [&str; 10] = [
    "d2data.mpq",
    "d2char.mpq",
    "d2sfx.mpq",
    "d2speech.mpq",
    "d2music.mpq",
    "d2exp.mpq",
    "d2xmusic.mpq",
    "d2xtalk.mpq",
    "d2xvideo.mpq",
    "patch_d2.mpq",
];

unsafe extern "C" {
    /// The game's `main`; see `build.rs`.
    fn diablo2_main(argc: c_int, argv: *mut *mut c_char) -> c_int;
}

/// The archives missing from the folder, whatever case their names are in.
fn missing() -> Vec<&'static str> {
    let here: Vec<String> = std::fs::read_dir("/")
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.file_name().to_string_lossy().to_ascii_lowercase())
                .collect()
        })
        .unwrap_or_default();
    ARCHIVES
        .into_iter()
        .filter(|name| !here.iter().any(|n| n == name))
        .collect()
}

fn main() {
    let b = dross_host::take_bootstrap().expect("Diablo II bootstrap");
    let width = b.value_u64("width").map_or(WIDTH, |w| w as u32);
    let height = b.value_u64("height").map_or(HEIGHT, |h| h as u32);
    let pointer = b.value("window-pointer").is_some();
    let mut understands = 0;
    if b.value("window-adjusted").is_some() {
        understands |= UNDERSTANDS_ADJUSTED;
    }
    if pointer {
        understands |= UNDERSTANDS_SECONDARY;
    }
    let window = Window::open_reading(
        b.handle("window").expect("window capability"),
        width,
        height,
        "Diablo II",
        understands,
    )
    .expect("Diablo II window");
    let missing = missing();
    if !missing.is_empty() {
        let missing = missing.join(", ");
        println!("oscar-diablo2: missing {missing}");
        oscar_sdl3::install(window, pointer);
        oscar_sdl3::show(&format!(
            "Copy your Diablo II MPQ files to the Diablo2 folder in your files. Missing: {missing}"
        ));
        return;
    }
    // The folder is the game's installation, its saves and its settings (Win32Posix/KernelPaths.cpp), whose
    // constructors read these.
    for (name, value) in [
        ("HOME", "/"),
        ("TMPDIR", "/"),
        ("D2_INSTALL_DIR", "/"),
        ("D2_MPQ_DIR", "/"),
        ("D2_REGISTRY", "/Registry.ini"),
    ] {
        // SAFETY: there is no other thread yet.
        unsafe { std::env::set_var(name, value) };
    }
    // Input and screenshots from a file, for a run with nobody at the keyboard (Win32Posix/UserScript.cpp).
    if std::fs::metadata("/script.txt").is_ok() {
        // SAFETY: as above.
        unsafe { std::env::set_var("D2_POSIX_SCRIPT", "/script.txt") };
    }
    dross_c_runtime::link();
    oscar_sdl3::install(window, pointer);
    if let Some(view) = b.handle("audio-view") {
        oscar_sdl3::install_audio(view);
    }
    let arguments: Vec<CString> = std::env::args()
        .chain(["-w".into()])
        .map(|a| CString::new(a).expect("argument contains NUL"))
        .collect();
    let run = move || {
        let mut pointers: Vec<*mut c_char> = arguments
            .iter()
            .map(|a| a.as_ptr() as *mut c_char)
            .collect();
        pointers.push(std::ptr::null_mut());
        // SAFETY: the arguments outlive the game, which ends the process itself.
        let status = unsafe { diablo2_main(arguments.len() as c_int, pointers.as_mut_ptr()) };
        println!("oscar-diablo2: quit ({status})");
        dross_c_runtime::finish();
        std::process::exit(status);
    };
    // The game is written for a main thread's 8 MiB of stack; a native one's is the runtime's choice.
    let game = std::thread::Builder::new()
        .name("diablo2".into())
        .stack_size(16 << 20)
        .spawn(run)
        .expect("game thread");
    let _ = game.join();
}
