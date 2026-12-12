use std::{env, path::PathBuf, process::Command};

fn run(command: &mut Command) {
    let status = command.status().expect("start uACPI compiler");
    assert!(status.success(), "uACPI build failed: {command:?}");
}

/// The compiler, the archiver and the target flags for this target. 32-bit x86 (i586/README.md) is a Pentium's
/// instructions only, no CMOV and no SSE: its C goes through the repository's `cc-native-i586`, whatever CC says, and
/// is built without position independence, as its programs are linked.
fn toolchain(target: &str) -> (String, String, Vec<String>) {
    let tools = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../desktop/tools");
    if env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("x86") {
        let tool = |name: &str| tools.join(name).display().to_string();
        return (tool("cc-native-i586"), tool("ar-native"), Vec::new());
    }
    let clang = env::var("CC").unwrap_or_else(|_| "clang".into());
    let ar = env::var("AR").unwrap_or_else(|_| {
        if std::path::Path::new("/opt/homebrew/opt/llvm/bin/llvm-ar").exists() {
            "/opt/homebrew/opt/llvm/bin/llvm-ar".into()
        } else {
            "ar".into()
        }
    });
    let mut flags = vec!["-fPIC".to_string()];
    if target == "x86_64-unknown-none" {
        flags.extend(
            ["--target=x86_64-none-elf", "-mno-red-zone", "-mno-sse", "-mno-sse2", "-mno-mmx"].map(String::from),
        );
    } else {
        flags.push(format!("--target={target}"));
    }
    (clang, ar, flags)
}

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let target = env::var("TARGET").unwrap();
    let (clang, ar, target_flags) = toolchain(&target);
    let mut objects = Vec::new();
    for name in [
        "tables",
        "types",
        "uacpi",
        "utilities",
        "interpreter",
        "opcodes",
        "namespace",
        "stdlib",
        "opregion",
        "default_handlers",
        "io",
        "notify",
        "sleep",
        "registers",
        "resources",
        "event",
        "mutex",
        "osi",
    ] {
        let source = format!("vendor/uacpi/source/{name}.c");
        let object = out.join(format!("{name}.o"));
        let mut cc = Command::new(&clang);
        cc.arg("-std=c11")
            .arg("-O2")
            .arg("-ffreestanding")
            .arg("-fno-stack-protector")
            .arg("-DUACPI_USE_BUILTIN_STRING")
            .args(["-include", "dross_arch_hooks.h"])
            .arg("-Ivendor/uacpi/include")
            .args(&target_flags);
        run(cc.arg("-c").arg(&source).arg("-o").arg(&object));
        objects.push(object);
    }
    for source in ["shim.c", "sleep_control.c"] {
        let object = out.join(format!("{source}.o"));
        let mut cc = Command::new(&clang);
        cc.args([
            "-std=c11",
            "-O2",
            "-ffreestanding",
            "-fno-stack-protector",
            "-DUACPI_USE_BUILTIN_STRING",
            "-include",
            "dross_arch_hooks.h",
            "-Ivendor/uacpi/include",
        ])
        .args(&target_flags);
        run(cc.arg("-c").arg(source).arg("-o").arg(&object));
        objects.push(object);
    }
    let archive = out.join("libuacpi.a");
    run(Command::new(ar).arg("crs").arg(&archive).args(&objects));
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=uacpi");
    println!("cargo:rerun-if-changed=vendor/uacpi/source");
    println!("cargo:rerun-if-changed=vendor/uacpi/include");
    println!("cargo:rerun-if-changed=shim.c");
    println!("cargo:rerun-if-changed=sleep_control.c");
    println!("cargo:rerun-if-changed=dross_arch_hooks.h");
    println!("cargo:rerun-if-env-changed=CC");
    println!("cargo:rerun-if-env-changed=AR");
    println!("cargo:rerun-if-changed=../desktop/tools/cc-native-i586");
}
