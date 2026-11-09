use std::{env, path::PathBuf, process::Command};
fn main() {
    let here = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    assert!(Command::new(here.join("../mesa/compiler.py"))
        .args(["--cxx", "-O2", "-c"]).arg(here.join("witness.cpp"))
        .arg("-o").arg(out.join("witness.o")).status().unwrap().success());
    assert!(Command::new("zig").args(["ar", "rcs"]).arg(out.join("libmesa_init_witness.a"))
        .arg(out.join("witness.o")).status().unwrap().success());
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=mesa_init_witness");
    println!("cargo:rerun-if-changed=witness.cpp");
}
