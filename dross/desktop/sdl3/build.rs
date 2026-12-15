//! SDL's sources, as its CMakeLists.txt lists them for a platform of its own, and the Dross drivers. Nothing without
//! feature `native`. Dependents get the headers' directory as DEP_SDL3_INCLUDE.
use std::{
    env, fs,
    path::{Path, PathBuf},
};

/// Directories whose C files are all built: the parts every platform has, then the stand-ins for what Dross lacks.
const DIRECTORIES: &[&str] = &[
    "",
    "atomic",
    "audio",
    "camera",
    "core",
    "cpuinfo",
    "dynapi",
    "events",
    "io",
    "io/generic",
    "filesystem",
    "gpu",
    "joystick",
    "haptic",
    "hidapi",
    "locale",
    "main",
    "misc",
    "power",
    "process",
    "render",
    "render/software",
    "sensor",
    "stdlib",
    "storage",
    "thread",
    "time",
    "timer",
    "tray",
    "video",
    "video/yuv2rgb",
    "dialog",
    "audio/dummy",
    "video/dummy",
    "joystick/dummy",
    "haptic/dummy",
    "sensor/dummy",
    "loadso/dummy",
    "filesystem/dummy",
    "storage/generic",
    "locale/dummy",
    "misc/dummy",
    "dialog/dummy",
    "process/dummy",
    "tray/dummy",
    "time/unix",
    "main/generic",
    "thread/pthread",
    "timer/unix",
];

const REPLACED: &[&str] = &[
    "thread/pthread/SDL_systhread.c",
    "thread/pthread/SDL_syssem.c",
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=platform");
    println!("cargo:rerun-if-env-changed=OSCAR_SDL3_SOURCE");
    if env::var_os("CARGO_FEATURE_NATIVE").is_none() {
        return;
    }
    let source = PathBuf::from(
        env::var_os("OSCAR_SDL3_SOURCE").expect("Set OSCAR_SDL3_SOURCE to what fetch.py prints"),
    );
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let mut build = cc::Build::new();
    native_compiler(&mut build, &out);
    build
        .include("platform")
        .include(source.join("include"))
        .include(source.join("include/build_config"))
        .include(source.join("src"))
        .define("SDL_PLATFORM_PRIVATE", "1")
        .define("SDL_BUILD_MAJOR_VERSION", "3")
        .define("SDL_BUILD_MINOR_VERSION", "4")
        .define("SDL_BUILD_MICRO_VERSION", "22")
        .std("gnu11")
        .warnings(false);
    for directory in DIRECTORIES {
        let mut files: Vec<_> = fs::read_dir(source.join("src").join(directory))
            .unwrap_or_else(|e| panic!("SDL's src/{directory}: {e}"))
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|e| e == "c"))
            // Threads are in platform/SDL_drosslibc.c, and semaphores are the generic ones below.
            .filter(|path| !REPLACED.iter().any(|replaced| path.ends_with(replaced)))
            .collect();
        files.sort();
        build.files(files);
    }
    for file in ["SDL_drossvideo.c", "SDL_drossaudio.c", "SDL_drosslibc.c"] {
        build.file(Path::new("platform").join(file));
    }
    build.file(source.join("src/thread/generic/SDL_syssem.c"));
    build.compile("SDL3");
    println!("cargo:include={}", source.join("include").display());
}

/// C for the native target goes through the SDK's compiler (toolchain/mesa/compiler.py), as Quake's does.
fn native_compiler(build: &mut cc::Build, out: &Path) {
    assert_eq!(
        env::var("CARGO_CFG_TARGET_OS").as_deref(),
        Ok("dross"),
        "SDL here is for native Dross programs"
    );
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let compiler = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../toolchain/mesa/compiler.py")
        .canonicalize()
        .unwrap();
    println!("cargo:rerun-if-changed={}", compiler.display());
    let (wrapper, archiver) = (out.join("native-cc"), out.join("native-ar"));
    fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nexec python3 {} --dross-arch={arch} \"$@\"\n",
            compiler.display()
        ),
    )
    .unwrap();
    fs::write(&archiver, "#!/bin/sh\nexec zig ar \"$@\"\n").unwrap();
    #[cfg(unix)]
    for script in [&wrapper, &archiver] {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(script, fs::Permissions::from_mode(0o755)).unwrap();
    }
    build
        .compiler(&wrapper)
        .archiver(&archiver)
        .target(&format!("{arch}-unknown-linux-musl"))
        .host(&env::var("HOST").unwrap())
        .flag("-fno-sanitize=undefined");
    if arch == "aarch64" {
        build.flag("-mno-outline-atomics");
    }
}
