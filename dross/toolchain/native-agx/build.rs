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
    let objcopy = "/opt/homebrew/opt/llvm@20/bin/llvm-objcopy";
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
