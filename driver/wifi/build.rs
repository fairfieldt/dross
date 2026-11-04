use std::{
    env,
    path::{Path, PathBuf},
    process::Command,
};
fn run(command: &mut Command) {
    let status = command.status().expect("run Wi-Fi C compiler/generator");
    assert!(status.success(), "Wi-Fi command failed: {command:?}");
}
fn main() {
    println!("cargo:rerun-if-changed=linux");
    println!("cargo:rerun-if-changed=shim");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let source = out.join("radio.c");
    let object = out.join("radio.o");
    run(Command::new("python3").args(["shim/generate.py"]).arg(&source));
    let target = env::var("TARGET").unwrap();
    let clang = env::var("CC").unwrap_or_else(|_| "clang".into());
    let mut command = Command::new(clang);
    command.args([
        "-c",
        "-O2",
        "-ffreestanding",
        "-fno-stack-protector",
        "-fno-strict-aliasing",
        "-fno-builtin",
        "-ftrivial-auto-var-init=zero",
        "-ffunction-sections",
        "-fdata-sections",
        "-Wno-unused-value",
        "-Wno-macro-redefined",
        "-Wno-shift-count-overflow",
        "-Ishim",
    ]);
    if target == "x86_64-unknown-none" {
        command.args(["--target=x86_64-unknown-none-elf", "-mno-red-zone", "-mno-sse", "-mno-sse2"]);
    }
    command.arg(&source).arg("-o").arg(&object);
    run(&mut command);
    let archive = out.join("libdeck_radio.a");
    let ar = env::var("AR").unwrap_or_else(|_| {
        if Path::new("/opt/homebrew/opt/llvm/bin/llvm-ar").exists() {
            "/opt/homebrew/opt/llvm/bin/llvm-ar".into()
        } else {
            "ar".into()
        }
    });
    run(Command::new(ar).arg("crs").arg(&archive).arg(&object));
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=deck_radio");
}
