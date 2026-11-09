use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};
fn main() {
    let here = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let glslang = here.join("../target/native-graphics/host-tools/glslang/StandAlone/glslang");
    let mut shaders = String::new();
    for stage in ["vert", "frag"] {
        let input = here.join(format!("triangle.{stage}"));
        let output = here.join(format!("../target/native-graphics/triangle.{stage}.spv"));
        assert!(
            Command::new(&glslang)
                .args(["-V", "--target-env", "vulkan1.0", "-o"])
                .arg(&output)
                .arg(&input)
                .status()
                .unwrap()
                .success()
        );
        let data = fs::read(output).unwrap();
        shaders.push_str(&format!("static const uint32_t {stage}_spirv[] = {{"));
        for word in data.chunks_exact(4) {
            shaders.push_str(&format!(
                "0x{:08x},",
                u32::from_le_bytes(word.try_into().unwrap())
            ));
        }
        shaders.push_str("};\n");
        println!("cargo:rerun-if-changed={}", input.display());
    }
    fs::write(
        here.join("../target/native-graphics/frame-shaders.h"),
        shaders,
    )
    .unwrap();
    assert!(
        Command::new("python3")
            .arg(here.join("../mesa/build-check.py"))
            .arg(&out)
            .arg(here.join("check.cpp"))
            .status()
            .unwrap()
            .success()
    );
    let root = here.join("../../..");
    let compiler = here.join("../mesa/compiler.py");
    let shim = root.join("driver/client/gpud_drm.c");
    let header = root.join("driver/shim/include");
    let uapi = root.join("driver/linux/include/uapi");
    let mut objects = Vec::new();
    for source in [shim, here.join("compat.c")] {
        let obj = out.join(format!(
            "{}.o",
            source.file_stem().unwrap().to_str().unwrap()
        ));
        assert!(
            Command::new(&compiler)
                .args([
                    "-O2",
                    "-D_GNU_SOURCE",
                    "-DDROSS_NATIVE_CLIENT",
                    "-D__linux__=1",
                    "-ffunction-sections",
                    "-fdata-sections",
                    "-I"
                ])
                .arg(&header)
                .arg("-I")
                .arg(&uapi)
                .arg("-c")
                .arg(&source)
                .arg("-o")
                .arg(&obj)
                .status()
                .unwrap()
                .success()
        );
        println!("cargo:rerun-if-changed={}", source.display());
        objects.push(obj);
    }
    println!("cargo:rustc-link-arg=--start-group");
    for object in objects {
        println!("cargo:rustc-link-arg={}", object.display());
    }

    println!(
        "cargo:rustc-link-arg={}",
        out.join("libmesa_check.a").display()
    );
    fn archives(p: &Path, all: &mut Vec<PathBuf>) {
        for e in fs::read_dir(p).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                archives(&p, all);
            } else if p.extension().is_some_and(|s| s == "a") {
                all.push(p);
            }
        }
    }
    let root = here.join("../target/native-graphics");
    let mut libs = Vec::new();
    archives(&root.join("build-mesa/src"), &mut libs);
    libs.sort();
    libs.push(root.join("cxx/libnativecxx.a"));
    libs.push(root.join("stage/usr/lib/libdrm_amdgpu.a"));
    libs.push(root.join("stage/usr/lib/libdrm.a"));
    println!("cargo:rustc-link-arg=--error-limit=0");
    for p in libs {
        println!("cargo:rerun-if-changed={}", p.display());
        if p.file_name().is_some_and(|n| n == "libvulkan_radeon.a") {
            // Mesa's generated dispatch tables use weak entrypoints. Extract
            // their definitions as its upstream link_whole dependency does.
            println!("cargo:rustc-link-arg=--whole-archive");
            println!("cargo:rustc-link-arg={}", p.display());
            println!("cargo:rustc-link-arg=--no-whole-archive");
        } else {
            println!("cargo:rustc-link-arg={}", p.display());
        }
    }
    println!(
        "cargo:rerun-if-changed=../target/build/x86_64-unknown-dross/release/libdross_c_runtime.a"
    );
    println!("cargo:rerun-if-changed=../target/native-graphics/build-mesa/compile_commands.json");
    println!("cargo:rerun-if-changed=../mesa/compiler.py");
    // Resolve the C API used by Mesa after Rust's own libraries.
    println!(
        "cargo:rustc-link-arg={}",
        here.join("../target/build/x86_64-unknown-dross/release/libdross_c_runtime.a")
            .display()
    );
    println!("cargo:rustc-link-arg=--end-group");
    println!("cargo:rerun-if-changed=check.cpp");
    println!("cargo:rerun-if-changed=../mesa/build-check.py");
}
