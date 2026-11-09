//! `cargo xtask image PLATFORM --out DIR`, from dross/: builds a platform's image, with every step it needs, and
//! writes the boot artifacts and image.json (source, artifacts and their SHA-256) to DIR, a directory outside
//! target/ (on Voyage, /storage/results/NAME) that the hardware runner's manifest can name. Steps log to
//! DIR/build.log. README.md, "Building images", lists the platforms and what each needs.

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

const USAGE: &str = "usage: cargo xtask image PLATFORM --out DIR [OPTIONS] [-- ARGS]

  qemu     x86 QEMU: target/esp as DIR/esp. --init-conf FILE (default the kernel's own)
  indite   Mac Pro. With --init-conf FILE: a finite check image for the indite-check profile, booting from the
           Oscar disk; --disk DIR gives the files for /dross-run on it, --module NAME=FILE more boot modules.
           Without: the desktop's boot image (desktop/tools/boot-image.py), whose programs ship.py installs.
  deck     Steam Deck desktop: deck/build-desktop.py with ARGS (its --help lists them)
  five     HiFive Unmatched desktop: kernel.Image and desktop.bundle. --quake-data DIR (pak0.pak), --test for the
           bundle with a seat on the serial console
  aarch64  AArch64 QEMU virt or OnePlus 6T desktop: aarch64/build-desktop.py with ARGS

  --source SHA  the tree's commit (default: git rev-parse HEAD; required where the tree has no .git)";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("xtask: {e}");
            ExitCode::FAILURE
        }
    }
}

type Result<T> = std::result::Result<T, String>;

struct Options {
    platform: String,
    out: PathBuf,
    source: String,
    init_conf: Option<PathBuf>,
    disk: Option<PathBuf>,
    modules: Vec<(String, PathBuf)>,
    quake_data: Option<PathBuf>,
    test: bool,
    rest: Vec<String>,
}

fn parse(args: &[String]) -> Result<Options> {
    let (Some("image"), Some(platform)) = (args.first().map(String::as_str), args.get(1)) else { return Err(USAGE.into()) };
    let mut o = Options { platform: platform.clone(), out: PathBuf::new(), source: String::new(), init_conf: None, disk: None,
                          modules: Vec::new(), quake_data: None, test: false, rest: Vec::new() };
    let mut out = None;
    let mut source = None;
    let mut i = 2;
    while i < args.len() {
        let value = |i: usize| args.get(i + 1).cloned().ok_or_else(|| format!("{} needs a value\n\n{USAGE}", args[i]));
        match args[i].as_str() {
            "--out" => out = Some(PathBuf::from(value(i)?)),
            "--source" => source = Some(value(i)?),
            "--init-conf" => o.init_conf = Some(absolute(&value(i)?)?),
            "--disk" => o.disk = Some(absolute(&value(i)?)?),
            "--quake-data" => o.quake_data = Some(absolute(&value(i)?)?),
            "--module" => {
                let item = value(i)?;
                let (name, file) = item.split_once('=').ok_or("--module takes NAME=FILE")?;
                o.modules.push((name.into(), absolute(file)?));
            }
            "--test" => {
                o.test = true;
                i += 1;
                continue;
            }
            "--" => {
                o.rest = args[i + 1..].to_vec();
                break;
            }
            other => return Err(format!("unknown option {other}\n\n{USAGE}")),
        }
        i += 2;
    }
    let out = out.ok_or_else(|| format!("--out is required\n\n{USAGE}"))?;
    fs::create_dir_all(out.parent().unwrap_or(Path::new("."))).map_err(|e| e.to_string())?;
    o.out = out.parent().map(|p| p.canonicalize()).transpose().map_err(|e| e.to_string())?.unwrap_or_default().join(out.file_name().ok_or("--out needs a name")?);
    if o.out.components().any(|c| c.as_os_str() == "target") {
        return Err("--out must be retained, outside target/".into());
    }
    o.source = match source {
        Some(s) => s,
        None => git_head()?,
    };
    if o.source.len() != 40 || !o.source.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) {
        return Err("--source must be a full commit".into());
    }
    Ok(o)
}

fn absolute(path: &str) -> Result<PathBuf> {
    Path::new(path).canonicalize().map_err(|e| format!("{path}: {e}"))
}

/// dross/, where the build steps run.
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

fn git_head() -> Result<String> {
    let out = Command::new("git").args(["rev-parse", "HEAD"]).current_dir(root()).output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err("no git tree here: pass --source".into());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().into())
}

struct Build {
    o: Options,
    root: PathBuf,
    log: PathBuf,
    steps: Vec<String>,
}

