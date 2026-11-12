fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("none") {
        let script = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap())
            .join("../user.ld")
            .canonicalize()
            .unwrap();
        println!("cargo:rustc-link-arg-bins=-T{}", script.display());
    }
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let out = std::process::Command::new("git")
        .args(["-C", &dir, "rev-parse", "HEAD"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let sha = std::str::from_utf8(&out.stdout).unwrap().trim();
    assert_eq!(sha.len(), 40);
    let mut id = [0u8; 32];
    for i in 0..20 {
        id[i] = u8::from_str_radix(&sha[i * 2..i * 2 + 2], 16).unwrap();
    }
    id[20..24].copy_from_slice(b"AMW1");
    std::fs::write(
        std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("muted-source.bin"),
        id,
    )
    .unwrap();
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=../../bootinfo/src/apple_pmgr.rs");
    let branch = std::process::Command::new("git")
        .args(["-C", &dir, "symbolic-ref", "-q", "HEAD"])
        .output()
        .unwrap();
    let branch = std::str::from_utf8(&branch.stdout).unwrap().trim();
    for name in ["HEAD", branch] {
        let path = std::process::Command::new("git")
            .args([
                "-C",
                &dir,
                "rev-parse",
                "--path-format=absolute",
                "--git-path",
                name,
            ])
            .output()
            .unwrap();
        println!(
            "cargo:rerun-if-changed={}",
            std::str::from_utf8(&path.stdout).unwrap().trim()
        );
    }
}
