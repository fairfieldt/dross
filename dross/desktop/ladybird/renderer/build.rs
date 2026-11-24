use std::{env, path::PathBuf, process::Command};
fn main() {
    let here = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let sdk = here.join("../../../toolchain");
    let skia = here.join("../target/skia/skia-e7c90ecca9444fe09598f1630ab7cee2c0ee027a");
    let archive = PathBuf::from(env::var_os("LADYBIRD_SKIA_ARCHIVES").expect("native Skia archives"));
    assert!(Command::new(sdk.join("mesa/compiler.py")).arg("--cxx").arg(format!("--dross-arch={arch}"))
        .args(["-std=c++20", "-O2", "-fno-exceptions", "-fno-rtti", "-fno-pic", "-DSK_GANESH", "-DSK_GL"])
        .arg(format!("-I{}",here.join("../graphics/include").display()))
        .arg(format!("-I{}",skia.display())).args(["-c", "probe.cpp", "-o"]).arg(out.join("probe.o"))
        .status().unwrap().success());
    assert!(Command::new("zig").args(["ar", "crs"]).arg(out.join("libprobe.a")).arg(out.join("probe.o")).status().unwrap().success());
    assert!(Command::new("python3").arg(sdk.join("mesa/build-cxx.py")).arg("--arch").arg(arch)
        .arg("--out-dir").arg(out.join("cxx")).status().unwrap().success());
    for dir in [out.clone(),out.join("cxx"),archive] { println!("cargo:rustc-link-search=native={}",dir.display()); }
    for name in ["probe", "skia", "freetype2", "png", "zlib", "skcms", "nativecxx"] { println!("cargo:rustc-link-lib=static={name}"); }
    println!("cargo:rerun-if-changed=probe.cpp");
    println!("cargo:rerun-if-changed={}",here.join("../graphics/include/native_gl.h").display());
    for name in ["skia", "freetype2", "png", "zlib", "skcms"] {
        println!("cargo:rerun-if-changed={}",PathBuf::from(env::var_os("LADYBIRD_SKIA_ARCHIVES").unwrap()).join(format!("lib{name}.a")).display());
    }
    println!("cargo:rerun-if-env-changed=LADYBIRD_SKIA_ARCHIVES");
}
