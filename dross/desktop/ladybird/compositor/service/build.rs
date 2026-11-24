use std::{env, fs, path::{Path, PathBuf}, process::Command};
use serde_json::Value;

fn main() {
    let here = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let root = here.join("../..");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let sdk = root.join("../../toolchain");
    let compositor: Value = serde_json::from_slice(&fs::read(root.join(format!("target/compositor/{arch}/build.json"))).unwrap()).unwrap();
    assert_eq!(compositor["arch"].as_str(), Some(arch.as_str()));
    let angle_manifest = root.join(format!("target/webgl/{arch}/build.json"));
    let angle: Value = serde_json::from_slice(&fs::read(&angle_manifest).unwrap()).unwrap();
    assert_eq!(angle["arch"].as_str(), Some(arch.as_str()), "ANGLE architecture mismatch");
    println!("cargo:rerun-if-changed={}", angle_manifest.display());
    let directory = |name: &str, fallback: &str| {
        compositor["dependencies"][name].as_str().map(|manifest| PathBuf::from(manifest).parent().unwrap().to_owned())
            .unwrap_or_else(|| root.join("target").join(fallback))
    };
    let gc = env::var_os("LADYBIRD_GC_BUILD").map(PathBuf::from).unwrap_or_else(|| directory("gc", "gc"));
    let clients = directory("clients", "clients");
    let ipc = directory("ipc", "ipc-cpp");
    let js = directory("js", "js-cpp");
    let media = root.join("target").join(if arch == "x86_64" { "media".into() } else { format!("media-{arch}") });
    let probe = env::var("CARGO_PKG_NAME").unwrap().ends_with("-probe");
    let mut sources = if probe { vec![here.join("../probe.cpp"), root.join("target/upstream/Libraries/LibWebView/CompositorClient.cpp")] }
        else { vec![here.join("../service.cpp")] };
    sources.push(root.join("resources/ResourceBundle.cpp"));
    for (index, source) in sources.iter().enumerate() {
    let object = out.join(format!("entry-{index}.o"));
    let mut command = Command::new(sdk.join("mesa/compiler.py"));
    command.args(["--cxx", &format!("--dross-arch={arch}"), "-std=c++23", "-O2", "-fno-exceptions", "-frtti", "-D_GNU_SOURCE", "-DNDEBUG"]);
    if arch == "x86_64" { command.arg("-mno-red-zone"); }
    for definition in compositor["definitions"].as_array().into_iter().flatten() {
        command.arg(format!("-D{}", definition.as_str().unwrap()));
    }
    for include in compositor["includes"].as_array().unwrap() { command.arg(format!("-I{}", include.as_str().unwrap())); }
    assert!(command.arg("-c").arg(&source).arg("-o").arg(&object).status().unwrap().success());
    println!("cargo:rustc-link-arg={}", object.display());
    println!("cargo:rerun-if-changed={}", source.display());
    }
    assert!(Command::new("python3").arg(sdk.join("mesa/build-cxx.py")).arg("--arch").arg(&arch).arg("--out-dir").arg(out.join("cxx")).status().unwrap().success());
    for directory in [root.join(format!("target/compositor/{arch}")), root.join(format!("target/web/{arch}")), clients, media, root.join(format!("target/unicode/{arch}"))] {
        let path = directory.join("build.json");
        let value: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(value["arch"].as_str(), Some(arch.as_str()), "architecture mismatch: {}", path.display());
        println!("cargo:rerun-if-changed={}", path.display());
        for (name, archive) in value["archives"].as_object().unwrap() {
            if matches!(name.as_str(), "LibWeb" | "LibDatabase" | "LibRequests" | "LibHTTP") { continue; }
            link(Path::new(archive.as_str().unwrap()));
        }
    }
    link(&gc.join("libladybird_gc_native.a"));
    link(&gc.join("ak/libladybird_ak_core.a"));
    link(&ipc.join("libladybird_ipc_native.a"));
    link(&js.join("libladybird_filesystem_native.a"));
    if probe {
        link(&js.join("libladybird_coreintegration_native.a"));
        link(&js.join("libladybird_unicode_native.a"));
    }
    println!("cargo:rustc-link-arg=--error-limit=0");
    let prefix = root.join(format!("target/native-deps/{arch}/install/lib"));
    for name in ["harfbuzz", "woff2dec", "woff2common", "brotlidec", "brotlicommon", "z", "png", "jpeg", "avcodec", "avutil", "swresample", "dav1d", "opus", "crypto", "ssl", "simdjson", "zstd"] {
        link(&prefix.join(format!("lib{name}.a")));
    }
    for name in ["skia", "freetype2", "skcms"] { link(&root.join(format!("target/skia/build-{arch}/lib{name}.a"))); }
    for archive in angle["archives"].as_object().unwrap().values() {
        link(Path::new(archive.as_str().unwrap()));
    }
    link(&out.join("cxx/libnativecxx.a"));
    println!("cargo:rerun-if-env-changed=LADYBIRD_GC_BUILD");
}

fn link(path: &Path) {
    assert!(path.is_file(), "missing native archive {}", path.display());
    println!("cargo:rustc-link-arg={}", path.display());
    println!("cargo:rerun-if-changed={}", path.display());
}
