// SPDX-License-Identifier: GPL-2.0-only
fn main() {
    let p = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap())
        .join("../../../../user.ld")
        .canonicalize()
        .unwrap();
    println!("cargo:rustc-link-arg-bins=-T{}", p.display());
    println!("cargo:rerun-if-changed={}", p.display());
}
