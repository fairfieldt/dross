use std::{env, fs, path::PathBuf, process::Command};
fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("engine");
    assert!(
        Command::new("python3")
            .arg(root.join("prepare.py"))
            .arg(&out)
            .status()
            .unwrap()
            .success()
    );
    let mut build = cc::Build::new();
    build
        .include(&out)
        .std("gnu11")
        .flag("-fcommon")
        .flag("-fno-strict-aliasing")
        .flag("-Wno-unused-parameter")
        .flag("-Wno-implicit-function-declaration")
        .flag("-Wno-int-conversion")
        .flag("-Wno-incompatible-pointer-types")
        .flag("-Wno-format-security")
        .flag("-Wno-pointer-to-int-cast")
        .flag("-Wno-incompatible-function-pointer-types")
        .define("stricmp", "strcasecmp")
        .define("NO_X86_ASM", "1");
    for file in fs::read_to_string(root.join("sources.txt"))
        .unwrap()
        .lines()
    {
        build.file(out.join(file));
    }
    build
        .file(root.join("platform/lifecycle.c"))
        .compile("quake_dedicated");
    println!("cargo:rustc-link-lib=m");
    for path in ["vendor", "patches", "sources.txt", "prepare.py", "platform"] {
        println!("cargo:rerun-if-changed={path}");
    }
}
