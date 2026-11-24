use std::{env, path::PathBuf, process::Command};
fn main() {
    let here = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    assert_eq!(env::var("CARGO_CFG_TARGET_OS").unwrap(), "dross");
    assert_eq!(env::var("CARGO_CFG_TARGET_ARCH").unwrap(), "x86_64", "native Mesa wrapper currently supports x86_64");
    let repo = here.join("../../..");
    println!("cargo:rerun-if-changed={}",repo.join("driver/client/gpud_diagnostics.h").display());
    let mut objects = Vec::new();
    for source in [repo.join("driver/client/gpud_drm.c"), here.join("compat.c")] {
        let object = out.join(source.file_stem().unwrap()).with_extension("o");
        assert!(Command::new(here.join("../mesa/compiler.py"))
            .args(["-O2", "-fPIC", "-D_GNU_SOURCE", "-DDROSS_NATIVE_CLIENT", "-D__linux__=1", "-I"])
            .arg(repo.join("driver/shim/include")).arg("-I").arg(repo.join("driver/linux/include/uapi"))
            .arg("-c").arg(&source).arg("-o").arg(&object).status().unwrap().success());
        println!("cargo:rerun-if-changed={}", source.display());
        objects.push(object);
    }
    assert!(Command::new("zig").arg("ar").arg("rcs").arg(out.join("libnative_mesa_adapter.a")).args(objects).status().unwrap().success());
    println!("cargo:rustc-link-search=native={}",out.display());
    println!("cargo:rustc-link-lib=static:+whole-archive=native_mesa_adapter");
    // RADV's archives are linked into the module by ../vulkan-module/build.py, whole where they must be.
}
