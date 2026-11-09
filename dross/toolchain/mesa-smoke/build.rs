use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};
fn main() {
    let here = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    assert!(
        Command::new("python3")
            .arg(here.join("../mesa/build-check.py"))
            .arg(&out)
            .status()
            .unwrap()
            .success()
    );
    println!("cargo:rustc-link-arg=--start-group");
    println!(
        "cargo:rustc-link-arg={}",
        out.join("libmesa_check.a").display()
    );
    fn archives(p: &Path, all: &mut Vec<PathBuf>) {
        for e in fs::read_dir(p).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                archives(&p, all);
            } else if p.extension().is_some_and(|s| s == "a") {
                all.push(p);
            }
        }
    }
    let root = here.join("../target/native-graphics");
    let mut libs = Vec::new();
    archives(&root.join("build-mesa/src"), &mut libs);
    libs.sort();
    libs.push(root.join("cxx/libnativecxx.a"));
    for p in libs {
        println!("cargo:rerun-if-changed={}", p.display());
        println!("cargo:rustc-link-arg={}", p.display());
    }
    println!(
        "cargo:rerun-if-changed=../target/build/x86_64-unknown-dross/release/libdross_c_runtime.a"
    );
    println!("cargo:rerun-if-changed=../target/native-graphics/build-mesa/compile_commands.json");
    println!("cargo:rerun-if-changed=../mesa/compiler.py");
    // Resolve the C API used by Mesa after Rust's own libraries.
    println!(
        "cargo:rustc-link-arg={}",
        here.join("../target/build/x86_64-unknown-dross/release/libdross_c_runtime.a")
            .display()
    );
    println!("cargo:rustc-link-arg=--end-group");
    println!("cargo:rerun-if-changed=check.cpp");
    println!("cargo:rerun-if-changed=../mesa/build-check.py");
}
