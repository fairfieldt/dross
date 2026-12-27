use std::{env, fs, path::PathBuf, process::Command};
fn main() {
    let dir = env::var("CARGO_MANIFEST_DIR").unwrap();
    println!("cargo:rustc-link-arg-bins=-T{dir}/../user.ld");
    println!("cargo:rerun-if-changed=../user.ld");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let target = env::var("TARGET").unwrap();
    // A native target's C: Zig's target for it, and what holds the code to the instructions and ABI its Rust has.
    // 32-bit x86 is the Pentium of i586/i586-unknown-none.json; Zig's own baseline there has SSE2 and CMOV.
    // The 68040 target uses the bare-metal GNU m68k compiler (Zig has no m68k backend) and is big-endian.
    let m68k = target.contains("m68k") || target.contains("68040");
    let zig: Option<(&str, &[&str])> = match target.as_str() {
        "x86_64-unknown-none" => Some(("x86_64-linux-musl", &["-mno-red-zone"])),
        "riscv64gc-unknown-none-elf" => Some(("riscv64-linux-musl", &["-mcpu=generic_rv64+m+a+f+d+c", "-mabi=lp64d"])),
        "aarch64-unknown-none" => Some(("aarch64-linux-musl", &[])),
        "i586-unknown-none" => Some(("x86-linux-musl", &["-mcpu=pentium"])),
        _ if m68k => None,
        _ => None,
    };
    let freestanding = zig.is_some() || m68k;
    // lwext4's block cache, in blocks of up to 4 KiB (src/lwext4.rs keeps their memory, by the same count): 32 MiB,
    // or 4 MiB on a 32-bit machine.
    let cache = if env::var("CARGO_CFG_TARGET_POINTER_WIDTH").unwrap() == "32" { 1024 } else { 8192 };
    let mut objects = Vec::new();
    let mut sources: Vec<_> = fs::read_dir("vendor/lwext4/src")
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.extension().is_some_and(|s| s == "c")
                && !matches!(
                    p.file_stem().unwrap().to_str().unwrap(),
                    "ext4_mbr" | "ext4"
                )
        })
        .collect();
    sources.sort();
    sources.push("c/adapter.c".into());
    if freestanding {
        sources.push("c/libc.c".into());
    }
    for src in sources {
        let object = out.join(src.file_stem().unwrap()).with_extension("o");
        let mut cmd = Command::new(if m68k {
            "m68k-elf-gcc"
        } else if freestanding {
            "zig"
        } else {
            "cc"
        });
        if let Some((zig_target, flags)) = zig {
            cmd.args(["cc", "-target", zig_target, "-ffreestanding", "-fno-stack-protector", "-fno-pic"]).args(flags);
        }
        if m68k {
            cmd.args(["-m68040", "-msoft-float", "-ffreestanding", "-fno-stack-protector", "-fno-pic", "-fno-pie"]);
        }
        cmd.args([
            "-O2",
            "-std=gnu11",
            "-DCONFIG_USE_DEFAULT_CFG=1",
            "-DCONFIG_HAVE_OWN_ERRNO=1",
            "-DCONFIG_DEBUG_PRINTF=0",
            "-DCONFIG_DEBUG_ASSERT=0",
            &format!("-DCONFIG_BLOCK_DEV_CACHE_SIZE={cache}"),
            "-DCONFIG_MAX_TRUNCATE_SIZE=1048576",
        ]);
        if m68k {
            cmd.arg("-DCONFIG_BIG_ENDIAN=1");
            cmd.arg("-Ic/freestanding");
        }
        cmd.args([
            "-Ivendor/lwext4/include",
            "-Ic/include",
            "-c",
        ])
        .arg(&src)
        .arg("-o")
        .arg(&object);
        assert!(
            cmd.status()
                .expect("C compiler (Zig required for native fsd)")
                .success(),
            "compile {}",
            src.display()
        );
        objects.push(object);
    }
    let archive = out.join("liblwext4.a");
    if archive.exists() {
        fs::remove_file(&archive).unwrap();
    }
    let mut ar = Command::new(if m68k { "m68k-elf-ar" } else if freestanding { "zig" } else { "ar" });
    if freestanding && !m68k {
        ar.arg("ar");
    }
    ar.arg("crs").arg(&archive).args(&objects);
    assert!(ar.status().unwrap().success());
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=lwext4");
    println!("cargo:rerun-if-changed=vendor/lwext4");
    println!("cargo:rerun-if-changed=c");
    println!("cargo:rerun-if-changed=build.rs");
}
