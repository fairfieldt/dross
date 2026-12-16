//! The game, as `cmake/linux-modern.cmake` lists it without OpenGL and videos, and the platform layer. Nothing without
//! feature `engine`.
use std::{
    env, fs,
    path::{Path, PathBuf},
};

const MODULES: &[&str] = &[
    "D2Common",
    "D2CMP",
    "D2Lang",
    "D2Game",
    "D2Client",
    "Fog",
    "Storm",
    "D2Win",
    "D2gfx",
    "D2Sound",
    "D2Net",
    "D2Launch",
    "D2Hell",
    "D2Multi",
    "D2MCPClient",
    "Bnclient",
    "Game",
];
/// Parts of those modules the Linux build leaves out: the Mac's, the Windows resource loader and the Warden client.
const LEFT_OUT: &[&str] = &[
    "Source/D2gfx/Mac/",
    "Source/D2Hell/Mac/",
    "Source/D2Client/Core/Lng.cpp",
    "Source/D2Client/Warden/WardenClient.cpp",
    "Source/D2Client/Warden/NWardenClient/",
];
const CRASHY: &[&str] = &[
    "inspectorreport",
    "win/BlizzardError",
    "BlizzardError",
    "win/DebugHelp",
    "win/Logging",
    "win/Exception",
    "Utils",
    "win/Utils",
    "win/Context",
    "win/Module",
    "win/StackTrace",
];
/// Directories of headers the game's units aren't given.
const OTHER_HEADERS: &[&str] = &[
    "D2OpenGL",
    "MacSpecific",
    "StormMac",
    "D2Rave",
    "D2Uni",
    "D2Server",
    "D2VideoTest",
    "Launcher",
];

