//! Embeds the programs this supervisor starts, and which check it runs.
use std::{env, fs, path::PathBuf};

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for name in ["DROSS_RV_NVMED", "DROSS_RV_NVME_CHECK", "DROSS_RV_FSD"] {
        println!("cargo:rerun-if-env-changed={name}");
        let path = PathBuf::from(env::var_os(name).unwrap_or_else(|| panic!("set {name} to the compact RV64 ELF")));
        println!("cargo:rerun-if-changed={}", path.display());
        fs::copy(path, out.join(name)).unwrap();
    }
    println!("cargo:rerun-if-env-changed=DROSS_RV_NVME_MODE");
    let mode = env::var("DROSS_RV_NVME_MODE").unwrap_or_else(|_| String::from("read-only"));
    assert!(["read-only", "files", "files-fail", "block", "hang"].contains(&mode.as_str()), "unknown mode {mode}");
    println!("cargo:rustc-env=DROSS_RV_NVME_MODE={mode}");
}
