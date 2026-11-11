use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rustc-check-cfg=cfg(target_os, values(\"dross\"))");
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let source = PathBuf::from(
        env::var_os("DROSS_SPEAKERSAFETYD_SOURCE")
            .expect("set DROSS_SPEAKERSAFETYD_SOURCE to the pinned source checkout"),
    );
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    assert!(
        Command::new("python3")
            .arg(root.join("prepare.py"))
            .arg("--source")
            .arg(&source)
            .arg("--out")
            .arg(&output)
            .status()
            .expect("run speaker source qualification")
            .success(),
        "speaker source qualification failed"
    );
    println!("cargo:rerun-if-env-changed=DROSS_SPEAKERSAFETYD_SOURCE");
    for path in ["upstream.json", "prepare.py"] {
        println!("cargo:rerun-if-changed={}", root.join(path).display());
    }
    for path in [
        "src/types.rs",
        "src/helpers.rs",
        "conf/apple/j413.conf",
        "LICENSE",
    ] {
        println!("cargo:rerun-if-changed={}", source.join(path).display());
    }
}