/// Every file under `directory` with this extension, sorted.
fn files(directory: &Path, extension: &str, deep: bool) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(directory).unwrap_or_else(|e| panic!("{}: {e}", directory.display()))
    {
        let path = entry.unwrap().path();
        if path.is_dir() {
            if deep {
                found.extend(files(&path, extension, true));
            }
        } else if path.extension().is_some_and(|e| e == extension) {
            found.push(path);
        }
    }
    found.sort();
    found
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=platform");
    for name in ["OSCAR_REDIVIVUS_SOURCE", "OSCAR_NATIVE_CXX"] {
        println!("cargo:rerun-if-env-changed={name}");
    }
    if env::var_os("CARGO_FEATURE_ENGINE").is_none() {
        return;
    }
    let root = PathBuf::from(
        env::var_os("OSCAR_REDIVIVUS_SOURCE").expect("Build this with build-native.py"),
    );
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let sdl = PathBuf::from(env::var_os("DEP_SDL3_INCLUDE").expect("oscar-sdl3's headers"));
    let source = root.join("Source");
    let forced = source.join("D2Headers/d2_platform.h");

    let mut base = cc::Build::new();
    native_compiler(&mut base, &out);
    base.include(&root)
        .include("platform/include")
        .include(&sdl)
        // It has no Dross: the Linux build is the one whose platform is the POSIX layer and nothing else.
        .define("D2_OS_LINUX", "1")
        .define("D2_TARGET_CLIENT", "1")
        .define("NDEBUG", None)
        .define("_GNU_SOURCE", None)
        .warnings(false);
    base.flag("-fsanitize=array-bounds").flag("-fsanitize-recover=array-bounds");
    let mut cxx = base.clone();
    cxx.cpp(true).cpp_link_stdlib(None).std("gnu++17");
    for flag in [
        "-w",
        "-fno-exceptions",
        "-fsigned-char",
        "-fwrapv",
        "-fno-strict-aliasing",
        "-fpascal-strings",
    ] {
        cxx.flag(flag);
    }
    cxx.flag("-include")
        .flag("platform/prelude.h")
        .flag("-include")
        .flag(source.join("D2Headers/D2Arch.h"));

    let mut headers: Vec<PathBuf> = files(&source, "h", true)
        .into_iter()
        .filter(|path| {
            !OTHER_HEADERS
                .iter()
                .any(|name| path.starts_with(source.join(name)))
        })
        .map(|path| path.parent().unwrap().to_owned())
        .collect();
    headers.sort();
    headers.dedup();

    let mut units = Vec::new();
    for module in MODULES {
        units.extend(files(&source.join(module), "cpp", true));
        units.push(source.join(format!("globals/{module}.cpp")));
    }
    units.push(source.join("globals/globals.cpp"));
    units.extend(
        CRASHY
            .iter()
            .map(|name| root.join(format!("3rdparty/crashy/src/{name}.cpp"))),
    );
    units.push(root.join("Redivivus/d2_static_init.cpp"));
    units.extend(
        files(&source.join("D2Uni/Src"), "cpp", false)
            .into_iter()
            .filter(|path| !path.ends_with("dspCore.cpp") && !path.ends_with("qdCore.cpp")),
    );
    units.retain(|path| {
        let name = path.strip_prefix(&root).unwrap().to_str().unwrap();
        path.exists() && !LEFT_OUT.iter().any(|out| name.starts_with(out))
    });
    units.sort();
    units.dedup();
    let entry = source.join("Game/Main.cpp");
    assert!(units.contains(&entry));

    let mut game = cxx.clone();
    game.includes(&headers).flag("-include").flag(&forced);
    // The game's main is called from the Rust main, which opens the window first.
    let mut main = game.clone();
    main.define("main", "diablo2_main").file(&entry);
    game.files(units.into_iter().filter(|path| *path != entry));

    // The Win32 layer: units that read the host's headers, and units written against the game's own.
    let (mut host, mut win32) = (cxx.clone(), cxx.clone());
    win32.flag("-include").flag(&forced);
    let strings = source.join("StormMac/Win32Posix/KernelString.cpp");
    for path in files(&source.join("StormMac/Win32Posix"), "cpp", false) {
        if path == strings {
            continue;
        }
        let text = fs::read_to_string(&path).unwrap();
        let reads_host = ["Win32PosixHost.h", "Win32PosixKernelPriv.h"]
            .iter()
            .any(|name| text.contains(&format!("#include \"Source/StormMac/Win32Posix/{name}\"")));
        if reads_host || path.ends_with("SocketsBsd.cpp") {
            host.file(path)
        } else {
            win32.file(path)
        };
    }
    let mut utf16 = cxx.clone();
    utf16.define("DROSS_U16_TRAITS", None).file(&strings);
    // What the original linked as DLLs: the video players (none: videos are skipped) and the JPEG library.
    let mut dlls = cxx.clone();
    dlls.includes(&headers).include(root.join("3rdparty/stb"));
    for name in [
        "3rdparty/modernstubs/bink_stub.cpp",
        "3rdparty/modernstubs/smack_stub.cpp",
        "3rdparty/modernstubs/crashy_posix.cpp",
        "Redivivus/x64/d2_ijl.cpp",
    ] {
        dlls.file(root.join(name));
    }
    let mut posix = base.clone();
    posix.std("gnu11").file("platform/posix.c");

    // Whole: a file with nothing but constructors, which set up the game's lists, has no symbol to bring it in.
    println!("cargo:rustc-link-arg=--whole-archive");
    for (name, mut build) in [
        ("d2entry", main),
        ("d2game", game),
        ("d2host", host),
        ("d2win32", win32),
        ("d2utf16", utf16),
        ("d2dlls", dlls),
        ("d2posix", posix),
    ] {
        build.cargo_metadata(false).compile(name);
        println!(
            "cargo:rustc-link-arg={}",
            out.join(format!("lib{name}.a")).display()
        );
    }
    println!("cargo:rustc-link-arg=--no-whole-archive");
    println!(
        "cargo:rustc-link-arg={}",
        env::var("OSCAR_NATIVE_CXX").unwrap()
    );
}

/// C and C++ for the native target go through the SDK's compiler (toolchain/mesa/compiler.py), as Quake's does.
fn native_compiler(build: &mut cc::Build, out: &Path) {
    assert_eq!(
        env::var("CARGO_CFG_TARGET_OS").as_deref(),
        Ok("dross"),
        "build the native program with build-native.py"
    );
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let compiler = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../toolchain/mesa/compiler.py")
        .canonicalize()
        .unwrap();
    println!("cargo:rerun-if-changed={}", compiler.display());
    let (wrapper, archiver) = (out.join("native-cc"), out.join("native-ar"));
    let script = format!(
        "#!/bin/sh\nfor arg; do case \"$arg\" in -std=gnu++*) set -- --cxx \"$@\"; break;; esac; done\nexec python3 {} --dross-arch={arch} \"$@\"\n",
        compiler.display()
    );
    fs::write(&wrapper, script).unwrap();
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
        .flag("-fno-sanitize=undefined")
        .flag("-fno-omit-frame-pointer");
    if arch == "aarch64" {
        build.flag("-mno-outline-atomics");
    } else {
        build.flag("-mno-red-zone");
    }
}
