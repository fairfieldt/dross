use std::{env, path::PathBuf, process::Command};

/// GL, Gallium and Zink from the coherent Mesa build, without its Honeykrisp: Zink reaches the GPU through the
/// program's Vulkan driver module (dross-native-vulkan). Its private file names get this crate's stubs.
fn main() {
    assert_eq!(env::var("CARGO_CFG_TARGET_OS").as_deref(), Ok("dross"), "this native GL carrier is for dross");
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    assert!(["aarch64", "x86_64", "riscv64"].contains(&arch.as_str()), "native GL: no Mesa build for {arch}");
    let here = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for name in ["DROSS_HONEYKRISP_ROOT", "DROSS_HONEYKRISP_RECORD"] {
        println!("cargo:rerun-if-env-changed={name}");
    }
    let root = env::var_os("DROSS_HONEYKRISP_ROOT").expect("set DROSS_HONEYKRISP_ROOT to the coherent native GL/Zink build");
    let record = env::var_os("DROSS_HONEYKRISP_RECORD").expect("set DROSS_HONEYKRISP_RECORD to its completed record");
    let plan = Command::new("python3")
        .arg(here.join("../native-honeykrisp/plan.py"))
        .arg("--gl-only")
        .arg("--root").arg(root)
        .arg("--record").arg(record)
        .arg("--out-dir").arg(&out)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .unwrap();
    assert!(plan.status.success(), "GL link plan failed: {}", String::from_utf8_lossy(&plan.stderr));
    print!("{}", String::from_utf8(plan.stdout).unwrap());
    println!("cargo:rerun-if-changed={}", here.join("../native-honeykrisp/plan.py").display());

    let compiler = here.join("../mesa/compiler.py");
    let mapping = here.join("../native-gpu/symbols.map");
    let objcopy = build_objcopy(&here);
    let mut objects = Vec::new();
    for source in [here.join("compat.c"), here.join("../native-gpu/files.c")] {
        let object = out.join(source.file_name().unwrap()).with_extension("o");
        let status = Command::new(&compiler)
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .arg(format!("--dross-arch={arch}"))
            .args(["-O2", "-fno-lto", "-D_GNU_SOURCE", "-Wall", "-Wextra", "-Werror"])
            .arg(format!("--dross-gpu-namespace={}", mapping.display()))
            .arg(format!("--dross-gpu-objcopy={objcopy}"))
            .arg("-c").arg(&source).arg("-o").arg(&object)
            .status()
            .unwrap();
        assert!(status.success(), "native GL C stubs: {}", source.display());
        println!("cargo:rerun-if-changed={}", source.display());
        objects.push(object);
    }
    println!("cargo:rerun-if-changed={}", mapping.display());
    assert!(Command::new("zig").args(["ar", "crs"]).arg(out.join("libdross_native_gl_files.a")).args(objects)
        .status().unwrap().success());
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static:+whole-archive=dross_native_gl_files");
}

/// The objcopy the Mesa builds use (toolchain/mesa/gpu_namespace.py, build_objcopy): Homebrew's LLVM 20 on the Mac,
/// else the pinned Rust llvm-tools or the host's llvm-objcopy.
fn build_objcopy(here: &std::path::Path) -> String {
    let found = Command::new("python3")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .arg("-c")
        .arg("import sys; sys.path.insert(0, sys.argv[1]); import gpu_namespace; print(gpu_namespace.build_objcopy())")
        .arg(here.join("../mesa"))
        .output()
        .unwrap();
    assert!(found.status.success(), "llvm-objcopy: {}", String::from_utf8_lossy(&found.stderr));
    String::from_utf8(found.stdout).unwrap().trim().to_owned()
}
