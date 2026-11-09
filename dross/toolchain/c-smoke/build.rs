use std::{env, path::PathBuf, process::Command};
fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let mut cc = Command::new("zig");
    cc.args([
        "cc",
        "-target",
        &format!("{arch}-linux-musl"),
        "-O2",
        "-ffreestanding",
        "-fno-stack-protector",
        "-fno-pic",
        "-femulated-tls",
        "-I../c-runtime/include",
        "-c",
        "check.c",
        "-o",
    ])
    .arg(out.join("check.o"));
    if arch == "x86_64" {
        cc.arg("-mno-red-zone");
    }
    assert!(cc.status().unwrap().success());
    assert!(
        Command::new("zig")
            .args(["ar", "crs"])
            .arg(out.join("libc_check.a"))
            .arg(out.join("check.o"))
            .status()
            .unwrap()
            .success()
    );
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=c_check");
    println!("cargo:rerun-if-changed=check.c");
}
