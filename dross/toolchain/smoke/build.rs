use std::{env, path::PathBuf, process::Command};
fn main() {
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let target = match arch.as_str() {
        "x86_64" => "x86_64-freestanding-none",
        "aarch64" => "aarch64-freestanding-none",
        "riscv64" => "riscv64-freestanding-none",
        _ => panic!("unsupported native SDK architecture"),
    };
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let mut cc = Command::new("zig");
    cc.args([
        "cc",
        "-target",
        target,
        "-ffreestanding",
        "-fno-stack-protector",
        "-O2",
        "-c",
        "float.c",
        "-o",
    ]);
    cc.arg(out.join("float.o"));
    if arch == "x86_64" {
        cc.arg("-mno-red-zone");
    }
    if arch == "riscv64" {
        cc.arg("-mcpu=generic_rv64+d+f");
    }
    assert!(cc.status().expect("Zig C compiler").success());
    assert!(
        Command::new("zig")
            .arg("ar")
            .arg("crs")
            .arg(out.join("libfloat.a"))
            .arg(out.join("float.o"))
            .status()
            .expect("Zig archiver")
            .success()
    );
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=float");
    println!("cargo:rerun-if-changed=float.c");
}
