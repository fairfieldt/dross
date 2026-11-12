fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("none") {
        let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
        println!("cargo:rustc-link-arg-bins=-T{root}/../../user/user.ld");
        println!("cargo:rerun-if-changed=../../user/user.ld");
    }
}
