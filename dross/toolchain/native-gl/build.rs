use std::env;

fn main() {
    assert!(
        env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("dross")
            && env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("aarch64"),
        "this native GL carrier supports AArch64 dross; other platforms are not implemented"
    );
    // The native-honeykrisp dependency verifies and links the one coherent
    // GL/Zink/HK closure, including its already compiled C frontend. Do not
    // compile or import a second frontend, Mesa build or runtime here.
}
