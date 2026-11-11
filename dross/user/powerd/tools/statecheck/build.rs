fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("none") {
        let path = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap())
            .join("../../../user.ld");
        println!("cargo:rustc-link-arg-bins=-T{}", path.display());
        println!("cargo:rerun-if-changed={}", path.display());
    }
}
