use serde_json::Value;
use std::{env, fs, path::{Path, PathBuf}, process::Command};

fn read(path: &Path, arch: &str) -> Value {
    println!("cargo:rerun-if-changed={}", path.display());
    let value: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(value["arch"].as_str(), Some(arch), "architecture mismatch: {}", path.display());
    value
}

fn link(path: &Path) {
    assert!(path.is_file(), "missing native archive {}", path.display());
    println!("cargo:rustc-link-arg={}", path.display());
    println!("cargo:rerun-if-changed={}", path.display());
}

fn main() {
    let here = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let root = here.join("../..");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let service = read(&root.join(format!("target/image-decoder/{arch}/build.json")), &arch);
    if env::var("CARGO_PKG_NAME").unwrap().ends_with("-probe") {
        let monitor = out.join("include/LibWebView");
        assert!(Command::new("python3").arg(root.join("gc/webview_process.py"))
            .arg("--source").arg(root.join("target/upstream/Libraries/LibWebView"))
            .arg("--out").arg(&monitor).status().unwrap().success());
        println!("cargo:rerun-if-changed={}", root.join("gc/webview_process.py").display());
        println!("cargo:rerun-if-changed={}", root.join("gc/ProcessMonitorDross.cpp").display());
        for (index, source) in [here.join("../probe.cpp"), root.join("target/upstream/Libraries/LibWebView/ImageDecoderControlClient.cpp"), monitor.join("ProcessMonitor.cpp")].iter().enumerate() {
            let object = out.join(format!("probe-{index}.o"));
            let mut command = Command::new(root.join("../../toolchain/mesa/compiler.py"));
            command.args(["--cxx", &format!("--dross-arch={arch}"), "-std=c++23", "-O2", "-fno-exceptions", "-frtti", "-D_GNU_SOURCE", "-DNDEBUG"]);
            command.arg(format!("-I{}", out.join("include").display()));
            if arch == "x86_64" { command.arg("-mno-red-zone"); }
            for include in service["includes"].as_array().unwrap() {
                command.arg(format!("-I{}", include.as_str().unwrap()));
            }
            assert!(command.arg("-c").arg(source).arg("-o").arg(&object).status().unwrap().success());
            link(&object);
            println!("cargo:rerun-if-changed={}", source.display());
        }
    }
    let gc_path = Path::new(service["gc_manifest"].as_str().unwrap());
    let gc = gc_path.parent().unwrap();
    read(gc_path, &arch);
    let ipc = read(Path::new(service["ipc_manifest"].as_str().unwrap()), &arch);
    let js = read(Path::new(service["js_manifest"].as_str().unwrap()), &arch);
    let clients = read(Path::new(service["clients_manifest"].as_str().unwrap()), &arch);
    let images = read(Path::new(service["images_manifest"].as_str().unwrap()), &arch);
    let web = read(Path::new(service["web_manifest"].as_str().unwrap()), &arch);
    let unicode = read(&root.join(format!("target/unicode/{arch}/build.json")), &arch);
    for manifest in [&service, &images] {
        for archive in manifest["archives"].as_object().unwrap().values() {
            link(Path::new(archive.as_str().unwrap()));
        }
    }
    for (manifest, names) in [(&web, &["LibGfx"][..]),
                            (&clients, &["LibImageDecoderClient", "LibCrypto"][..]),
                            (&js, &["LibUnicode", "LibTextCodec"][..])] {
        for name in names { link(Path::new(manifest["archives"][name].as_str().unwrap())); }
    }
    for archive in unicode["archives"].as_object().unwrap().values() {
        link(Path::new(archive.as_str().unwrap()));
    }
    link(&gc.join("libladybird_gc_native.a"));
    link(&gc.join("ak/libladybird_ak_core.a"));
    link(Path::new(ipc["archive"].as_str().unwrap()));
    let prefix = root.join(format!("target/native-deps/{arch}/install/lib"));
    for name in ["avif", "dav1d", "webp", "webpdemux", "webpdecoder", "webpmux", "z", "png", "jpeg", "crypto", "simdjson", "zstd"] {
        link(&prefix.join(format!("lib{name}.a")));
    }
    assert!(Command::new("python3").arg(root.join("../../toolchain/mesa/build-cxx.py"))
        .arg("--arch").arg(&arch).arg("--out-dir").arg(out.join("cxx")).status().unwrap().success());
    link(&out.join("cxx/libnativecxx.a"));
    println!("cargo:rustc-link-arg=--error-limit=0");
}
