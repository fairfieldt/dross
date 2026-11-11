use std::{env, path::PathBuf, process::Command};

fn main() {
    assert!(
        env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("dross")
            && env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("aarch64"),
        "native GL acceptance requires AArch64 dross"
    );
    let here = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let output = Command::new("python3")
        .arg(here.join("compile.py"))
        .arg(env::var_os("OUT_DIR").unwrap())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .expect("native GL acceptance compiler");
    assert!(
        output.status.success(),
        "native GL acceptance compilation failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    print!("{}", String::from_utf8(output.stdout).unwrap());
    println!("cargo:rerun-if-changed=compile.py");
    println!("cargo:rerun-if-changed=acceptance.c");
    println!("cargo:rerun-if-env-changed=DROSS_HONEYKRISP_ROOT");
    println!("cargo:rerun-if-env-changed=DROSS_HONEYKRISP_RECORD");
}
