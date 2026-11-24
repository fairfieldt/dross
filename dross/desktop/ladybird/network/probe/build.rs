use std::{env, path::PathBuf, process::Command};
fn main() {
    let here = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let root = here.join("../..");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let gc = PathBuf::from(env::var_os("LADYBIRD_GC_BUILD").unwrap());
    let tls = PathBuf::from(env::var_os("LADYBIRD_TLS_BUILD").unwrap());
    let deps = root.join(format!("target/native-deps/{arch}/install"));
    let sdk = root.join("../../toolchain");
    let status = Command::new(sdk.join("mesa/compiler.py"))
        .args([
            "--cxx",
            &format!("--dross-arch={arch}"),
            "-std=c++23",
            "-O2",
            "-fno-exceptions",
            "-fno-pic",
            "-D_GNU_SOURCE",
            "-DNDEBUG",
            "-Wno-user-defined-literals",
        ])
        .arg(format!("-I{}", gc.join("ak/source").display()))
        .arg(format!("-I{}", gc.join("source").display()))
        .arg(format!("-I{}", tls.join("source").display()))
        .arg(format!("-I{}", deps.join("include").display()))
        .arg(format!(
            "-I{}",
            root.join(format!("target/curl/{arch}/install/include"))
                .display()
        ))
        .arg("-c")
        .arg(here.join("../probe.cpp"))
        .arg("-o")
        .arg(out.join("probe.o"))
        .status()
        .unwrap();
    assert!(status.success());
    assert!(
        Command::new("zig")
            .args(["ar", "crs"])
            .arg(out.join("libprobe.a"))
            .arg(out.join("probe.o"))
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new("python3")
            .arg(sdk.join("mesa/build-cxx.py"))
            .arg("--arch")
            .arg(&arch)
            .arg("--out-dir")
            .arg(out.join("cxx"))
            .status()
            .unwrap()
            .success()
    );
    for p in [
        &out,
        &gc,
        &gc.join("ak"),
        &tls,
        &deps.join("lib"),
        &out.join("cxx"),
        &root.join(format!("target/curl/{arch}/install/lib")),
        &root.join(format!("target/protocols/{arch}/install/lib")),
        &root.join(format!("target/unicode/{arch}")),
    ] {
        println!("cargo:rustc-link-search=native={}", p.display());
    }
    for name in [
        "probe",
        "ladybird_tls_native",
        "ladybird_gc_native",
        "ladybird_ak_core",
        "curl",
        "nghttp2",
        "nghttp3",
        "ngtcp2_crypto_ossl",
        "ngtcp2",
        "ssl",
        "crypto",
        "brotlidec",
        "brotlicommon",
        "zstd",
        "z",
        "psl",
        "icuuc", "icui18n", "icudata", "ladybird_math",
        "nativecxx",
    ] {
        println!("cargo:rustc-link-lib=static={name}");
    }
    println!(
        "cargo:rerun-if-changed={}",
        here.join("../probe.cpp").display()
    );
    println!("cargo:rerun-if-env-changed=LADYBIRD_GC_BUILD");
    println!("cargo:rerun-if-env-changed=LADYBIRD_TLS_BUILD");
    for p in [
        gc.join("libladybird_gc_native.a"),
        tls.join("libladybird_tls_native.a"),
        root.join(format!("target/curl/{arch}/install/lib/libcurl.a")),
    ] {
        println!("cargo:rerun-if-changed={}", p.display());
    }
}
