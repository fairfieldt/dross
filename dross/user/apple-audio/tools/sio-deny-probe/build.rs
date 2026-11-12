fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("none") {
        let p = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap())
            .join("../../../user.ld")
            .canonicalize()
            .unwrap();
        println!("cargo:rustc-link-arg-bins=-T{}", p.display());
        println!("cargo:rerun-if-changed={}", p.display());
    }
}
