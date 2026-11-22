fn main() {
    println!("cargo:rerun-if-env-changed=WAKE_REPLAY_LIB");
    let path = std::env::var("WAKE_REPLAY_LIB").expect("build with build.py");
    println!("cargo:rustc-link-search=native={path}");
    for name in ["wake_detector", "pocketsphinx"] {
        println!("cargo:rerun-if-changed={path}/lib{name}.a");
        println!("cargo:rustc-link-lib=static={name}");
    }
    // Rust's bundled static musl libc already contains libm.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("musl") {
        println!("cargo:rustc-link-lib=m");
    }
}
