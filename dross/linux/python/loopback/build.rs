fn main() {
    let here = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    println!("cargo:rustc-link-arg=-T{here}/../../../user/user.ld");
    println!("cargo:rerun-if-changed=../../../user/user.ld");
}
