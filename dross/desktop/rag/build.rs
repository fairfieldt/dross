fn main() {
    oscar_msgc::build("rag", "locale");
    // The program's own link script, for the binary. Cargo refuses the instruction for
    // a package with no bins, so it is only said once the program itself is here.
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let bin = std::path::Path::new(&dir).join("src/bin/oscar-rag.rs");
    if bin.exists() && std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("none") {
        println!("cargo:rustc-link-arg-bins=-T{dir}/../../user/user.ld");
        println!("cargo:rerun-if-changed=../../user/user.ld");
    }
}
