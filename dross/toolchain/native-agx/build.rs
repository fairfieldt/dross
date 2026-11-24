use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rustc-check-cfg=cfg(target_os, values(\"dross\"))");
    if env::var("CARGO_CFG_TARGET_OS").unwrap() != "dross" {
        return;
    }
    assert_eq!(env::var("CARGO_CFG_TARGET_ARCH").unwrap(), "aarch64");
    assert_eq!(env::var("CARGO_CFG_TARGET_ENDIAN").unwrap(), "little");
    let here = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    println!("cargo:rerun-if-env-changed=DROSS_AGX_MESA_ROOT");
    let mesa = PathBuf::from(
        env::var_os("DROSS_AGX_MESA_ROOT")
            .expect("set DROSS_AGX_MESA_ROOT to the qualified native Mesa build root"),
    );
    assert!(mesa.is_absolute(), "Mesa input root must be absolute");
    let header = mesa.join("source/mesa-26.1.6/include/drm-uapi/asahi_drm.h");
    let verified = Command::new("python3").args(["-c",
        "import hashlib,sys;assert hashlib.sha256(open(sys.argv[1],'rb').read()).hexdigest()=='69fe416b7294dfec4794217bd11379effd53caff4e86010bb803f1b34bdf5e89'"])
        .arg(&header).status().unwrap();
    assert!(
        verified.success(),
        "native adapter requires the pinned Mesa26 UAPI"
    );
    let compiler = here.join("../mesa/compiler.py");
    let mapping = here.join("../native-gpu/symbols.map");
    let objcopy = build_objcopy(&here);
    let mut objects = Vec::new();
    for source in [here.join("compat.c"), here.join("uapi.c"), here.join("../native-gpu/files.c")] {
        let name = source.file_name().unwrap().to_str().unwrap().to_owned();
        let object = out.join(&name).with_extension("o");
        let status = Command::new(&compiler)
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .args([
                "--dross-arch=aarch64",
                "-O2",
                "-fno-lto",
                // Also linked into the Honeykrisp driver module.
                "-fPIC",
                "-D_GNU_SOURCE",
                "-Wall",
                "-Wextra",
                "-Werror",
            ])
            .arg(format!("--dross-gpu-namespace={}", mapping.display()))
            .arg(format!("--dross-gpu-objcopy={objcopy}"))
            .arg("-I")
            .arg(here.join("include"))
            .arg("-I")
            .arg(mesa.join("source/mesa-26.1.6/include/drm-uapi"))
            .arg("-I")
            .arg(mesa.join("stage/usr/include/libdrm"))
            .arg("-I")
            .arg(mesa.join("stage/usr/include"))
            .arg("-c")
            .arg(&source)
            .arg("-o")
            .arg(&object)
            .status()
            .unwrap();
        assert!(status.success(), "native AGX C bridge: {name}");
        println!("cargo:rerun-if-changed={}", source.display());
        objects.push(object);
    }
    assert!(
        Command::new("zig")
            .args(["ar", "crs"])
            .arg(out.join("libdross_native_agx_bridge.a"))
            .args(objects)
            .status()
            .unwrap()
            .success()
    );
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static:+whole-archive=dross_native_agx_bridge");
    for path in [compiler, mapping, header, here.join("include/native_agx.h")] {
        println!("cargo:rerun-if-changed={}", path.display());
    }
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
