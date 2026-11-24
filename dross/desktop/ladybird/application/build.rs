// SPDX-License-Identifier: BSD-2-Clause
use std::{env, fs, path::{Path, PathBuf}, process::Command};
use serde_json::Value;

fn main() {
    let here = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let service = env::var("CARGO_PKG_NAME").unwrap() == "oscar-ladybird-web-content";
    let root = here.join(if service { "../.." } else { ".." });
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let sdk = root.join("../../toolchain");
    let gc = match arch.as_str() { "aarch64" => "gc-arm", "riscv64" => "gc-rv", _ => "gc" };
    let gc = env::var_os("LADYBIRD_GC_BUILD").map(PathBuf::from).unwrap_or_else(|| root.join("target").join(gc));
    println!("cargo:rerun-if-env-changed=LADYBIRD_GC_BUILD");
    let web = root.join(format!("target/web/{arch}/build.json"));
    let web: Value = serde_json::from_slice(&fs::read(&web).unwrap()).unwrap();
    assert_eq!(web["arch"].as_str(), Some(arch.as_str()));
    let platform_directory = |name: &str| if arch == "x86_64" { name.to_owned() } else { format!("{name}-{arch}") };
    let mut sources = if service { vec![root.join("resources/ResourceBundle.cpp")] } else { vec![here.join("frontend.cpp"), here.join("../web/frontend-smoke.cpp"), here.join("compositor.cpp"), root.join("resources/ResourceBundle.cpp"),
        root.join("target/upstream/Libraries/LibWebView/CompositorClient.cpp"),
        root.join("target/upstream/UI/Qt/SessionStore.cpp"),
        root.join("target/upstream/UI/Qt/SessionHistorySnapshotStorage.cpp"),
        root.join(format!("target/web/{arch}/codegen/Services/Compositor/CompositorControlClientEndpoint.cpp")),
        root.join(format!("target/web/{arch}/codegen/Services/Compositor/CompositorControlServerEndpoint.cpp"))] };
    sources.push(root.join("application/lifecycle.cpp"));
    for (index, source) in sources.iter().enumerate() {
        let object = out.join(format!("frontend-{index}.o"));
        let mut command = Command::new(sdk.join("mesa/compiler.py"));
        command.args(["--cxx", &format!("--dross-arch={arch}"), "-std=c++23", "-O2", "-fno-exceptions", "-frtti", "-D_GNU_SOURCE", "-DNDEBUG"]);
        if arch == "x86_64" { command.arg("-mno-red-zone"); }
        for include in web["includes"].as_array().unwrap() { command.arg(format!("-I{}", include.as_str().unwrap())); }
        assert!(command.arg("-c").arg(source).arg("-o").arg(&object).status().unwrap().success());
        println!("cargo:rustc-link-arg={}", object.display());
        println!("cargo:rerun-if-changed={}", source.display());
    }
    assert!(Command::new("python3").arg(sdk.join("mesa/build-cxx.py")).arg("--arch").arg(&arch).arg("--out-dir").arg(out.join("cxx")).status().unwrap().success());
    println!("cargo:rustc-link-arg=--error-limit=0");
    println!("cargo:rustc-link-arg=--start-group");
    if service { link(&root.join(format!("target/webcontent/{arch}/libwebcontentservice.a"))); }
    for manifest in [format!("web/{arch}"), platform_directory("clients"), platform_directory("media"), platform_directory("image-decoders"), format!("unicode/{arch}"), format!("native-deps/{arch}"), match arch.as_str() { "aarch64" => "js-cpp-arm".into(), "riscv64" => "js-cpp-rv".into(), _ => "js-cpp".into() }] {
        let path = root.join("target").join(manifest).join("build.json");
        let value: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(value["arch"].as_str(), Some(arch.as_str()), "architecture mismatch: {}", path.display());
        println!("cargo:rerun-if-changed={}", path.display());
        for archive in value["archives"].as_object().unwrap().values() { link(Path::new(archive.as_str().unwrap())); }
    }
    link(&gc.join("libladybird_gc_native.a"));
    link(&gc.join("ak/libladybird_ak_core.a"));
    let ipc = root.join("target").join(platform_directory("ipc-cpp"));
    for path in [gc.join("build.json"), ipc.join("build.json")] {
        let manifest: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(manifest["arch"].as_str(), Some(arch.as_str()), "architecture mismatch: {}", path.display());
        println!("cargo:rerun-if-changed={}", path.display());
    }
    link(&ipc.join("libladybird_ipc_native.a"));
    link(&out.join("cxx/libnativecxx.a"));
    println!("cargo:rustc-link-arg=--end-group");
}

fn link(path: &Path) {
    assert!(path.is_file(), "missing native archive {}", path.display());
    println!("cargo:rustc-link-arg={}", path.display());
    println!("cargo:rerun-if-changed={}", path.display());
}
