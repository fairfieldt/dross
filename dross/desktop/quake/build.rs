//! The engine, as vkQuake's `meson.build` lists it, and the platform layer. Nothing without feature `engine`.
use std::{
    env,
    fmt::Write,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

const ROOT: &str = "vendor/vkQuake";
/// As `meson.build`'s `shaders`.
const SHADERS: &[&str] = &[
    "alias.vert",
    "md5.vert",
    "basic.vert",
    "fte_particles.frag",
    "fte_particles_msaa.frag",
    "basic_alphatest.frag",
    "basic_notex.frag",
    "draw_pic.frag",
    "draw_pic_alphatest.frag",
    "draw_pic_xbr.frag",
    "draw_pic_xbr_alphatest.frag",
    "draw_pic_xbr.vert",
    "cs_tex_warp.comp",
    "indirect.comp",
    "indirect_clear.comp",
    "postprocess.frag",
    "scene_upscale.frag",
    "ssao_composite.frag",
    "ssao_composite_debug.frag",
    "ssao_composite_msaa_debug.frag",
    "ssao_prepare.comp",
    "ssao_prepare_msaa.comp",
    "ssao_evaluate.comp",
    "ssao_evaluate_fp16.comp",
    "ssao_mip.comp",
    "ssao_mip_fp16.comp",
    "ssao_mip_msaa.comp",
    "ssao_mip_msaa_fp16.comp",
    "ssao_filter.comp",
    "ssao_filter_fp16.comp",
    "ssao_composite_msaa.frag",
    "postprocess.vert",
    "showtris.frag",
    "showtris.vert",
    "md5_debug.vert",
    "sky_box.frag",
    "sky_cube.frag",
    "sky_cube.vert",
    "sky_layer.frag",
    "sky_layer.vert",
    "world.vert",
    "ray_debug.comp",
    "mesh_interpolate.comp",
    "skinning.comp",
];
/// As `meson.build`'s `shader_variants`: source, output, defines.
const VARIANTS: &[(&str, &str, &[&str])] = &[
    ("basic.frag", "basic.frag", &[]),
    ("basic.frag", "basic_oit.frag", &["WBOIT=1"]),
    ("basic.frag", "basic_mboit_moment.frag", &["MBOIT=1"]),
    ("basic.frag", "basic_mboit_composite.frag", &["MBOIT=1", "MBOIT_COMPOSITE=1"]),
    ("basic.frag", "basic_mboit_composite_msaa.frag", &["MBOIT=1", "MBOIT_COMPOSITE=1", "MSAA=1"]),
    ("world.frag", "world.frag", &[]),
    ("world.frag", "world_oit.frag", &["WBOIT=1"]),
    ("world.frag", "world_mboit_moment.frag", &["MBOIT=1"]),
    ("world.frag", "world_mboit_composite.frag", &["MBOIT=1", "MBOIT_COMPOSITE=1"]),
    ("world.frag", "world_mboit_composite_msaa.frag", &["MBOIT=1", "MBOIT_COMPOSITE=1", "MSAA=1"]),
    ("alias.frag", "alias.frag", &[]),
    ("alias.frag", "alias_alphatest.frag", &["ALIAS_ALPHA_TEST=1"]),
    ("alias.frag", "alias_oit.frag", &["WBOIT=1"]),
    ("alias.frag", "alias_alphatest_oit.frag", &["ALIAS_ALPHA_TEST=1", "WBOIT=1"]),
    ("alias.frag", "alias_mboit_moment.frag", &["MBOIT=1"]),
    ("alias.frag", "alias_alphatest_mboit_moment.frag", &["ALIAS_ALPHA_TEST=1", "MBOIT=1"]),
    ("alias.frag", "alias_mboit_composite.frag", &["MBOIT=1", "MBOIT_COMPOSITE=1"]),
    ("alias.frag", "alias_alphatest_mboit_composite.frag", &["ALIAS_ALPHA_TEST=1", "MBOIT=1", "MBOIT_COMPOSITE=1"]),
    ("alias.frag", "alias_mboit_composite_msaa.frag", &["MBOIT=1", "MBOIT_COMPOSITE=1", "MSAA=1"]),
    ("alias.frag", "alias_alphatest_mboit_composite_msaa.frag", &["ALIAS_ALPHA_TEST=1", "MBOIT=1", "MBOIT_COMPOSITE=1", "MSAA=1"]),
    ("alias.frag", "md5_mboit_composite.frag", &["MBOIT=1", "MBOIT_COMPOSITE=1", "MBOIT_INPUT_SET=4"]),
    ("alias.frag", "md5_alphatest_mboit_composite.frag", &["ALIAS_ALPHA_TEST=1", "MBOIT=1", "MBOIT_COMPOSITE=1", "MBOIT_INPUT_SET=4"]),
    ("alias.frag", "md5_mboit_composite_msaa.frag", &["MBOIT=1", "MBOIT_COMPOSITE=1", "MSAA=1", "MBOIT_INPUT_SET=4"]),
    ("alias.frag", "md5_alphatest_mboit_composite_msaa.frag", &["ALIAS_ALPHA_TEST=1", "MBOIT=1", "MBOIT_COMPOSITE=1", "MSAA=1", "MBOIT_INPUT_SET=4"]),
    ("md5.vert", "md5_8.vert", &["EIGHT_WEIGHT_SKINNING"]),
    ("wboit_resolve.frag", "wboit_resolve.frag", &[]),
    ("wboit_resolve.frag", "wboit_resolve_msaa.frag", &["MSAA=1"]),
    ("mboit_resolve.frag", "mboit_resolve.frag", &[]),
    ("mboit_resolve.frag", "mboit_resolve_msaa.frag", &["MSAA=1"]),
    ("screen_effects.comp", "screen_effects_8bit.comp", &[]),
    ("screen_effects.comp", "screen_effects_10bit.comp", &["USE_10BIT=1"]),
    ("update_lightmap.comp", "update_lightmap_8bit.comp", &[]),
    ("update_lightmap.comp", "update_lightmap_8bit_rt.comp", &["RAY_QUERIES=1"]),
    ("update_lightmap.comp", "update_lightmap_10bit.comp", &["USE_10BIT=1"]),
    ("update_lightmap.comp", "update_lightmap_10bit_rt.comp", &["USE_10BIT=1", "RAY_QUERIES=1"]),
    ("skinning.comp", "skinning_8.comp", &["EIGHT_WEIGHT_SKINNING"]),
];
/// As `meson.build`'s `srcs` for a non-Windows build without CD audio or codec libraries.
const SOURCES: &[&str] = &[
    "bgmusic", "cd_null", "cfgfile", "chase", "cl_demo", "cl_input", "cl_main", "cl_parse", "cl_tent", "cmd", "common",
    "console", "crc", "cvar", "gl_draw", "gl_fog", "gl_heap", "gl_mesh", "gl_model", "gl_refrag", "gl_rlight", "gl_rmain",
    "gl_rmisc", "r_passes", "r_ssao", "gl_screen", "gl_sky", "gl_texmgr", "gl_vidsdl", "gl_warp", "host", "host_cmd",
    "image", "json", "in_sdl", "in_sdl2", "keys", "main_sdl", "mathlib", "mdfour", "mem", "menu", "net_dgrm", "net_loop",
    "net_main", "palette", "pr_cmds", "pr_edict", "pr_exec", "pr_ext", "r_alias", "r_brush", "r_part", "r_part_fte",
    "r_sprite", "r_world", "sbar", "snd_codec", "snd_dma", "snd_mem", "snd_mix", "snd_sdl", "snd_umx", "snd_wave", "steam",
    "strlcat", "strlcpy", "sv_main", "sv_move", "sv_phys", "sv_user", "sys_sdl", "tasks", "view", "wad", "world", "hash_map",
    "net_bsd", "net_udp", "pl_linux", "sys_sdl_unix",
];

fn run(command: &mut Command) {
    let status = command.status().unwrap_or_else(|e| panic!("{command:?}: {e}"));
    assert!(status.success(), "{command:?} failed");
}

/// What vkQuake's `bintoc` writes: `NAME` and `NAME_size`, and with an original size, `NAME_decompressed_size`.
fn c_array(name: &str, bytes: &[u8], decompressed: Option<usize>) -> String {
    let mut text = format!("const unsigned char {name}[] = {{\n");
    for line in bytes.chunks(32) {
        for byte in line {
            write!(text, "{byte},").unwrap();
        }
        text.push('\n');
    }
    writeln!(text, "}};\nconst int {name}_size = {};", bytes.len()).unwrap();
    if let Some(size) = decompressed {
        writeln!(text, "const int {name}_decompressed_size = {size};").unwrap();
    }
    text
}

fn shader(source: &str, name: &str, defines: &[&str], out: &Path) -> PathBuf {
    let spv = out.join(format!("{name}.spv"));
    let mut command = Command::new("glslc");
    // meson.build's choice of environment, and what ray queries need of SPIR-V.
    if name.contains("sops") || name.contains("ssao_mip") || name.contains("_fp16") {
        command.arg("--target-env=vulkan1.1");
    }
    if name.contains("_rt") {
        command.arg("--target-env=vulkan1.2");
    }
    run(command.args(defines.iter().map(|d| format!("-D{d}"))).arg("-Os").arg(format!("{ROOT}/Shaders/{source}")).arg("-o").arg(&spv));
    let code = out.join(format!("{name}.c"));
    let symbol = format!("{name}_spv").replace('.', "_");
    fs::write(&code, c_array(&symbol, &fs::read(&spv).unwrap(), None)).unwrap();
    code
}

/// The engine's own small pak, as `Misc/vq_pak/mkpak.c` packs it. It's no game data: a console background, menu art,
/// and fixes to the entities of some maps.
fn engine_pak() -> Vec<u8> {
    let root = Path::new(ROOT).join("Misc/vq_pak");
    let list = fs::read_to_string(root.join("vq_pak_contents.txt")).unwrap();
    let names: Vec<&str> = list.lines().map(str::trim).filter(|name| !name.is_empty()).collect();
    const ENTRY: usize = 64;
    let directory = names.len() * ENTRY;
    let mut pak = Vec::new();
    pak.extend_from_slice(b"PACK");
    pak.extend_from_slice(&12u32.to_le_bytes());
    pak.extend_from_slice(&(directory as u32).to_le_bytes());
    pak.resize(12 + directory, 0);
    for (index, name) in names.iter().enumerate() {
        let contents = fs::read(root.join(name)).unwrap();
        assert!(name.len() < 56, "{name} doesn't fit in a pak");
        let at = pak.len() as u32;
        let entry = 12 + index * ENTRY;
        pak[entry..entry + name.len()].copy_from_slice(name.as_bytes());
        pak[entry + 56..entry + 60].copy_from_slice(&at.to_le_bytes());
        pak[entry + 60..entry + 64].copy_from_slice(&(contents.len() as u32).to_le_bytes());
        pak.extend_from_slice(&contents);
    }
    pak
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=platform");
    println!("cargo:rerun-if-changed={ROOT}");
    println!("cargo:rerun-if-env-changed=OSCAR_VULKAN_HEADERS");
    println!("cargo:rerun-if-env-changed=OSCAR_VULKAN_LIBRARY");
    if env::var_os("CARGO_FEATURE_ENGINE").is_none() {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    // Native: the native C runtime, and the Vulkan driver module the platform grants (dross-native-vulkan), no loader.
    let native = env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("dross");
    let headers = env::var("OSCAR_VULKAN_HEADERS").expect("Build this with build-musl.sh or desktop/gpu/build-m2.py --quake");
    let vulkan = (!native).then(|| env::var("OSCAR_VULKAN_LIBRARY").expect("Build this with build-musl.sh"));

    let shaders_out = out.join("shaders");
    fs::create_dir_all(&shaders_out).unwrap();
    let mut generated = Vec::new();
    for name in SHADERS {
        generated.push(shader(name, name, &[], &shaders_out));
    }
    for (source, name, defines) in VARIANTS {
        generated.push(shader(source, name, defines, &shaders_out));
    }
    let pak = engine_pak();
    let compressed = miniz_oxide::deflate::compress_to_vec(&pak, 10);
    let embedded = out.join("embedded_pak.c");
    fs::write(&embedded, c_array("vkquake_pak", &compressed, Some(pak.len()))).unwrap();

    let mut build = cc::Build::new();
    let quake = format!("{ROOT}/Quake");
    build
        .include("platform/include")
        .include(&quake)
        .include(&headers)
        .define("_FILE_OFFSET_BITS", "64")
        .define("_GNU_SOURCE", None)
        .define("TASK_AFFINITY_NOT_AVAILABLE", None)
        .define("USE_CRT_MALLOC", None)
        .define("USE_CODEC_WAVE", None)
        .define("NDEBUG", None)
        // The engine's main is called from the Rust main, which opens the window first.
        .define("main", "quake_main")
        .define("vkCreateDevice", "oscar_quake_create_device")
        .std("gnu11")
        .warnings(false)
        .flag("-fno-common")
        .flag("-fno-omit-frame-pointer")
        .flag("-fno-sanitize=undefined");
    if native {
        native_compiler(&mut build, &out);
        build.flag("-include").flag("platform/native.h").file("platform/native.c");
    }
    for source in SOURCES {
        build.file(format!("{quake}/{source}.c"));
    }
    build.file("platform/sdl.c").file("platform/quake.c").file(&embedded);
    for code in generated {
        build.file(code);
    }
    build.compile("vkquake");
    if let Some(vulkan) = vulkan {
        println!("cargo:rustc-link-arg-bins={vulkan}");
    }
}

/// C for the native target goes through the SDK's compiler (toolchain/mesa/compiler.py): musl's headers for types,
/// the native runtime's pthread layout, and no Linux runtime. cc is told the musl triple only to pick its flags.
fn native_compiler(build: &mut cc::Build, out: &Path) {
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    assert!(arch == "aarch64" || arch == "x86_64", "the native Quake is for AArch64 and x86_64");
    let compiler = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../toolchain/mesa/compiler.py").canonicalize().unwrap();
    println!("cargo:rerun-if-changed={}", compiler.display());
    let wrapper = out.join("native-cc");
    let archiver = out.join("native-ar");
    fs::write(&wrapper, format!("#!/bin/sh\nexec python3 {} --dross-arch={arch} \"$@\"\n", compiler.display())).unwrap();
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
        .define("OSCAR_NATIVE", None);
    if arch == "aarch64" {
        build.flag("-mno-outline-atomics");
    }
}
