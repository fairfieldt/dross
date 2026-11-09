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
    for name in ["qsort", "qsort_nr", "bsearch", "abs", "labs", "llabs"] {
        sources.push(musl.join(format!("src/stdlib/{name}.c")));
    }
    sources.push(musl.join("src/ctype/tolower.c"));
    let mut objects = Vec::new();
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
            "-fno-pic",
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
        if src.starts_with(&musl) {
            cmd.arg("-I").arg(musl.join("src/include"));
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
