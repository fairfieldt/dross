fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("none") {
        return;
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../dross/user/user.ld");
    println!("cargo:rustc-link-arg-bins=-T{}", root.display());
    println!("cargo:rerun-if-changed={}", root.display());
}
