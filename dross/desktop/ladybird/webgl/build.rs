use std::{env, path::PathBuf, process::Command};
fn main() {
    let here = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let sdk = here.join("../../../toolchain");
    let angle = here.join(format!("../target/webgl/{arch}"));
    let skia = here.join(format!("../target/skia/build-{arch}"));
    let archive = angle.join("libANGLE_dross.a");
    assert!(archive.is_file(), "build webgl/build.py for {arch} first");
    assert!(Command::new(sdk.join("mesa/compiler.py")).arg("--cxx")
        .arg(format!("--dross-arch={arch}"))
        .args(["-std=c++20", "-O2", "-fno-exceptions", "-frtti", "-fno-pic"])
        .arg(format!("-I{}", angle.join("source/angle/include").display()))
        .arg(format!("-I{}", here.join("../graphics/include").display()))
        .arg("-c").arg(here.join("probe.cpp")).arg("-o").arg(out.join("probe.o"))
        .status().unwrap().success());
    assert!(Command::new("python3").arg(sdk.join("mesa/build-cxx.py")).arg("--arch").arg(arch)
        .arg("--out-dir").arg(out.join("cxx")).status().unwrap().success());
    for path in [out.join("probe.o"), archive, skia.join("libzlib.a"), out.join("cxx/libnativecxx.a")] {
        assert!(path.is_file(), "missing {}", path.display());
        println!("cargo:rustc-link-arg={}", path.display());
        println!("cargo:rerun-if-changed={}", path.display());
    }
    println!("cargo:rustc-link-arg=--error-limit=0");
    println!("cargo:rerun-if-changed=probe.cpp");
    println!("cargo:rerun-if-changed=native/DisplayLease.h");
    println!("cargo:rerun-if-changed={}", here.join("../graphics/include/native_gl.h").display());
}
