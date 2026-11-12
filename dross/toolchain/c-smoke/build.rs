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
    let mut numbers = Command::new("zig");
    numbers
        .args([
            "cc",
            "-target",
            &format!("{arch}-linux-musl"),
            "-O2",
            "-fno-builtin",
            "-ffreestanding",
            "-fno-stack-protector",
            "-fno-pic",
            "-femulated-tls",
            "-frounding-math",
            "-ffp-contract=off",
            "-c",
            "../c-runtime/tests/numbers.c",
            "-o",
        ])
        .arg(out.join("numbers.o"));
    if arch == "x86_64" {
        numbers.arg("-mno-red-zone");
    }
    assert!(numbers.status().unwrap().success());
    let vm_object = out.join("native-vm.o");
    assert!(Command::new("../mesa/compiler.py")
        .arg(format!("--dross-arch={arch}"))
        .args(["-O2", "-c", "../c-runtime/tests/native_vm.c", "-o"])
        .arg(&vm_object).status().unwrap().success());
    assert!(
        Command::new("zig")
            .args(["ar", "crs"])
            .arg(out.join("libc_check.a"))
            .arg(out.join("check.o"))
            .arg(out.join("numbers.o"))
            .arg(vm_object)
            .status()
            .unwrap()
            .success()
    );
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=c_check");
    println!("cargo:rerun-if-changed=check.c");
    println!("cargo:rerun-if-changed=../c-runtime/tests/numbers.c");
    println!("cargo:rerun-if-changed=../c-runtime/tests/native_vm.c");
    println!("cargo:rerun-if-changed=../c-runtime/include/dross/native_vm.h");
}
