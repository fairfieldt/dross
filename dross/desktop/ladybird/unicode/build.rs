use std::{env, path::PathBuf, process::Command};
fn main() {
    let here = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let sdk = here.join("../../../toolchain");
    let libraries = here.join(format!("../target/unicode/{arch}"));
    assert!(libraries.join("build.json").exists(), "run unicode/build.py for {arch}");
    assert!(Command::new(sdk.join("mesa/compiler.py")).arg("--cxx").arg(format!("--dross-arch={arch}"))
        .args(["-std=c++23", "-O2", "-fno-exceptions", "-frtti", "-fno-pic", "-DU_STATIC_IMPLEMENTATION"])
        .arg(format!("-I{}",libraries.join("icu/source/common").display()))
        .arg(format!("-I{}",libraries.join("icu/source/i18n").display())).args(["-c", "probe.cpp", "-o"]).arg(out.join("probe.o"))
        .status().unwrap().success());
    assert!(Command::new("zig").args(["ar", "crs"]).arg(out.join("libprobe.a")).arg(out.join("probe.o")).status().unwrap().success());
    assert!(Command::new("python3").arg(sdk.join("mesa/build-cxx.py")).arg("--arch").arg(arch)
        .arg("--out-dir").arg(out.join("cxx")).status().unwrap().success());
    for dir in [out.clone(),out.join("cxx"),libraries.clone()] { println!("cargo:rustc-link-search=native={}",dir.display()); }
    for name in ["probe", "icui18n", "icuuc", "icudata", "ladybird_math", "nativecxx"] { println!("cargo:rustc-link-lib=static={name}"); }
    println!("cargo:rerun-if-changed=probe.cpp");
    println!("cargo:rerun-if-changed={}", libraries.join("build.json").display());
}
