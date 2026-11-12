use std::{fs,path::PathBuf};
fn main(){
 let src=std::env::var_os("URGENT_LOW_SOURCE").map(PathBuf::from).unwrap_or_else(||PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../src/platform/aarch64/audio_cutoff/urgent.rs"));
 let text=fs::read_to_string(&src).unwrap().replace("//!","//");
 let tests=PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("src/tests.rs");
 fs::write(PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("source.rs"),format!("{text}\n#[cfg(test)]mod tests{{include!({:?});}}",tests)).unwrap();
 println!("cargo:rerun-if-changed={}",src.display());println!("cargo:rerun-if-changed={}",tests.display());println!("cargo:rerun-if-env-changed=URGENT_LOW_SOURCE");
}
