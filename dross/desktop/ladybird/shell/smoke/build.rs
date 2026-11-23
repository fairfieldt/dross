use std::{env, path::PathBuf, process::Command};
fn main() {
    for name in ["OSCAR_LADYBIRD_SESSION", "OSCAR_LADYBIRD_WINDOWD"] {
        println!("cargo:rerun-if-env-changed={name}");
        let path = env::var(name).expect("build the native session/windowd and set its image path");
        println!("cargo:rerun-if-changed={path}");
    }
    println!("cargo:rerun-if-changed=abi.c");
    println!("cargo:rerun-if-changed=../include/oscar_ladybird.h");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let object = out.join("abi.o");
    assert!(
        Command::new("zig")
            .args([
                "cc",
                "-target",
                &format!("{arch}-freestanding"),
                "-ffreestanding",
                "-nostdlib",
                "-c",
                "abi.c",
                "-o"
            ])
            .arg(&object)
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new("zig")
            .args(["ar", "rcs"])
            .arg(out.join("libladybirdabi.a"))
            .arg(object)
            .status()
            .unwrap()
            .success()
    );
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=ladybirdabi");
}
