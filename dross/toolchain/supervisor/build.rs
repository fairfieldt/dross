fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    println!("cargo:rustc-link-arg=-T{dir}/../../user/user.ld");
    println!("cargo:rerun-if-env-changed=DROSS_STD_APP");
    println!("cargo:rerun-if-env-changed=DROSS_STD_CUSTOM_PROGRAM");
    if let Ok(app) = std::env::var("DROSS_STD_APP") {
        println!("cargo:rerun-if-changed={app}");
    }
}
