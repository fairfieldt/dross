use std::{env, path::PathBuf, process::Command};

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").unwrap() != "dross" {
        return;
    }
    assert_eq!(env::var("CARGO_CFG_TARGET_ARCH").unwrap(), "aarch64");
    let here = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for name in ["DROSS_HONEYKRISP_ROOT", "DROSS_HONEYKRISP_RECORD"] {
        println!("cargo:rerun-if-env-changed={name}");
    }
    let root = PathBuf::from(
        env::var_os("DROSS_HONEYKRISP_ROOT")
            .expect("set DROSS_HONEYKRISP_ROOT to the coherent native GL/Zink/Honeykrisp build"),
    );
    let record = PathBuf::from(
        env::var_os("DROSS_HONEYKRISP_RECORD")
            .expect("set DROSS_HONEYKRISP_RECORD to its completed archive qualification record"),
    );
    assert!(
        root.is_absolute() && record.is_absolute(),
        "native Mesa inputs must be explicit absolute paths"
    );
    let output = Command::new("python3")
        .arg(here.join("plan.py"))
        .args(["--root"])
        .arg(root)
        .arg("--record")
        .arg(record)
        .arg("--out-dir")
        .arg(env::var_os("OUT_DIR").unwrap())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "qualified Honeykrisp link plan failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    print!("{}", String::from_utf8(output.stdout).unwrap());
    println!("cargo:rerun-if-changed=plan.py");
}
