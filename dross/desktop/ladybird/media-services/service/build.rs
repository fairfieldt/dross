use serde_json::Value;
use std::{env, fs, path::{Path, PathBuf}, process::Command};
fn read(path: &Path, arch: &str) -> Value {
    println!("cargo:rerun-if-changed={}", path.display());
    let value: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(value["arch"].as_str(), Some(arch), "architecture mismatch: {}", path.display());
    value
}
fn link(binary: &str, path: &Path) {
    assert!(path.is_file(), "missing native archive {}", path.display());
    println!("cargo:rustc-link-arg-bin={binary}={}", path.display());
    println!("cargo:rerun-if-changed={}", path.display());
}
fn main() {
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../..");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    assert!(Command::new("python3").arg(root.join("../../toolchain/mesa/build-cxx.py"))
        .arg("--arch").arg(&arch).arg("--out-dir").arg(out.join("cxx")).status().unwrap().success());
    let probe = env::var("CARGO_PKG_NAME").unwrap().ends_with("-probe");
    let services = if probe { vec![("audio", "ladybird-media-probe")] } else { vec![("media", "oscar-ladybird-media-server"), ("audio", "oscar-ladybird-audio-server"), ("video-decoder", "oscar-ladybird-video-decoder")] };
    for (service_name, binary) in services {
        let service = read(&root.join(format!("target/{service_name}/{arch}/build.json")), &arch);
        if probe {
            for (index, source) in [root.join("media-services/probe.cpp"), root.join("target/upstream/Libraries/LibWebView/AudioServerControlClient.cpp"), root.join("target/upstream/Libraries/LibWebView/VideoDecoderServerControlClient.cpp")].iter().enumerate() {
                let object = out.join(format!("probe-{index}.o"));
                let mut command = Command::new(root.join("../../toolchain/mesa/compiler.py"));
                command.args(["--cxx", &format!("--dross-arch={arch}"), "-std=c++23", "-O2", "-fno-exceptions", "-frtti", "-D_GNU_SOURCE", "-DNDEBUG"]);
                if arch == "x86_64" { command.arg("-mno-red-zone"); }
                for include in service["includes"].as_array().unwrap() { command.arg(format!("-I{}", include.as_str().unwrap())); }
                assert!(command.arg("-c").arg(source).arg("-o").arg(&object).status().unwrap().success());
                link(binary, &object);
                println!("cargo:rerun-if-changed={}", source.display());
            }
        }
        let mut manifests = vec![service.clone()];
        for name in ["clients", "media", "js", "web"] {
            manifests.push(read(Path::new(service["inputs"][name].as_str().unwrap()), &arch));
        }
        manifests.push(read(&root.join(format!("target/unicode/{arch}/build.json")), &arch));
        let images = if arch == "x86_64" { "image-decoders".into() } else { format!("image-decoders-{arch}") };
        manifests.push(read(&root.join(format!("target/{images}/build.json")), &arch));
        for manifest in manifests {
            for (name, archive) in manifest["archives"].as_object().unwrap() {
                if matches!(name.as_str(), "LibWeb" | "LibDatabase" | "LibRequests" | "LibHTTP" | "LibJS" | "LibSyntax" | "LibRegex" | "LibXML" | "LibWebView" | "LibWebRTCClient") { continue; }
                link(binary, Path::new(archive.as_str().unwrap()));
            }
        }
        let gc_path = Path::new(service["inputs"]["gc"].as_str().unwrap());
        read(gc_path, &arch);
        let gc = gc_path.parent().unwrap();
        link(binary, &gc.join("libladybird_gc_native.a"));
        link(binary, &gc.join("ak/libladybird_ak_core.a"));
        let ipc = read(Path::new(service["inputs"]["ipc"].as_str().unwrap()), &arch);
        link(binary, Path::new(ipc["archive"].as_str().unwrap()));
        let prefix = root.join(format!("target/native-deps/{arch}/install/lib"));
        for name in ["harfbuzz", "woff2dec", "woff2common", "brotlidec", "brotlicommon", "z", "png", "jpeg", "avif", "webp", "webpdemux", "webpdecoder", "webpmux", "avcodec", "avutil", "swresample", "dav1d", "opus", "crypto", "ssl", "simdjson", "zstd", "psl"] {
            link(binary, &prefix.join(format!("lib{name}.a")));
        }
        for name in ["skia", "freetype2", "skcms"] { link(binary, &root.join(format!("target/skia/build-{arch}/lib{name}.a"))); }
        link(binary, &out.join("cxx/libnativecxx.a"));
        println!("cargo:rustc-link-arg-bin={binary}=--error-limit=0");
    }
}