impl Build {
    /// Runs one step from dross/, its output in build.log.
    fn run(&mut self, program: &str, args: &[&str], env: &[(&str, &str)]) -> Result<()> {
        let line = format!("{} {}{}", env.iter().map(|(k, v)| format!("{k}={v} ")).collect::<String>(), program, args.iter().map(|a| format!(" {a}")).collect::<String>());
        eprintln!("xtask: {line}");
        self.steps.push(line.clone());
        let mut log = fs::OpenOptions::new().create(true).append(true).open(&self.log).map_err(|e| e.to_string())?;
        writeln!(log, "\n$ {line}").map_err(|e| e.to_string())?;
        let mut command = Command::new(program);
        // What `cargo xtask` itself runs under (rustup's toolchain choice, this package's variables) isn't the
        // steps': each picks its own toolchain (netstack3's rust-toolchain.toml), as from a shell.
        for (key, _) in std::env::vars_os() {
            let key = key.to_string_lossy();
            if ["RUSTUP_TOOLCHAIN", "RUST_RECURSION_COUNT", "RUSTC", "RUSTDOC", "CARGO", "CARGO_PRIMARY_PACKAGE"].contains(&key.as_ref())
                || ["CARGO_PKG_", "CARGO_MANIFEST_", "CARGO_CRATE_", "CARGO_BIN_"].iter().any(|p| key.starts_with(p))
            {
                command.env_remove(key.as_ref());
            }
        }
        let status = command.args(args).envs(env.iter().copied()).current_dir(&self.root)
            .stdout(log.try_clone().map_err(|e| e.to_string())?).stderr(log).stdin(Stdio::null())
            .status().map_err(|e| format!("{program}: {e}"))?;
        if !status.success() {
            return Err(format!("`{line}` failed ({status}); see {}", self.log.display()));
        }
        Ok(())
    }

    fn copy(&self, from: &str, to: &str) -> Result<PathBuf> {
        let dest = self.o.out.join(to);
        fs::copy(self.root.join(from), &dest).map_err(|e| format!("{from}: {e}"))?;
        Ok(dest)
    }
}

fn run(args: &[String]) -> Result<()> {
    let o = parse(args)?;
    if o.out.exists() {
        return Err(format!("{} exists: each build gets a new directory", o.out.display()));
    }
    fs::create_dir_all(&o.out).map_err(|e| e.to_string())?;
    let log = o.out.join("build.log");
    let mut b = Build { root: root(), log, steps: Vec::new(), o };
    let (profile, artifacts) = match b.o.platform.as_str() {
        "qemu" => qemu(&mut b)?,
        "indite" => indite(&mut b)?,
        "deck" => deck(&mut b)?,
        "five" => five(&mut b)?,
        "aarch64" => aarch64(&mut b)?,
        other => return Err(format!("unknown platform {other}\n\n{USAGE}")),
    };
    let mut files = BTreeMap::new();
    for path in &artifacts {
        let name = path.strip_prefix(&b.o.out).unwrap_or(path).display().to_string();
        files.insert(name, json!({"bytes": fs::metadata(path).map_err(|e| e.to_string())?.len(), "sha256": sha256(path)?}));
    }
    let record = json!({"platform": b.o.platform, "source": b.o.source, "profile": profile, "artifacts": files,
                        "command": args, "steps": b.steps});
    fs::write(b.o.out.join("image.json"), serde_json::to_string_pretty(&record).unwrap() + "\n").map_err(|e| e.to_string())?;
    println!("{}", serde_json::to_string_pretty(&record).unwrap());
    Ok(())
}

