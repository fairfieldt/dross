use std::{env, path::PathBuf, process::Command};
fn main() {
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../../..");
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let gc = env::var_os("LADYBIRD_GC_BUILD")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            root.join("target").join(match arch.as_str() {
                "x86_64" => "gc",
                "aarch64" => "gc-arm",
                "riscv64" => "gc-rv",
                _ => panic!("architecture"),
            })
        });
    println!("cargo:rerun-if-env-changed=LADYBIRD_GC_BUILD");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    assert!(
        Command::new("python3")
            .arg(root.join("../../toolchain/mesa/build-cxx.py"))
            .arg("--arch")
            .arg(&arch)
            .arg("--out-dir")
            .arg(out.join("cxx"))
            .status()
            .unwrap()
            .success()
    );
    for path in [
        gc.join("ak/libladybird_ak_core.a"),
        out.join("cxx/libnativecxx.a"),
    ] {
        assert!(path.is_file());
        println!("cargo:rustc-link-arg={}", path.display());
        println!("cargo:rerun-if-changed={}", path.display());
    }
}
