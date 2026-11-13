//! Browser data: a persistent profile in the delegated files directory, or memory only.
use std::path::PathBuf;

use dross_rt::deadline::{Deadline, Duration};

/// With a files grant, Servo keeps its profile (storage, cookies) in `/profile` there.
/// Without one, SQLite runs in memory and nothing outlives the process.
pub fn configure() -> servo::Opts {
    if !dross_host::has_files() {
        dross_sqlite::initialize_ephemeral().expect("ephemeral SQLite backend");
        println!("browser: profile=memory");
        return servo::Opts::default();
    }
    let profile = PathBuf::from("/profile");
    let temporary = PathBuf::from("/tmp");
    std::fs::create_dir_all(&profile).expect("browser profile directory");
    std::fs::create_dir_all(&temporary).expect("browser temporary directory");
    // SAFETY: the process environment is behind a process-local lock and no
    // engine thread has started yet.
    unsafe { std::env::set_var("TMPDIR", &temporary) };
    std::env::set_current_dir(&profile).expect("browser working directory");
    let files = dross_host::files(Deadline::from_now(Duration::from_millis(5000)))
        .expect("delegated browser files");
    dross_sqlite::initialize(dross_sqlite::Config {
        files,
        working_directory: profile.clone(),
        temporary_directory: temporary,
    })
    .expect("native browser SQLite VFS");
    // Compiled shaders and pipelines, so a later start skips the driver's compile.
    unsafe extern "C" {
        fn dross_gl_shader_cache_enable(path: *const u8, length: usize) -> std::ffi::c_int;
    }
    let cache = "/profile/gpu-cache";
    // SAFETY: the path is live UTF-8 for the call; native-gl copies it.
    match unsafe { dross_gl_shader_cache_enable(cache.as_ptr(), cache.len()) } {
        0 => println!("browser: shader cache={cache}"),
        _ => println!("browser: shader cache off"),
    }
    println!("browser: profile=/profile");
    servo::Opts {
        config_dir: Some(profile),
        ..Default::default()
    }
}
