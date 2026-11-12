use std::{env, path::PathBuf, process::Command};
fn main() {
    if env::var("CARGO_CFG_TARGET_OS").unwrap() != "dross" {
        return;
    }
    assert_eq!(env::var("CARGO_CFG_TARGET_ARCH").unwrap(), "aarch64");
    for name in ["DROSS_TURNIP_ROOT", "DROSS_TURNIP_RECORD"] {
        println!("cargo:rerun-if-env-changed={name}");
    }
    let root = PathBuf::from(
        env::var_os("DROSS_TURNIP_ROOT").expect("qualified private Turnip build root"),
    );
    let record = PathBuf::from(
        env::var_os("DROSS_TURNIP_RECORD").expect("completed Turnip archive qualification"),
    );
    assert!(
        root.is_absolute() && record.is_absolute(),
        "explicit absolute qualified inputs required"
    );
    let here = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let output = Command::new("python3")
        .arg(here.join("plan.py"))
        .arg("--root")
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
        "native Turnip input qualification: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    print!("{}", String::from_utf8(output.stdout).unwrap());
    println!("cargo:rerun-if-changed=plan.py");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let glslang = PathBuf::from(env::var_os("DROSS_TURNIP_ROOT").unwrap()).join("bin/glslang");
    for (name, stage) in [("checker", "vert"), ("checker", "frag"), ("panel", "frag")] {
        let source = here.join(format!("shaders/{name}.{stage}"));
        let output = Command::new(&glslang)
            .args(["-V", "--target-env", "vulkan1.0", "-S", stage, "-o"])
            .arg(out.join(format!("{name}.{stage}.spv")))
            .arg(&source)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "real GLSL/SPIR-V compilation: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        println!("cargo:rerun-if-changed={}", source.display());
    }
}
