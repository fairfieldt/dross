use std::{env, path::PathBuf, process::Command};
fn main() {
    let here = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let repo = here.join("../../..");
    let compiler = here.join("../mesa/compiler.py");
    for (name, source) in [
        ("channel", repo.join("driver/client/test_channel.c")),
        ("compat", here.join("../mesa-frame/compat.c")),
    ] {
        let object = out.join(format!("{name}.o"));
        assert!(
            Command::new(&compiler)
                .args([
                    "-O2",
                    "-D_GNU_SOURCE",
                    "-DDROSS_NATIVE_CLIENT",
                    "-D__linux__=1",
                    "-Dmain=dross_native_channel_test",
                    "-I"
                ])
                .arg(repo.join("driver/shim/include"))
                .arg("-I")
                .arg(repo.join("driver/linux/include/uapi"))
                .arg("-c")
                .arg(&source)
                .arg("-o")
                .arg(&object)
                .status()
                .unwrap()
                .success()
        );
        println!("cargo:rustc-link-arg={}", object.display());
        println!("cargo:rerun-if-changed={}", source.display());
    }
    println!(
        "cargo:rerun-if-changed={}",
        repo.join("driver/client/gpud_drm.c").display()
    );
    println!("cargo:rustc-link-arg=--start-group");
    println!(
        "cargo:rustc-link-arg={}",
        here.join("../target/build/x86_64-unknown-dross/release/libdross_c_runtime.a")
            .display()
    );
    println!("cargo:rustc-link-arg=--end-group");
}
