//! Bakes in what a build of Scrawl knows about itself: its version, and the key that signs its updates.
//!
//! A release sets `SCRAWL_VERSION` (dot-separated numbers, higher for every release) and leaves the public key alone.
//! A test build sets `SCRAWL_UPDATE_PUBKEY` to the test key's base64 half, so it can't be offered a production update
//! and a production build can't be offered a test one.
fn main() {
    println!("cargo:rerun-if-env-changed=SCRAWL_VERSION");
    println!("cargo:rerun-if-env-changed=SCRAWL_UPDATE_PUBKEY");
    let version =
        std::env::var("SCRAWL_VERSION").unwrap_or_else(|_| String::from(env!("CARGO_PKG_VERSION")));
    if version.split('.').any(|part| part.parse::<u64>().is_err()) {
        panic!("SCRAWL_VERSION must be dot-separated numbers, not {version:?}");
    }
    println!("cargo:rustc-env=SCRAWL_VERSION={version}");
    let key =
        std::env::var("SCRAWL_UPDATE_PUBKEY").unwrap_or_else(|_| String::from(PRODUCTION_KEY));
    println!("cargo:rustc-env=SCRAWL_UPDATE_PUBKEY={key}");
}

/// The production update key's public half (Ed25519, base64). Its private half is not in the repository: it lives in
/// `~/.config/dross/scrawl-update-key.pem` on the machine that makes releases. See tools/RELEASE-SCRAWL.md.
const PRODUCTION_KEY: &str = "aC7ZDWO8P74JtzqXA9M4TX2Ahj9sSEr+AyJLf3VoK0Q=";
