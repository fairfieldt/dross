use std::{env, path::PathBuf, process::Command};

fn run(command: &mut Command) {
    let status = command.status().expect("start uACPI compiler");
    assert!(status.success(), "uACPI build failed: {command:?}");
}

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let target = env::var("TARGET").unwrap();
    let clang = env::var("CC").unwrap_or_else(|_| "clang".into());
    let ar = env::var("AR").unwrap_or_else(|_| {
        if std::path::Path::new("/opt/homebrew/opt/llvm/bin/llvm-ar").exists() {
            "/opt/homebrew/opt/llvm/bin/llvm-ar".into()
        } else {
            "ar".into()
        }
    });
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
            .arg("-fPIC")
            .arg("-fno-stack-protector")
            .arg("-DUACPI_USE_BUILTIN_STRING")
            .args(["-include", "dross_arch_hooks.h"])
            .arg("-Ivendor/uacpi/include");
        if target == "x86_64-unknown-none" {
            cc.args([
                "--target=x86_64-none-elf",
                "-mno-red-zone",
                "-mno-sse",
                "-mno-sse2",
                "-mno-mmx",
            ]);
        } else {
            cc.arg(format!("--target={target}"));
        }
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
            "-fPIC",
            "-fno-stack-protector",
            "-DUACPI_USE_BUILTIN_STRING",
            "-include",
            "dross_arch_hooks.h",
            "-Ivendor/uacpi/include",
        ]);
        if target == "x86_64-unknown-none" {
            cc.args([
                "--target=x86_64-none-elf",
                "-mno-red-zone",
                "-mno-sse",
                "-mno-sse2",
                "-mno-mmx",
            ]);
        } else {
            cc.arg(format!("--target={target}"));
        }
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
}
