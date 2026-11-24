use std::{env, path::PathBuf, process::Command};
fn main() {
    let here = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let sdk = here.join("../../../toolchain");
    let libraries = here.join(format!("../target/native-deps/{arch}/install"));
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    assert!(
        Command::new(sdk.join("mesa/compiler.py"))
            .arg(format!("--dross-arch={arch}"))
            .args(["-std=c11", "-D_GNU_SOURCE", "-O2", "-fno-pic"])
            .arg(format!("-I{}", libraries.join("include").display()))
            .arg("-c")
            .arg(here.join("tls.c"))
            .arg("-o")
            .arg(out.join("tls.o"))
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new("zig")
            .args(["ar", "crs"])
            .arg(out.join("libfixture_tls.a"))
            .arg(out.join("tls.o"))
            .status()
            .unwrap()
            .success()
    );
    for path in [&out, &libraries.join("lib")] {
        println!("cargo:rustc-link-search=native={}", path.display());
    }
    for name in ["fixture_tls", "ssl", "crypto"] {
        println!("cargo:rustc-link-lib=static={name}");
    }
    println!("cargo:rerun-if-changed={}", here.join("tls.c").display());
    println!(
        "cargo:rerun-if-changed={}",
        libraries.parent().unwrap().join("build.json").display()
    );
    for name in ["OSCAR_LADYBIRD_SESSION", "OSCAR_LADYBIRD_WINDOWD"] {
        println!("cargo:rerun-if-env-changed={name}");
        let path = std::env::var(name).expect("build the native desktop services first");
        println!("cargo:rerun-if-changed={path}");
    }
}
