use std::{env, path::PathBuf, process::Command};
fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for shader in ["quad.vert", "quad.frag", "clockcheck.comp", "hang.comp"] {
        let source = format!("shaders/{shader}");
        assert!(
            Command::new("glslc")
                .args(["--target-env=vulkan1.1", "-O", &source, "-o"])
                .arg(out.join(format!("{shader}.spv")))
                .status()
                .expect("glslc is required")
                .success()
        );
        println!("cargo:rerun-if-changed={source}");
    }
    // Ray queries need SPIR-V 1.4.
    let source = "shaders/raycheck.comp";
    assert!(
        Command::new("glslc")
            .args(["--target-env=vulkan1.2", "-O", source, "-o"])
            .arg(out.join("raycheck.comp.spv"))
            .status()
            .expect("glslc is required")
            .success()
    );
    println!("cargo:rerun-if-changed={source}");
    // Keep the exact native-validated diagnostic variants and compiler flags.
    // Final ACO loop/clock-bracket evidence: results/deck-20261104/boot101/.
    let source = "shaders/clockslope.comp";
    for iterations in [256, 512, 768, 1024] {
        assert!(
            Command::new("glslc")
                .args(["--target-env=vulkan1.1", "-O"])
                .arg(format!("-DITERATIONS={iterations}"))
                .args([source, "-o"])
                .arg(out.join(format!("clockslope-{iterations}.comp.spv")))
                .status()
                .expect("glslc is required")
                .success()
        );
    }
    println!("cargo:rerun-if-changed={source}");
}
