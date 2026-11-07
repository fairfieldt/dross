//! The engine, as QuakeSpasm's `Quake/Makefile` lists it for Linux without music codecs, and the platform layer.
use std::env;

const ROOT: &str = "vendor/quakespasm/Quake";
const SOURCES: &[&str] = &[
    "strlcat", "strlcpy", "gl_refrag", "gl_rlight", "gl_rmain", "gl_fog", "gl_rmisc", "r_part", "r_world", "gl_screen",
    "gl_sky", "gl_warp", "gl_vidsdl", "gl_draw", "image", "gl_texmgr", "gl_mesh", "r_sprite", "r_alias", "r_brush", "gl_model",
    "in_sdl", "snd_dma", "snd_mix", "snd_mem", "bgmusic", "snd_codec", "snd_sdl", "cd_null", "net_bsd", "net_udp", "net_dgrm",
    "net_loop", "net_main", "chase", "cl_demo", "cl_input", "cl_main", "cl_parse", "cl_tent", "console", "keys", "menu", "sbar",
    "view", "wad", "cmd", "common", "miniz", "crc", "cvar", "cfgfile", "host", "host_cmd", "mathlib", "pr_cmds", "pr_edict",
    "pr_exec", "sv_main", "sv_move", "sv_phys", "sv_user", "world", "zone", "pl_linux", "sys_sdl_unix", "main_sdl",
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=platform");
    println!("cargo:rerun-if-changed=../quake/platform");
    println!("cargo:rerun-if-changed={ROOT}");
    println!("cargo:rerun-if-env-changed=OSCAR_GL_INCLUDE");
    let mesa = env::var("OSCAR_GL_INCLUDE").expect("Build this with build-musl.sh");
    let mut build = cc::Build::new();
    build
        .include("platform/include")
        .include("../quake/platform/include")
        .include(ROOT)
        .include(mesa)
        .define("USE_SDL2", None)
        .define("_FILE_OFFSET_BITS", "64")
        .define("_GNU_SOURCE", None)
        .define("NDEBUG", None)
        // The engine's main is called from the Rust main, which opens the window first.
        .define("main", "quake_main")
        .std("gnu11")
        .warnings(false)
        .flag("-fno-common")
        .flag("-fno-sanitize=undefined");
    for source in SOURCES {
        build.file(format!("{ROOT}/{source}.c"));
    }
    build.file("../quake/platform/sdl.c").file("platform/gl.c");
    build.compile("quakespasm");
}
