//! Copies m1n1's patched chainload, GPT and NVMe storage sources from the host-setup source cache
//! (M1N1_SOURCE) into OUT_DIR, dropping their crate-level attributes so they can be included as modules.
use std::{env, fs, path::PathBuf};

fn main() {
    let source = PathBuf::from(env::var("M1N1_SOURCE").expect("M1N1_SOURCE: host-setup.py's m1n1 source cache"));
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    for name in ["chainload.rs", "gpt.rs", "nvme.rs"] {
        let path = source.join("rust/src").join(name);
        println!("cargo:rerun-if-changed={}", path.display());
        let text = fs::read_to_string(&path).unwrap();
        let kept: Vec<&str> = text.lines().filter(|line| !line.starts_with("#![")).collect();
        fs::write(out.join(name), kept.join("\n")).unwrap();
    }
    println!("cargo:rerun-if-env-changed=M1N1_SOURCE");
}
