use std::{
    env,
    path::{Path, PathBuf},
    process::Command,
};
fn run(command: &mut Command) {
    let status = command.status().expect("run Wi-Fi C compiler/generator");
    assert!(status.success(), "Wi-Fi command failed: {command:?}");
}
fn main() {
    println!("cargo:rerun-if-changed=linux");
    println!("cargo:rerun-if-changed=shim");
    println!("cargo:rerun-if-changed=../supplicant/shim");
    println!("cargo:rerun-if-changed=../supplicant/vendor");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let source = out.join("radio.c");
    let object = out.join("radio.o");
    run(Command::new("python3").args(["shim/generate.py"]).arg(&source));
    let target = env::var("TARGET").unwrap();
    let clang = env::var("CC").unwrap_or_else(|_| "clang".into());
    let mut command = Command::new(&clang);
    command.args([
        "-c",
        "-O2",
        "-ffreestanding",
        "-fno-stack-protector",
        "-fno-strict-aliasing",
        "-fno-builtin",
        "-ftrivial-auto-var-init=zero",
        "-ffunction-sections",
        "-fdata-sections",
        "-Wno-unused-value",
        "-Wno-macro-redefined",
        "-Wno-shift-count-overflow",
        "-Ishim",
    ]);
    if target == "x86_64-unknown-none" {
        command.args(["--target=x86_64-unknown-none-elf", "-mno-red-zone", "-mno-sse", "-mno-sse2"]);
    }
    command.arg(&source).arg("-o").arg(&object);
    run(&mut command);
    let archive = out.join("libdeck_radio.a");
    let _ = std::fs::remove_file(&archive);
    let ar = env::var("AR").unwrap_or_else(|_| {
        if Path::new("/opt/homebrew/opt/llvm/bin/llvm-ar").exists() {
            "/opt/homebrew/opt/llvm/bin/llvm-ar".into()
        } else {
            "ar".into()
        }
    });
    run(Command::new(&ar).arg("crs").arg(&archive).arg(&object));
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=deck_radio");
    let power_source = out.join("txpower.c");
    let power_object = out.join("txpower.o");
    run(Command::new("python3").args(["shim/txpower/generate.py"]).arg(&power_source));
    let mut command = Command::new(&clang);
    command.args([
        "-c",
        "-O2",
        "-ffreestanding",
        "-fno-stack-protector",
        "-fno-builtin",
        "-fno-strict-aliasing",
        "-ffunction-sections",
        "-fdata-sections",
        "-Ishim/txpower",
        "-Wno-pointer-sign",
        "-Wno-unused-value",
        "-Wno-macro-redefined",
    ]);
    if target == "x86_64-unknown-none" {
        command.args(["--target=x86_64-unknown-none-elf", "-mno-red-zone", "-mno-sse", "-mno-sse2"]);
    }
    run(command.arg(&power_source).arg("-o").arg(&power_object));
    run(Command::new(&ar).arg("crs").arg(&archive).arg(&power_object));
    let rfk_source = out.join("rfk.c");
    let rfk_object = out.join("rfk.o");
    run(Command::new("python3").args(["shim/rfk/generate.py"]).arg(&rfk_source));
    let mut command = Command::new(&clang);
    command.args([
        "-c",
        "-O2",
        "-ffreestanding",
        "-fno-stack-protector",
        "-fno-builtin",
        "-fno-strict-aliasing",
        "-ftrivial-auto-var-init=zero",
        "-ffunction-sections",
        "-fdata-sections",
        "-Ishim/rfk",
        "-Wno-unused-value",
        "-Wno-macro-redefined",
    ]);
    if target == "x86_64-unknown-none" {
        command.args(["--target=x86_64-unknown-none-elf", "-mno-red-zone", "-mno-sse", "-mno-sse2"]);
    }
    run(command.arg(&rfk_source).arg("-o").arg(&rfk_object));
    run(Command::new(&ar).arg("crs").arg(&archive).arg(&rfk_object));
    if target != "x86_64-unknown-none" {
        let tx_source = out.join("tx-oracle.c");
        let tx_object = out.join("tx-oracle.o");
        run(Command::new("python3").args(["shim/tx/generate.py"]).arg(&tx_source));
        run(Command::new(&clang)
            .args(["-c", "-O2", "-ffreestanding", "-fno-builtin"])
            .arg(&tx_source)
            .arg("-o")
            .arg(&tx_object));
        run(Command::new(&ar).arg("crs").arg(&archive).arg(&tx_object));
    }
    let mut rsn_objects = Vec::new();
    let sources = std::fs::read_to_string("../supplicant/vendor/hostap2.12/SOURCES").unwrap();
    let mut rsn_sources: Vec<String> = sources.lines().map(|p| format!("../supplicant/vendor/hostap2.12/{p}")).collect();
    rsn_sources.extend(["../supplicant/shim/entry.c".into(), "../supplicant/shim/format.c".into()]);
    if target != "x86_64-unknown-none" {
        rsn_sources.push("../supplicant/shim/test-fixtures.c".into());
    }
    for source in rsn_sources {
        let object = out.join(format!("{}.o", source.replace('/', "_")));
        let mut command = Command::new(&clang);
        command.args([
            "-c",
            "-O2",
            "-ffreestanding",
            "-fno-stack-protector",
            "-fno-builtin",
            "-fno-strict-aliasing",
            "-ffunction-sections",
            "-fdata-sections",
            "-DOS_NO_C_LIB_DEFINES",
            "-DCONFIG_NO_STDOUT_DEBUG",
            "-DCONFIG_NO_WPA_MSG",
            "-DCONFIG_NO_TKIP",
            "-DCONFIG_NO_RC4",
            "-DCONFIG_NO_WEP",
            "-DCONFIG_NO_RANDOM_POOL",
            "-DCONFIG_SHA256",
            "-DCONFIG_CRYPTO_INTERNAL",
            "-DINCLUDES_H",
            "-Dvsnprintf=deck_rsn_vsnprintf",
            "-Dabort=deck_rsn_abort",
            "-Dfree=os_free",
            "-include",
            "../supplicant/shim/includes.h",
            "-I../supplicant/vendor/hostap2.12/src",
            "-I../supplicant/vendor/hostap2.12/src/utils",
            "-I../supplicant/shim",
            "-I../supplicant/vendor/nanoprintf",
            "-Wno-macro-redefined",
        ]);
        if target == "x86_64-unknown-none" {
            command.args(["--target=x86_64-unknown-none-elf", "-mno-red-zone", "-mno-sse", "-mno-sse2"]);
        }
        run(command.arg(&source).arg("-o").arg(&object));
        rsn_objects.push(object);
    }
    let rsn_archive = out.join("libdeck_rsn.a");
    let _ = std::fs::remove_file(&rsn_archive);
    run(Command::new(ar).arg("crs").arg(&rsn_archive).args(&rsn_objects));
    println!("cargo:rustc-link-lib=static=deck_rsn");
}
