use std::{env, fs, path::PathBuf, process::Command};
fn run(cmd: &mut Command) {
    assert!(
        cmd.status().expect("native C compiler").success(),
        "{cmd:?}"
    );
}
fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let includes = root.join("include");
    let zig: serde_json::Value =
        serde_json::from_slice(&Command::new("zig").arg("env").output().unwrap().stdout).unwrap();
    assert_eq!(
        zig["version"].as_str(),
        Some("0.14.1"),
        "the prototype pins Zig and bundled musl/libc++ sources"
    );
    let musl = PathBuf::from(zig["lib_dir"].as_str().unwrap()).join("libc/musl");
    let mut sources = vec![root.join("c/format.c")];
    for name in [
        "memchr",
        "memrchr",
        "memcmp",
        "strcmp",
        "strncmp",
        "strlen",
        "strnlen",
        "strcpy",
        "strncpy",
        "strchr",
        "strchrnul",
        "strrchr",
        "strstr",
        "strspn",
        "strcspn",
        "strpbrk",
        "strdup",
        "strndup",
        "strcat",
        "strncat",
        "strcasecmp",
        "strncasecmp",
        "strlcpy",
        "strlcat",
        "stpcpy",
        "stpncpy",
        "strtok",
        "strtok_r",
        "wmemchr",
    ] {
        sources.push(musl.join(format!("src/string/{name}.c")));
    }
    for name in [
        "qsort", "qsort_nr", "bsearch", "abs", "labs", "llabs", "div",
    ] {
        sources.push(musl.join(format!("src/stdlib/{name}.c")));
    }
    sources.push(musl.join("src/ctype/tolower.c"));
    let scanner = [
        "stdio/sscanf.c",
        "stdio/vsscanf.c",
        "stdio/vfscanf.c",
        "stdio/__uflow.c",
        "stdio/__toread.c",
        "internal/intscan.c",
        "internal/floatscan.c",
        "internal/shgetc.c",
        "stdlib/strtol.c",
        "stdlib/strtod.c",
    ];
    for name in scanner {
        sources.push(musl.join("src").join(name));
    }
    sources.push(root.join("c/scan.c"));
    sources.push(musl.join("src/multibyte/mbsinit.c"));
    for name in ["setjmp", "longjmp"] {
        let suffix = if arch == "riscv64" { "S" } else { "s" };
        sources.push(musl.join(format!("src/setjmp/{arch}/{name}.{suffix}")));
    }
    for name in [
        "isalnum", "isblank", "isdigit", "isxdigit", "isspace", "islower", "isascii", "toupper", "iscntrl",
        "ispunct",
    ] {
        sources.push(musl.join(format!("src/ctype/{name}.c")));
    }
    for name in [
        "scalbnl",
        "copysignl",
        "fabsl",
        "fmodl",
        "__fpclassify",
        "__fpclassifyl",
    ] {
        sources.push(musl.join(format!("src/math/{name}.c")));
    }
    let rounding: Vec<_> = [
        "rint",
        "rintf",
        "round",
        "roundf",
        "lrint",
        "lrintf",
        "llrint",
        "lround",
        "lroundf",
        "llround",
        "nearbyint",
        "nearbyintf",
    ]
    .into_iter()
    .map(|name| {
        let native = musl.join(format!("src/math/{arch}/{name}.c"));
        if native.is_file() {
            native
        } else {
            musl.join(format!("src/math/{name}.c"))
        }
    })
    .collect();
    sources.extend(rounding.iter().cloned());
    // These are CPU FP-environment operations, not Unix interfaces. The x86
    // musl leaf functions use the SysV red zone; native code keeps temporaries
    // on its explicit stack instead, as the Rust and C target flags require.
    let fenv = musl.join(format!(
        "src/fenv/{arch}/fenv.{}",
        if arch == "riscv64" { "S" } else { "s" }
    ));
    if arch == "x86_64" {
        let original = fs::read_to_string(&fenv).unwrap();
        assert_eq!(
            original.matches("-8(%rsp)").count(),
            8,
            "pinned musl fenv layout changed"
        );
        let patched = original
            .replace("feclearexcept:\n", "feclearexcept:\n\tpush %rax\n")
            .replace("feraiseexcept:\n", "feraiseexcept:\n\tpush %rax\n")
            .replace("-8(%rsp)", "(%rsp)")
            .replace(
                "1:\txor %eax,%eax\n\tret\n\n.global feraiseexcept",
                "1:\txor %eax,%eax\n\tpop %rcx\n\tret\n\n.global feraiseexcept",
            )
            .replace(
                "\txor %eax,%eax\n\tret\n\n.global __fesetround",
                "\txor %eax,%eax\n\tpop %rcx\n\tret\n\n.global __fesetround",
            );
        let native = out.join("fenv-native.s");
        fs::write(&native, patched).unwrap();
        sources.push(native);
    } else {
        sources.push(fenv);
    }
    sources.push(musl.join("src/fenv/fesetround.c"));
    sources.push(musl.join("src/fenv/feholdexcept.c"));
    sources.push(musl.join("src/time/__secs_to_tm.c"));
    for name in [
        "__tm_to_secs",
        "__year_to_secs",
        "__month_to_secs",
        "strftime",
    ] {
        sources.push(musl.join(format!("src/time/{name}.c")));
    }
    sources.push(musl.join("src/locale/langinfo.c"));
    sources.push(root.join("c/locale.c"));
    sources.push(root.join("c/clock.c"));
    let mut objects = Vec::new();
    // A driver module builds everything position-independent (vulkan-module/build.py); programs stay static.
    let flags = env::var("CARGO_ENCODED_RUSTFLAGS").unwrap_or_default();
    let pic = if flags.split('\x1f').any(|f| f.trim_start_matches("-C") == "relocation-model=pic") {
        "-fPIC"
    } else {
        "-fno-pic"
    };
    println!("cargo:rerun-if-env-changed=CARGO_ENCODED_RUSTFLAGS");
    for (index, src) in sources.iter().enumerate() {
        let object = out.join(format!("native-{index}.o"));
        let mut cmd = Command::new("zig");
        cmd.args([
            "cc",
            "-target",
            &format!("{arch}-linux-musl"),
            "-O2",
            "-fno-builtin",
            "-ffreestanding",
            "-fno-stack-protector",
            pic,
            "-femulated-tls",
            "-ffunction-sections",
            "-fdata-sections",
            "-D_GNU_SOURCE",
            "-I",
        ])
        .arg(&includes)
        .arg("-I")
        .arg(root.join("vendor/nanoprintf"))
        .arg("-I")
        .arg(musl.join("src/internal"))
        .arg("-I")
        .arg(musl.join("arch").join(&arch))
        .arg("-I")
        .arg(musl.join("arch/generic"))
        .arg("-include")
        .arg(musl.join("src/include/features.h"))
        .arg("-c")
        .arg(src)
        .arg("-o")
        .arg(&object);
        if scanner
            .iter()
            .any(|name| *src == musl.join("src").join(name))
            || src.ends_with("c/scan.c")
        {
            cmd.arg("-include").arg(root.join("c/scan-internal.h"));
            cmd.args([
                "-Dvfscanf=dross_scan_file",
                "-D__isoc99_vfscanf=dross_scan_file_iso",
                "-D__lockfile=dross_scan_lockfile",
                "-D__unlockfile=dross_scan_unlockfile",
                "-Dmbrtowc=dross_scan_mbrtowc",
            ]);
        }
        if src.starts_with(&musl) || src.ends_with("c/scan.c") {
            cmd.arg("-I").arg(musl.join("src/include"));
        }
        if src.ends_with("time/strftime.c") || src.ends_with("locale/langinfo.c") {
            cmd.arg("-include").arg(root.join("c/locale-internal.h"));
        }
        if rounding.contains(src) {
            // Mesa changes the FP control state. Keep musl's dynamic rounding
            // operations intact rather than compiling under round-to-nearest assumptions.
            cmd.args(["-frounding-math", "-ffp-contract=off"]);
        }
        if arch == "x86_64" {
            cmd.arg("-mno-red-zone");
        }
        run(&mut cmd);
        objects.push(object);
    }
    let archive = out.join("libdross_c.a");
    let _ = fs::remove_file(&archive);
    run(Command::new("zig")
        .args(["ar", "crs"])
        .arg(&archive)
        .args(objects));
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=dross_c");
    println!("cargo:rerun-if-changed=c");
    println!("cargo:rerun-if-changed=include");
    println!("cargo:rerun-if-changed=vendor");
    fs::write(
        out.join("sources.txt"),
        sources
            .iter()
            .map(|p| format!("{}\n", p.display()))
            .collect::<String>(),
    )
    .unwrap();
}
