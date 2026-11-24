use std::{env,path::PathBuf,process::Command};
fn main() {
    let here=PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let root=here.join("../.."); let arch=env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let out=PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let gc=env::var_os("LADYBIRD_GC_BUILD").map(PathBuf::from).unwrap_or_else(||root.join("target/gc"));
    let js=env::var_os("LADYBIRD_JS_CPP").map(PathBuf::from).unwrap_or_else(||root.join("target/js-cpp"));
    let icu=root.join(format!("target/unicode/{arch}"));
    let deps=root.join(format!("target/native-deps/{arch}/install/lib"));
    assert!(Command::new("python3").arg(root.join("../../toolchain/mesa/build-cxx.py")).arg("--out-dir").arg(out.join("cxx")).arg("--arch").arg(&arch).status().unwrap().success());
    for dir in [&gc, &gc.join("ak"), &js, &icu, &deps, &out.join("cxx")] { println!("cargo:rustc-link-search=native={}",dir.display()); }
    for name in ["ladybird_js_native","ladybird_unicode_native","ladybird_syntax_native","ladybird_textcodec_native","ladybird_gc_native","ladybird_ak_core","icui18n","icuuc","icudata","ladybird_math","simdjson","nativecxx"] { println!("cargo:rustc-link-lib=static={name}"); }
    for dir in [&gc,&js,&icu] { println!("cargo:rerun-if-changed={}",dir.join("build.json").display()); }
    println!("cargo:rerun-if-env-changed=LADYBIRD_GC_BUILD"); println!("cargo:rerun-if-env-changed=LADYBIRD_JS_CPP");
}
