//! Builds the unchanged hostap RSN supplicant (vendor/hostap2.12/SOURCES) and the bridge in shim/ for the target, as
//! driver/wifi built them first. Host builds add the authenticator fixtures the tests use.
use std::{env, path::Path, path::PathBuf, process::Command};
fn run(command: &mut Command) {
    let status = command.status().expect("run the C compiler or archiver");
    assert!(status.success(), "command failed: {command:?}");
}
fn main() {
    println!("cargo:rerun-if-changed=shim");
    println!("cargo:rerun-if-changed=vendor");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let target = env::var("TARGET").unwrap();
    let clang = env::var("CC").unwrap_or_else(|_| "clang".into());
    let ar = env::var("AR").unwrap_or_else(|_| {
        if Path::new("/opt/homebrew/opt/llvm/bin/llvm-ar").exists() { "/opt/homebrew/opt/llvm/bin/llvm-ar".into() } else { "ar".into() }
    });
    let sources = std::fs::read_to_string("vendor/hostap2.12/SOURCES").unwrap();
    let mut files: Vec<String> = sources.lines().map(|p| format!("vendor/hostap2.12/{p}")).collect();
    files.extend(["shim/entry.c".into(), "shim/format.c".into()]);
    let freestanding = target.ends_with("-none");
    if !freestanding {
        files.push("shim/test-fixtures.c".into());
    }
    let mut objects = Vec::new();
    for source in files {
        let object = out.join(format!("{}.o", source.replace('/', "_")));
        let mut command = Command::new(&clang);
        command.args([
            "-c", "-O2", "-ffreestanding", "-fno-stack-protector", "-fno-builtin", "-fno-strict-aliasing",
            "-ffunction-sections", "-fdata-sections",
            "-DOS_NO_C_LIB_DEFINES", "-DCONFIG_NO_STDOUT_DEBUG", "-DCONFIG_NO_WPA_MSG", "-DCONFIG_NO_TKIP",
            "-DCONFIG_NO_RC4", "-DCONFIG_NO_WEP", "-DCONFIG_NO_RANDOM_POOL", "-DCONFIG_SHA256", "-DCONFIG_CRYPTO_INTERNAL",
            "-DINCLUDES_H", "-Dvsnprintf=deck_rsn_vsnprintf", "-Dabort=deck_rsn_abort", "-Dfree=os_free",
            "-include", "shim/includes.h",
            "-Ivendor/hostap2.12/src", "-Ivendor/hostap2.12/src/utils", "-Ishim", "-Ivendor/nanoprintf",
            "-Wno-macro-redefined",
        ]);
        match target.as_str() {
            "x86_64-unknown-none" => { command.args(["--target=x86_64-unknown-none-elf", "-mno-red-zone", "-mno-sse", "-mno-sse2"]); }
            // No FP/SIMD registers in native programs' C, as in the kernel's.
            "aarch64-unknown-none" => { command.args(["--target=aarch64-unknown-none-elf", "-mgeneral-regs-only"]); }
            _ => {}
        }
        run(command.arg(&source).arg("-o").arg(&object));
        objects.push(object);
    }
    let archive = out.join("libwifi_supplicant.a");
    let _ = std::fs::remove_file(&archive);
    run(Command::new(ar).arg("crs").arg(&archive).args(&objects));
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=wifi_supplicant");
}
