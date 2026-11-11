// SPDX-License-Identifier: GPL-2.0-only
fn main() {
    if std::env::var("CARGO_FEATURE_NATIVE").is_ok() {
        let p = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap())
            .join("../../../user.ld")
            .canonicalize()
            .unwrap();
        println!(
            "cargo:rustc-link-arg-bin=apple-audio-transport-ro=-T{}",
            p.display()
        );
        println!("cargo:rerun-if-changed={}", p.display());
    }
}
