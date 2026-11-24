use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};
fn manifest(path: &Path, arch: &str) -> Value {
    println!("cargo:rerun-if-changed={}", path.display());
    let value: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(value["arch"].as_str(), Some(arch), "{}", path.display());
    value
}
fn link(path: &Path) {
    assert!(path.is_file(), "missing archive {}", path.display());
    println!("cargo:rustc-link-arg={}", path.display());
    println!("cargo:rerun-if-changed={}", path.display());
}
fn main() {
    let here = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let root = here.join("../../..");
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let service = manifest(
        &root.join(format!("target/requestserver/{arch}/build.json")),
        &arch,
    );
    let directory = |name: &str| {
        PathBuf::from(service["dependencies"][name].as_str().unwrap())
            .parent()
            .unwrap()
            .to_owned()
    };
    if env::var("CARGO_PKG_NAME").unwrap() == "ladybird-request-probe" {
        let sdk = root.join("../../toolchain");
        let includes = [
            directory("gc").join("ak/source"),
            directory("gc").join("source"),
            directory("clients").join("source"),
            directory("js").join("source"),
            directory("ipc").join("source"),
            directory("web").join("codegen/Services"),
            directory("web").join("codegen"),
            root.join(format!("target/network/{arch}/source")),
            root.join("target/upstream/Libraries"),
            root.join("target/upstream/Services"),
            root.join(format!("target/curl/{arch}/install/include")),
            root.join(format!("target/native-deps/{arch}/install/include")),
        ];
        for (i, source) in [here.join("../probe.cpp"), here.join("../../probe.cpp")]
            .iter()
            .enumerate()
        {
            let object = out.join(format!("probe-{i}.o"));
            let mut command = Command::new(sdk.join("mesa/compiler.py"));
            command.args([
                "--cxx",
                &format!("--dross-arch={arch}"),
                "-std=c++23",
                "-O2",
                "-fno-exceptions",
                "-frtti",
                "-ffunction-sections",
                "-fdata-sections",
                "-D_GNU_SOURCE",
                "-DNDEBUG",
            ]);
            if arch == "x86_64" {
                command.arg("-mno-red-zone");
            }
            for include in &includes {
                command.arg(format!("-I{}", include.display()));
            }
            assert!(
                command
                    .arg("-c")
                    .arg(source)
                    .arg("-o")
                    .arg(&object)
                    .status()
                    .unwrap()
                    .success()
            );
            println!("cargo:rustc-link-arg={}", object.display());
            println!("cargo:rerun-if-changed={}", source.display());
        }
    }
    link(Path::new(service["archive"].as_str().unwrap()));
    for (name, selected) in [
        (
            "clients",
            &["LibHTTP", "LibRequests", "LibDatabase", "LibCrypto"][..],
        ),
        (
            "js",
            &[
                "LibUnicode",
                "LibTextCodec",
                "LibURL",
                "LibRegex",
                "LibFileSystem",
                "LibCoreIntegration",
            ][..],
        ),
    ] {
        let value = manifest(&directory(name).join("build.json"), &arch);
        for key in selected {
            if let Some(path) = value["archives"][key].as_str() {
                link(Path::new(path));
            }
        }
    }
    link(&directory("gc").join("libladybird_gc_native.a"));
    link(&directory("gc").join("ak/libladybird_ak_core.a"));
    link(&directory("ipc").join("libladybird_ipc_native.a"));
    link(&root.join(format!("target/network/{arch}/libladybird_tls_native.a")));
    link(&root.join(format!("target/curl/{arch}/install/lib/libcurl.a")));
    for name in ["nghttp2", "nghttp3", "ngtcp2_crypto_ossl", "ngtcp2"] {
        link(&root.join(format!("target/protocols/{arch}/install/lib/lib{name}.a")));
    }
    for name in [
        "ssl",
        "crypto",
        "brotlidec",
        "brotlicommon",
        "zstd",
        "z",
        "psl",
    ] {
        link(&root.join(format!("target/native-deps/{arch}/install/lib/lib{name}.a")));
    }
    let unicode = manifest(
        &root.join(format!("target/unicode/{arch}/build.json")),
        &arch,
    );
    for archive in unicode["archives"].as_object().unwrap().values() {
        link(Path::new(archive.as_str().unwrap()));
    }
    let sdk = root.join("../../toolchain");
    assert!(
        Command::new("python3")
            .arg(sdk.join("mesa/build-cxx.py"))
            .arg("--arch")
            .arg(&arch)
            .arg("--out-dir")
            .arg(out.join("cxx"))
            .status()
            .unwrap()
            .success()
    );
    link(&out.join("cxx/libnativecxx.a"));
    println!("cargo:rustc-link-arg=--error-limit=0");
}
