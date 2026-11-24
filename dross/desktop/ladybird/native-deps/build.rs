use std::{env, path::PathBuf, process::Command};
fn main() {
    let here = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let sdk = here.join("../../../toolchain");
    let libraries = here.join(format!("../target/native-deps/{arch}/install"));
    let unicode = here.join(format!("../target/unicode/{arch}"));
    let skia = here.join(format!("../target/skia/build-{arch}"));
    for source in ["probe", "codecs"] {
    assert!(Command::new(sdk.join("mesa/compiler.py")).arg("--cxx").arg(format!("--dross-arch={arch}"))
        .args(["-std=c++23", "-O2", "-fno-exceptions", "-frtti", "-fno-pic"])
        .arg(format!("-I{}",libraries.join("include").display())).args(["-c", &format!("{source}.cpp"), "-o"]).arg(out.join(format!("{source}.o")))
        .status().unwrap().success());
    }
    assert!(Command::new("zig").args(["ar", "crs"]).arg(out.join("libprobe.a")).arg(out.join("probe.o")).arg(out.join("codecs.o")).status().unwrap().success());
    let fixture = libraries.parent().unwrap().join("source/avif/tests/data/white_1x1.avif");
    std::fs::copy(&fixture, out.join("white.avif")).unwrap();
    println!("cargo:rerun-if-changed={}", fixture.display());
    assert!(Command::new("python3").arg(sdk.join("mesa/build-cxx.py")).arg("--arch").arg(arch)
        .arg("--out-dir").arg(out.join("cxx")).status().unwrap().success());
    for dir in [out.clone(),out.join("cxx"),libraries.join("lib"),unicode,skia] {
        println!("cargo:rustc-link-search=native={}",dir.display());
    }
    for name in ["probe", "avif", "dav1d", "webp", "sharpyuv", "opus", "avcodec", "avutil", "swresample", "ssl", "crypto", "harfbuzz", "png", "z", "zstd", "brotlienc", "brotlidec", "brotlicommon",
                 "freetype2", "psl", "icui18n", "icuuc", "icudata", "nativecxx"] {
        println!("cargo:rustc-link-lib=static={name}");
    }
    println!("cargo:rerun-if-changed=probe.cpp");
    println!("cargo:rerun-if-changed=codecs.cpp");
    println!("cargo:rerun-if-changed={}", libraries.parent().unwrap().join("build.json").display());
}
