use std::{env, fs, path::PathBuf, process::Command};
fn main() {
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../..");
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let suffix = if arch == "x86_64" { "x86" } else { &arch };
    let gc = env::var_os("LADYBIRD_GC_BUILD").map(PathBuf::from).unwrap_or_else(|| root.join(format!("target/gc-network-listen-{suffix}")));
    fs::create_dir_all(out.join("include/LibWebView")).unwrap();
    fs::copy(root.join("downloads/NativeDownload.h"), out.join("include/LibWebView/NativeDownload.h")).unwrap();
    for source in ["NativeDownload.cpp", "probe.cpp"] {
        let source = root.join("downloads").join(source);
        let object = out.join(source.file_name().unwrap()).with_extension("o");
        let mut command = Command::new(root.join("../../toolchain/mesa/compiler.py"));
        command.args(["--cxx", &format!("--dross-arch={arch}"), "-std=c++23", "-O2", "-fno-exceptions", "-frtti", "-D_GNU_SOURCE", "-DNDEBUG"]);
        if arch == "x86_64" { command.arg("-mno-red-zone"); }
        for include in [out.join("include"), gc.join("source"), gc.join("ak/source"), root.join("target/upstream/Libraries")] { command.arg(format!("-I{}", include.display())); }
        assert!(command.arg("-c").arg(&source).arg("-o").arg(&object).status().unwrap().success());
        println!("cargo:rustc-link-arg={}", object.display());
        println!("cargo:rerun-if-changed={}", source.display());
    }
    assert!(Command::new("python3").arg(root.join("../../toolchain/mesa/build-cxx.py")).arg("--arch").arg(&arch).arg("--out-dir").arg(out.join("cxx")).status().unwrap().success());
    for archive in [gc.join("libladybird_gc_native.a"), gc.join("ak/libladybird_ak_core.a"), out.join("cxx/libnativecxx.a")] {
        println!("cargo:rustc-link-arg={}", archive.display());
        println!("cargo:rerun-if-changed={}", archive.display());
    }
    println!("cargo:rerun-if-env-changed=LADYBIRD_GC_BUILD");
    println!("cargo:rerun-if-changed={}", root.join("downloads/NativeDownload.h").display());
}
