// SPDX-License-Identifier: MIT
use std::{env, path::PathBuf, process::Command};
fn main() {
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let root = manifest.parent().unwrap().parent().unwrap();
    let compiler = root
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("toolchain/mesa/compiler.py");
    let test = manifest.parent().unwrap().join("test.c");
    let generated = PathBuf::from(
        env::var_os("LADYBIRD_PORTABLE_TEST_DIR")
            .expect("run rv64/test.py and set LADYBIRD_PORTABLE_TEST_DIR"),
    );
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    for path in [
        &test,
        &generated.join("interpreter.c"),
        &generated.join("expected.h"),
        &generated.join("unused-stubs.h"),
    ] {
        println!("cargo:rerun-if-changed={}", path.display());
    }
    println!("cargo:rerun-if-env-changed=LADYBIRD_PORTABLE_TEST_DIR");
    assert!(
        Command::new(compiler)
            .args([
                format!("--dross-arch={arch}"),
                "-std=c11".into(),
            "-D_GNU_SOURCE".into(),
                "-O2".into(),
                "-DPORTABLE_VM".into(),
                "-Dmain=portable_flap_smoke".into(),
                "-I".into()
            ])
            .arg(&generated)
            .arg("-c")
            .arg(test)
            .arg("-o")
            .arg(out.join("test.o"))
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new("zig")
            .args(["ar", "rcs"])
            .arg(out.join("libportableflaptest.a"))
            .arg(out.join("test.o"))
            .status()
            .unwrap()
            .success()
    );
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=portableflaptest");
}
