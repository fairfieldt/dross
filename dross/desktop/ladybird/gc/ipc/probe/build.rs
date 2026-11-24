use std::{env, path::PathBuf, process::Command};
fn main() {
    let here=PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let out=PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let arch=env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let gc=PathBuf::from(env::var_os("LADYBIRD_GC_BUILD").expect("native LibGC build directory"));
    let ipc=PathBuf::from(env::var_os("LADYBIRD_IPC_BUILD").expect("native LibIPC build directory"));
    assert!(Command::new("python3").arg(here.join("../../../../../toolchain/mesa/build-cxx.py"))
        .arg("--out-dir").arg(out.join("cxx")).arg("--arch").arg(arch).status().unwrap().success());
    for p in [&ipc,&gc,&gc.join("ak"),&out.join("cxx")] {println!("cargo:rustc-link-search=native={}",p.display());}
    for name in ["ladybird_ipc_native","ladybird_gc_native","ladybird_ak_core","nativecxx"] {println!("cargo:rustc-link-lib=static={name}");}
    for p in [ipc.join("libladybird_ipc_native.a"),gc.join("libladybird_gc_native.a"),gc.join("ak/libladybird_ak_core.a")] {println!("cargo:rerun-if-changed={}",p.display());}
    println!("cargo:rerun-if-env-changed=LADYBIRD_GC_BUILD");
    println!("cargo:rerun-if-env-changed=LADYBIRD_IPC_BUILD");
}