fn sha256(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn qemu(b: &mut Build) -> Result<(Value, Vec<PathBuf>)> {
    b.run("./build-linux.sh", &[], &[])?;
    let conf = b.o.init_conf.as_ref().map(|p| p.display().to_string());
    let mut env = vec![("PROFILE", "release")];
    if let Some(conf) = &conf {
        env.push(("INIT_CONF", conf));
    }
    b.run("./build.sh", &[], &env)?;
    let esp = b.o.out.join("esp");
    b.run("cp", &["-R", "target/esp", &esp.display().to_string()], &[])?;
    Ok((json!(null), vec![esp.join("EFI/BOOT/BOOTX64.EFI"), esp.join("dross.elf")]))
}

fn indite(b: &mut Build) -> Result<(Value, Vec<PathBuf>)> {
    // What an Indite boot starts besides the core: its filesystem, Ethernet and network services.
    b.run("./build-linux.sh", &[], &[])?;
    b.run("python3", &["unix/build.py"], &[])?;
    let Some(conf) = b.o.init_conf.clone() else {
        if b.o.disk.is_some() || !b.o.modules.is_empty() {
            return Err("--disk and --module are for a check image (--init-conf)".into());
        }
        let out = b.o.out.display().to_string();
        b.run("python3", &["desktop/tools/boot-image.py", "indite", &out], &[])?;
        return Ok((json!("indite-boot"), vec![b.o.out.join("BOOTX64.EFI")]));
    };
    b.run("cargo", &["build", "-p", "fsd", "--release", "--target", "x86_64-unknown-none"], &[])?;
    let marked = marked(&fs::read_to_string(&conf).map_err(|e| e.to_string())?, &b.o.source)?;
    let init = b.o.out.join("init.conf");
    fs::write(&init, marked).map_err(|e| e.to_string())?;
    let work = b.root.join("target/xtask-indite");
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let empty = work.join("empty.tar");
    fs::write(&empty, [0u8; 1024]).map_err(|e| e.to_string())?;
    let mut modules = vec![("fsd".to_string(), b.root.join("target/x86_64-unknown-none/release/fsd")),
                           ("ethd".to_string(), b.root.join("target/linux/ethd")),
                           ("unix-netd".to_string(), b.root.join("unix/target/esp/modules/unix-netd"))];
    modules.extend(b.o.modules.iter().cloned());
    let mut args = vec!["stage-image.py".to_string(), "--out".into(), work.join("image").display().to_string(), "--init-conf".into(),
                        init.display().to_string(), "--rootfs".into(), empty.display().to_string(), "--features".into(), "unix".into()];
    args.extend(modules.iter().map(|(n, f)| format!("--module={n}={}", f.display())));
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    b.run("python3", &args, &[])?;
    let mut artifacts = vec![b.copy("target/xtask-indite/image/BOOTX64.EFI", "BOOTX64.EFI")?, init];
    b.copy("target/xtask-indite/image/manifest.json", "modules.json")?;
    if let Some(disk) = &b.o.disk {
        let tar = b.o.out.join("disk.tar");
        disk_archive(disk, &tar)?;
        artifacts.push(tar);
    }
    Ok((json!("indite-check"), artifacts))
}

/// The check image's init.conf, with the source marker once the Oscar disk is the root, where /bin/busybox is.
fn marked(conf: &str, source: &str) -> Result<String> {
    let mut lines: Vec<String> = conf.lines().map(String::from).collect();
    let roots: Vec<usize> = lines.iter().enumerate().filter(|(_, l)| l.split_whitespace().next() == Some("root")).map(|(i, _)| i).collect();
    if roots.len() != 1 {
        return Err("the init.conf needs one `root` line: Indite check images boot from the Oscar disk".into());
    }
    if lines.last().map(|l| l.trim()) != Some("reboot") {
        return Err("the init.conf must end with `reboot`, so the run returns to Linux".into());
    }
    if conf.contains("DROSS_SOURCE_SHA=") {
        return Err("the init.conf already has a source marker".into());
    }
    lines.insert(roots[0] + 1, format!("check /bin/busybox 0 echo DROSS_SOURCE_SHA={source}"));
    Ok(lines.join("\n") + "\n")
}

/// A flat USTAR archive of the directory's regular files, mode 755, owned by root, without times: what the
/// runner puts in /dross-run on the Oscar disk (stability/mac_check.py).
fn disk_archive(dir: &Path, out: &Path) -> Result<()> {
    let mut names: Vec<PathBuf> = fs::read_dir(dir).map_err(|e| e.to_string())?.map(|e| e.map(|e| e.path())).collect::<std::io::Result<_>>().map_err(|e| e.to_string())?;
    names.sort();
    let mut tar = Vec::new();
    for path in names {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let meta = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        let plain = name.len() <= 99 && name != ".owner" && name.bytes().next().is_some_and(|c| c.is_ascii_alphanumeric())
            && name.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c));
        if !meta.is_file() || !plain {
            return Err(format!("disk files must be regular files with plain names: {name}"));
        }
        let data = fs::read(&path).map_err(|e| e.to_string())?;
        tar.extend(tar_header(&name, data.len() as u64));
        tar.extend(&data);
        tar.resize(tar.len().next_multiple_of(512), 0);
    }
    tar.resize(tar.len() + 1024, 0);
    fs::write(out, tar).map_err(|e| e.to_string())
}

fn tar_header(name: &str, size: u64) -> [u8; 512] {
    let mut h = [0u8; 512];
    let field = |h: &mut [u8; 512], at: usize, value: &[u8]| h[at..at + value.len()].copy_from_slice(value);
    field(&mut h, 0, name.as_bytes());
    field(&mut h, 100, b"0000755\0");
    field(&mut h, 108, b"0000000\0");
    field(&mut h, 116, b"0000000\0");
    field(&mut h, 124, format!("{size:011o}\0").as_bytes());
    field(&mut h, 136, b"00000000000\0");
    h[156] = b'0';
    field(&mut h, 257, b"ustar\x0000");
    field(&mut h, 148, b"        ");
    let sum: u32 = h.iter().map(|&c| c as u32).sum();
    field(&mut h, 148, format!("{sum:06o}\0 ").as_bytes());
    h
}

