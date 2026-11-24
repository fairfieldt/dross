use std::{env, path::PathBuf, process::Command};
fn main() {
    let here = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let sdk = here.join("../../../../toolchain");
    let protocols = here.join(format!("../../target/protocols/{arch}/install"));
    let crypto = here.join(format!("../../target/native-deps/{arch}/install"));
    assert!(Command::new(sdk.join("mesa/compiler.py"))
        .arg(format!("--dross-arch={arch}"))
        .args(["-O2", "-fno-pic", "-ffunction-sections", "-fdata-sections", "-DNGHTTP2_STATICLIB", "-DNGHTTP3_STATICLIB", "-DNGTCP2_STATICLIB"])
        .arg(format!("-I{}", protocols.join("include").display()))
        .arg(format!("-I{}", crypto.join("include").display()))
        .arg("-c").arg(here.join("probe.c")).arg("-o").arg(out.join("probe.o"))
        .status().unwrap().success());
    assert!(Command::new("zig").args(["ar", "crs"]).arg(out.join("libprotocol_probe.a")).arg(out.join("probe.o")).status().unwrap().success());
    for path in [&out, &protocols.join("lib"), &crypto.join("lib")] {
        println!("cargo:rustc-link-search=native={}", path.display());
    }
    for name in ["protocol_probe", "nghttp2", "nghttp3", "ngtcp2_crypto_ossl", "ngtcp2", "ssl", "crypto"] {
        println!("cargo:rustc-link-lib=static={name}");
    }
    println!("cargo:rerun-if-changed=probe.c");
    for path in [protocols.parent().unwrap().join("build.json"), crypto.parent().unwrap().join("build.json")] {
        println!("cargo:rerun-if-changed={}", path.display());
    }
}
