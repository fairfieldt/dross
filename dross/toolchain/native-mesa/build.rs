use std::{env, fs, path::{Path, PathBuf}, process::Command};
fn archives(path: &Path, all: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(path).expect("build native Mesa first") {
        let path = entry.unwrap().path();
        if path.is_dir() { archives(&path, all); }
        else if path.extension().is_some_and(|s| s == "a") { all.push(path); }
    }
}
fn main() {
    let here = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    assert_eq!(env::var("CARGO_CFG_TARGET_OS").unwrap(), "dross");
    assert_eq!(env::var("CARGO_CFG_TARGET_ARCH").unwrap(), "x86_64", "native Mesa wrapper currently supports x86_64");
    let repo = here.join("../../..");
    let mut objects = Vec::new();
    for source in [repo.join("driver/client/gpud_drm.c"), here.join("compat.c")] {
        let object = out.join(source.file_stem().unwrap()).with_extension("o");
        assert!(Command::new(here.join("../mesa/compiler.py"))
            .args(["-O2", "-D_GNU_SOURCE", "-DDROSS_NATIVE_CLIENT", "-D__linux__=1", "-I"])
            .arg(repo.join("driver/shim/include")).arg("-I").arg(repo.join("driver/linux/include/uapi"))
            .arg("-c").arg(&source).arg("-o").arg(&object).status().unwrap().success());
        println!("cargo:rerun-if-changed={}", source.display());
        objects.push(object);
    }
    assert!(Command::new("zig").arg("ar").arg("rcs").arg(out.join("libnative_mesa_adapter.a")).args(objects).status().unwrap().success());
    println!("cargo:rustc-link-search=native={}",out.display());
    println!("cargo:rustc-link-lib=static:+whole-archive=native_mesa_adapter");
    let root = here.join("../target/native-graphics");
    let mut libs = Vec::new();
    archives(&root.join("build-mesa/src"), &mut libs);
    libs.sort();
    libs.extend([root.join("cxx/libnativecxx.a"),root.join("stage/usr/lib/libdrm_amdgpu.a"),root.join("stage/usr/lib/libdrm.a")]);
    // Bundle the complete static dependency graph. Mesa dispatch tables refer
    // weakly to entrypoints, so ordinary archive extraction is insufficient.
    for path in libs {
        println!("cargo:rerun-if-changed={}",path.display());
        println!("cargo:rustc-link-search=native={}",path.parent().unwrap().display());
        let name=path.file_stem().unwrap().to_str().unwrap().strip_prefix("lib").unwrap();
        if name == "vulkan_radeon" {
            println!("cargo:rustc-link-lib=static:+whole-archive={name}");
        } else {
            println!("cargo:rustc-link-lib=static={name}");
        }
    }
}
