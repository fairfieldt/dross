use std::{env, path::PathBuf, process::Command};
fn main() {
    let here = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let source = PathBuf::from(env::var_os("LADYBIRD_SOURCE").expect("Set LADYBIRD_SOURCE to the pinned prepared source"));
    let ak = out.join("ak");
    let cxx = out.join("cxx");
    assert!(Command::new("python3").arg(here.join("build.py"))
        .arg("--source").arg(&source).arg("--out").arg(&ak).arg("--arch").arg(&arch)
        .status().unwrap().success());
    assert!(Command::new("python3").arg(here.join("../../../toolchain/mesa/build-cxx.py"))
        .arg("--out-dir").arg(&cxx).arg("--arch").arg(&arch)
        .status().unwrap().success());
    println!("cargo:rustc-link-search=native={}", ak.display());
    println!("cargo:rustc-link-search=native={}", cxx.display());
    println!("cargo:rustc-link-lib=static=ladybird_ak_core");
    println!("cargo:rustc-link-lib=static=nativecxx");
    println!("cargo:rerun-if-changed={}", source.join("AK").display());
    for name in ["build.py", "native.patch", "probe.cpp", "../prepare.py", "../upstream.json",
        "../../../toolchain/mesa/compiler.py", "../../../toolchain/mesa/build-cxx.py",
        "../../../toolchain/c-runtime/include"] { println!("cargo:rerun-if-changed={name}"); }
    println!("cargo:rerun-if-env-changed=LADYBIRD_SOURCE");
}