fn deck(b: &mut Build) -> Result<(Value, Vec<PathBuf>)> {
    let mut args = vec!["deck/build-desktop.py".to_string(), "--source-sha".into(), b.o.source.clone()];
    args.extend(b.o.rest.iter().cloned());
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    b.run("python3", &args, &[])?;
    let efi = b.copy("target/deck-desktop/DROSS.EFI", "DROSS.EFI")?;
    b.copy("target/deck-desktop/manifest.json", "manifest.json")?;
    Ok((json!("deck-boot"), vec![efi]))
}

fn five(b: &mut Build) -> Result<(Value, Vec<PathBuf>)> {
    let data = b.o.quake_data.clone().ok_or("five needs --quake-data DIR, holding the player's pak0.pak")?;
    // Mesa r600 for RISC-V, built once per tree from pinned sources (desktop/gpu/build-mesa-rv64.sh).
    let mesa = b.root.join("target/mesa-riscv64-install");
    if !mesa.join("usr/lib/libgallium-25.1.9.so").exists() {
        let dest = mesa.display().to_string();
        b.run("sh", &["desktop/gpu/build-mesa-rv64.sh", &dest], &[("DROSS_LINUX_ARCH", "riscv64")])?;
    }
    b.run("python3", &["unix/build.py", "--arch", "riscv64"], &[])?;
    b.run("python3", &["linux/python/fetch-alpine.py", "--arch", "riscv64"], &[])?;
    let (mesa, data, source) = (mesa.display().to_string(), data.display().to_string(), b.o.source.clone());
    let env = [("MESA", mesa.as_str()), ("QUAKE_DATA", data.as_str()), ("DROSS_SOURCE_SHA", source.as_str()), ("DROSS_BUILD_SHA", source.as_str())];
    b.run("python3", if b.o.test { &["rv64/build-desktop.py", "--test"] } else { &["rv64/build-desktop.py"] }, &env)?;
    let image = b.copy("target/dross-rv64-rv-desktop.Image", "kernel.Image")?;
    let bundle = b.copy(if b.o.test { "target/rv64-gl/desktop-board-test-bundle" } else { "target/rv64-gl/desktop-bundle" }, "desktop.bundle")?;
    Ok((json!("five-boot"), vec![image, bundle]))
}

fn aarch64(b: &mut Build) -> Result<(Value, Vec<PathBuf>)> {
    let out = b.o.out.join("image").display().to_string();
    let mut args = vec!["aarch64/build-desktop.py".to_string(), "--out".into(), out, "--source-sha".into(), b.o.source.clone()];
    args.extend(b.o.rest.iter().cloned());
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let source = b.o.source.clone();
    b.run("python3", &args, &[("DROSS_SOURCE_SHA", &source), ("DROSS_BUILD_SHA", &source)])?;
    let image = b.o.out.join("image");
    Ok((json!("phone-boot"), ["kernel.Image", "desktop.bundle", "data.img", "manifest.json"].iter().map(|n| image.join(n)).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_marker_follows_the_root() {
        let conf = "channel a\nroot rootfs rootup 60000\nwait netready 15000\nreboot\n";
        let marked = marked(conf, &"a".repeat(40)).unwrap();
        assert_eq!(marked.lines().nth(2), Some(format!("check /bin/busybox 0 echo DROSS_SOURCE_SHA={}", "a".repeat(40)).as_str()));
        assert!(super::marked("root r r 1\nsleep 1\n", &"a".repeat(40)).is_err());
        assert!(super::marked("sleep 1\nreboot\n", &"a".repeat(40)).is_err());
    }

    #[test]
    fn disk_archive_is_flat_and_plain() {
        let dir = std::env::temp_dir().join(format!("xtask-disk-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("gpud"), b"elf").unwrap();
        let tar = dir.with_extension("tar");
        disk_archive(&dir, &tar).unwrap();
        let bytes = fs::read(&tar).unwrap();
        assert_eq!(&bytes[..4], b"gpud");
        assert_eq!(&bytes[257..263], b"ustar\0");
        assert_eq!(&bytes[512..515], b"elf");
        assert_eq!(bytes.len(), 512 + 512 + 1024);
        fs::create_dir(dir.join("sub")).unwrap();
        assert!(disk_archive(&dir, &tar).is_err());
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_file(&tar);
    }
}
