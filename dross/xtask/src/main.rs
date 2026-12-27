//! `cargo xtask image PLATFORM --out DIR`, from dross/: builds a platform's image, with every step it needs, and
//! writes the boot artifacts and image.json (source, artifacts and their SHA-256) to DIR, a directory outside
//! target/ that the hardware runner's manifest can name, here or as HOST:DIR. Steps log to
//! DIR/build.log. README.md, "Building images", lists the platforms and what each needs.

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

mod esp;

const USAGE: &str = "usage: cargo xtask build|install|run|stop|status TARGET   (platforms.toml; the everyday commands)
       cargo xtask image PLATFORM --out DIR [OPTIONS] [-- ARGS]

  qemu     x86 QEMU: target/esp as DIR/esp. --init-conf FILE (default the kernel's own)
  native-gpu  Isolated native gpud hardware/CPU control image
  indite   Mac Pro desktop, DIR/DROSS.EFI: desktop/tools/build-mac-desktop.py with ARGS (--check: the GPU checks)
  deck     Steam Deck desktop, DIR/DROSS.EFI: deck/build-desktop.py with ARGS (--check --quake-data DIR: the GPU
           checks and Quake's timedemo)
           full named SD: -- --sd-data --boot-return-policy FILE (plus desktop inputs)
  q800     Motorola 68040 Oscar desktop on QEMU Quadra 800: DIR/kernel.elf and DIR/boot.bundle (--test: GNU hardware smoke)
  vaio-q800  The shared q800 68040 image wrapped by the pinned Crusoe TM5800 VAIO runtime: DIR/vaio-q800.elf + manifest
           and kernel.elf/boot.bundle (-- --crusoe-runtime-archive FILE --wdt-sec N --q800-disk-bytes N
           [--q800-disk-file NAME])
  five     HiFive Unmatched desktop, the one desktop graph: kernel.Image and desktop.bundle from
           rv64/build-graph.py --platform five. --quake-data DIR (pak0.pak); ARGS go to rv64/build-graph.py
  five-vm  Five's desktop graph on QEMU virt (rv64/build-graph.py --platform five-vm): kernel.Image, desktop.bundle and
           data.img, for rv64/run-graph.py (TCG on an x86_64 host, never the Mac). --quake-data DIR
  vaio     Sony VAIO PCG-C1MSX desktop (32-bit x86, a Pentium's instructions, 112 MB), the one desktop graph: kernel
           (Multiboot), desktop.bundle, data.img and GRUB's g2ldr and g2ldr.mbr from i586/build-graph.py --platform vaio,
           for vaio/xp.py install
  vaio-vm  The VAIO's graph on QEMU's pc machine (i586/build-graph.py --platform vaio-vm): also disk.img, which a BIOS
           boots (GRUB), for i586/run-vm.py (KVM on an x86_64 Linux host, never the Mac)
  aarch64  AArch64 QEMU virt or OnePlus 6T desktop: aarch64/build-desktop.py with ARGS; builds its Mesa once per tree
           (MESA names another)
  phone    OnePlus 6 or 6T touch shell, DIR/image/dross-BOARD.img: phone/shell_image.py with ARGS (--stock DTB
           --mainline DTB --board-dir DIR; --probe MS for a test image, --bluetooth IMAGE)
  hoki     Fossil Gen 6 (SDM429W) Oscar watch image, DIR/dross-hoki.img: watch/build_hoki.py (--qemu for QEMU virt)
  x86-vm   x86 QEMU desktop (q35, Intel IOMMU, e1000, NVMe, xHCI, HDA): DIR/DROSS.EFI, DIR/esp.img and DIR/data.img, from
           desktop/tools/build-x86-vm.py with ARGS; run it with desktop/tools/run-x86-vm.py DIR on an x86_64 host with KVM
  hallow   M2 MacBook Air desktop: kernel.Image and desktop.bundle, always the whole machine and the whole catalog: the
           AGX owner, the Honeykrisp driver module, the compositor on the GPU and the native vkQuake
           (desktop/gpu/build-m2.py --quake), Wi-Fi and Bluetooth, speaker audio (its safety model built from the
           pinned speakersafetyd by toolchain/speaker-safety/build-native.py),
           the microphones, the camera, the display service, and the Servo browser. --quake-data DIR (pak0.pak). ARGS go to
           aarch64/apple/desktop.py (--hostname NAME if not hallow, its storage options, --dcp-settings SETTINGS
           for the display service, its checks such as --mic-check [MS], --wifi-check, --camera-check); --gpu-check runs
           oscar-vkcheck at boot; --quake-timedemo makes Quake run `timedemo demo1` when it starts (with -- --start quake);
           camera checks run through the camera service (--camera-check [SETTINGS])

  --source SHA  the tree's commit (default: git rev-parse HEAD; required where the tree has no .git)
  --browser ELF  the Servo browser every desktop carries (default desktop/browser/target/ARCH/oscar-browser-window,
                where desktop/browser/tools/build.py --arch ARCH --bin oscar-browser-window leaves it); a desktop
                fails without it

Every desktop's apps come from desktop/oscar/catalog.toml; desktop/tools/app_catalog.py check fails an image that
differs from it (desktop/APPS.md).";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // build, install, run, stop and status: any target, from this checkout (tools/platform.py, platforms.toml).
    if matches!(args.first().map(String::as_str), Some("build" | "install" | "run" | "stop" | "status")) {
        let status = Command::new("python3").arg(root().join("tools/platform.py")).args(&args).status();
        return match status {
            Ok(s) if s.success() => ExitCode::SUCCESS,
            Ok(_) => ExitCode::FAILURE,
            Err(e) => {
                eprintln!("xtask: python3: {e}");
                ExitCode::FAILURE
            }
        };
    }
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
    quake_data: Option<PathBuf>,
    browser: Option<PathBuf>,
    gpu_check: bool,
    quake_timedemo: bool,
    test: bool,
    rest: Vec<String>,
}

fn parse(args: &[String]) -> Result<Options> {
    let (Some("image"), Some(platform)) = (args.first().map(String::as_str), args.get(1)) else { return Err(USAGE.into()) };
    let mut o = Options { platform: platform.clone(), out: PathBuf::new(), source: String::new(), init_conf: None,
                          quake_data: None, browser: None, gpu_check: false, quake_timedemo: false, test: false,
                          rest: Vec::new() };
    let mut out = None;
    let mut source = None;
    let mut i = 2;
    while i < args.len() {
        let value = |i: usize| args.get(i + 1).cloned().ok_or_else(|| format!("{} needs a value\n\n{USAGE}", args[i]));
        match args[i].as_str() {
            "--out" => out = Some(PathBuf::from(value(i)?)),
            "--source" => source = Some(value(i)?),
            "--init-conf" => o.init_conf = Some(absolute(&value(i)?)?),
            "--quake-data" => o.quake_data = Some(absolute(&value(i)?)?),
            "--browser" => o.browser = Some(absolute(&value(i)?)?),
            "--speaker-model" => return Err("--speaker-model is gone: hallow builds its speaker model from the tree".into()),
            "--test" => {
                o.test = true;
                i += 1;
                continue;
            }
            "--gpu-compositor" => return Err("--gpu-compositor is gone: every hallow image composes on the GPU".into()),
            "--gpu-check" => {
                o.gpu_check = true;
                i += 1;
                continue;
            }
            "--quake-timedemo" => {
                o.quake_timedemo = true;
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
    local(&out, "--out")?;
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
    local(Path::new(path), path)?;
    Path::new(path).canonicalize().map_err(|e| format!("{path}: {e}"))
}

/// Builds read their inputs only from the start-up disk. macOS asks the user to approve every program that touches a
/// removable volume, so an input under /Volumes/ stops a build at a prompt nobody is watching (results/ links into
/// /Volumes/Green, 2026-11-14). This follows links by reading them and never opens or stats anything under /Volumes/;
/// desktop/tools/local_inputs.py is the same check for the Python builders.
fn local(path: &Path, what: &str) -> Result<()> {
    use std::path::Component;
    let start = if path.is_absolute() { path.to_path_buf() } else { std::env::current_dir().map_err(|e| e.to_string())?.join(path) };
    let mut parts: Vec<std::ffi::OsString> =
        start.components().filter_map(|c| match c { Component::Normal(n) => Some(n.to_owned()), Component::ParentDir => Some("..".into()), _ => None }).collect();
    parts.reverse();
    let mut current = PathBuf::from("/");
    for _ in 0..256 {
        let Some(part) = parts.pop() else { return Ok(()) };
        if part == ".." {
            current.pop();
            continue;
        }
        current.push(&part);
        if on_volume(&current) {
            let mut place = current.clone();
            place.extend(parts.iter().rev());
            return Err(format!("{what} leads to {}, on an external volume: macOS asks for approval at every access there. \
                                Copy it to the start-up disk and pass that copy.", place.display()));
        }
        if let Ok(target) = fs::read_link(&current) {
            let target = if target.is_absolute() { target } else { current.parent().unwrap_or(Path::new("/")).join(target) };
            parts.extend(target.components().filter_map(|c| match c { Component::Normal(n) => Some(n.to_owned()), Component::ParentDir => Some("..".into()), _ => None }).collect::<Vec<_>>().into_iter().rev());
            current = PathBuf::from("/");
        }
    }
    Err(format!("{what}: too many links to follow; refusing an input that may lead to an external volume"))
}

/// /Volumes, or its other name through the data volume's firmlink; the start-up disk ignores case.
fn on_volume(path: &Path) -> bool {
    let parts: Vec<String> = path.components().skip(1).map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect();
    [&["volumes"][..], &["system", "volumes", "data", "volumes"][..]]
        .iter()
        .any(|prefix| parts.len() >= prefix.len() && parts.iter().zip(prefix.iter()).all(|(a, b)| a == b))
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

    /// Copies an artifact into DIR whole or not at all: a partial copy (a full disk) leaves nothing a later step
    /// could take for the artifact.
    fn copy(&self, from: &str, to: &str) -> Result<PathBuf> {
        let dest = self.o.out.join(to);
        let partial = self.o.out.join(format!("{to}.partial"));
        if let Err(e) = fs::copy(self.root.join(from), &partial) {
            let _ = fs::remove_file(&partial);
            return Err(format!("copying {from} to {}: {e}", dest.display()));
        }
        fs::rename(&partial, &dest).map_err(|e| e.to_string())?;
        Ok(dest)
    }
}

fn run(args: &[String]) -> Result<()> {
    let o = parse(args)?;
    for name in ["MESA", "QUAKE_DATA"] {
        if let Some(value) = std::env::var_os(name) {
            local(Path::new(&value), name)?;
        }
    }
    if o.out.exists() {
        return Err(format!("{} exists: each build gets a new directory", o.out.display()));
    }
    fs::create_dir_all(&o.out).map_err(|e| e.to_string())?;
    let log = o.out.join("build.log");
    let mut b = Build { root: root(), log, steps: Vec::new(), o };
    let (profile, artifacts) = match b.o.platform.as_str() {
        "qemu" => qemu(&mut b)?,
        "indite" => indite(&mut b)?,
        "native-gpu" => native_gpu(&mut b)?,
        "deck" => deck(&mut b)?,
        "q800" => q800(&mut b)?,
        "vaio-q800" => vaio_q800(&mut b)?,
        "five" => five(&mut b, "five")?,
        "five-vm" => five(&mut b, "five-vm")?,
        "vaio" => vaio(&mut b, "vaio")?,
        "vaio-vm" => vaio(&mut b, "vaio-vm")?,
        "aarch64" => aarch64(&mut b)?,
        "x86-vm" => x86_vm(&mut b)?,
        "hallow" => hallow(&mut b)?,
        "phone" => phone(&mut b)?,
        "hoki" => hoki(&mut b)?,
        other => return Err(format!("unknown platform {other}\n\n{USAGE}")),
    };
    // Every image's init.conf (as a file, in a bundle or in the ESP) must fit init's fixed capacities: a channel's
    // ends, a process's bootstrap message, the broker's seed. Fail here rather than on the machine.
    let out = b.o.out.display().to_string();
    b.run("python3", &["user/init/tools/init_conf_check.py", &out], &[])?;
    // Every desktop carries the one app catalog's apps (desktop/oscar/catalog.toml), no more and no fewer, except
    // where the catalog records why.
    if desktop_image(&b.o) {
        // five-vm is Five's graph on QEMU virt and carries Five's catalog (rv64/build-graph.py); vaio-vm the VAIO's.
        let platform = match b.o.platform.as_str() {
            "five-vm" => "five".to_string(),
            "vaio-vm" => "vaio".to_string(),
            "vaio-q800" => "q800".to_string(),
            other => other.to_string(),
        };
        b.run("python3", &["desktop/tools/app_catalog.py", "check", &platform, &out], &[])?;
    }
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

/// Whether this build is a desktop, rather than a GPU check or a benchmark image with no launcher.
fn desktop_image(o: &Options) -> bool {
    let checks = ["--check", "--bench", "--s3-cycles"];
    match o.platform.as_str() {
        "q800" => !o.test && o.rest.is_empty(),
        "vaio-q800" => !o.test,
        "indite" | "deck" => !o.rest.iter().any(|a| checks.contains(&a.as_str())),
        "five" | "five-vm" | "aarch64" | "hallow" | "phone" | "x86-vm" | "vaio" | "vaio-vm" => true,
        _ => false,
    }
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

/// The shared 68040 q800 desktop image (kernel.elf, boot.bundle, apps.conf, init.conf), built from this tree.
fn q800_desktop(b: &mut Build, audio_test: bool) -> Result<Vec<PathBuf>> {
    let out = b.o.out.display().to_string();
    let source = b.o.source.clone();
    let mut env = vec![("DROSS_SOURCE_SHA", source.as_str())];
    if audio_test {
        env.push(("DROSS_Q800_AUDIO_TEST", "1"));
    }
    b.run("./m68k/build-shared.sh", &[&out], &env)?;
    Ok(["kernel.elf", "boot.bundle", "apps.conf", "init.conf"].map(|f| b.o.out.join(f)).to_vec())
}

/// The shared q800 image plus the pinned Crusoe TM5800 runtime ELF that boots it on the VAIO.
fn vaio_q800(b: &mut Build) -> Result<(Value, Vec<PathBuf>)> {
    if b.o.test || b.o.init_conf.is_some() || b.o.browser.is_some() || b.o.quake_data.is_some()
        || b.o.gpu_check || b.o.quake_timedemo
    {
        return Err("vaio-q800 accepts only --out, --source and -- --crusoe-runtime-archive FILE --wdt-sec N --q800-disk-bytes N [--q800-disk-file NAME]".into());
    }
    let mut archive: Option<PathBuf> = None;
    let mut wdt_sec: Option<u64> = None;
    let mut disk_file = "dross/quadra-dross.hda".to_string();
    let mut disk_bytes: Option<u64> = None;
    let mut i = 0;
    while i < b.o.rest.len() {
        let value = |i: usize| b.o.rest.get(i + 1).cloned().ok_or_else(|| format!("{} needs a value", b.o.rest[i]));
        match b.o.rest[i].as_str() {
            "--crusoe-runtime-archive" => {
                archive = Some(PathBuf::from(value(i)?));
                i += 2;
            }
            "--wdt-sec" => {
                let s = value(i)?;
                wdt_sec = Some(s.parse::<u64>().map_err(|_| format!("invalid --wdt-sec {s}"))?);
                i += 2;
            }
            "--q800-disk-file" => {
                disk_file = value(i)?;
                i += 2;
            }
            "--q800-disk-bytes" => {
                let s = value(i)?;
                disk_bytes = Some(s.parse::<u64>().map_err(|_| format!("invalid --q800-disk-bytes {s}"))?);
                i += 2;
            }
            other => return Err(format!("vaio-q800: unknown argument {other}")),
        }
    }
    let archive = archive.ok_or("vaio-q800: --crusoe-runtime-archive is required")?;
    let archive = archive.canonicalize().map_err(|e| format!("{}: {e}", archive.display()))?;
    let wdt_sec = wdt_sec.ok_or("vaio-q800: --wdt-sec is required")?;
    let disk_bytes = disk_bytes.ok_or("vaio-q800: --q800-disk-bytes is required")?;
    let source = b.o.source.clone();
    let mut artifacts = q800_desktop(b, false)?;
    let out = b.o.out.clone();
    let elf = out.join("vaio-q800.elf");
    let manifest = out.join("vaio-q800.json");
    let args = vec![
        "vaio/q800_runtime.py".to_string(),
        "--out".into(), elf.display().to_string(),
        "--kernel".into(), out.join("kernel.elf").display().to_string(),
        "--bundle".into(), out.join("boot.bundle").display().to_string(),
        "--runtime-archive".into(), archive.display().to_string(),
        "--wdt-sec".into(), wdt_sec.to_string(),
        "--q800-disk-file".into(), disk_file,
        "--q800-disk-bytes".into(), disk_bytes.to_string(),
        "--dross-source".into(), source,
        "--manifest".into(), manifest.display().to_string(),
    ];
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    b.run("python3", &args, &[])?;
    artifacts.push(elf);
    artifacts.push(manifest);
    Ok((json!("vaio-q800-probe"), artifacts))
}

fn q800(b: &mut Build) -> Result<(Value, Vec<PathBuf>)> {
    use dross_abi::{Error, sys};
    let audio_test = b.o.rest.as_slice() == ["--audio-test"];
    if (!b.o.rest.is_empty() && !audio_test) || b.o.init_conf.is_some() || b.o.browser.is_some()
        || b.o.quake_data.is_some() || b.o.gpu_check || b.o.quake_timedemo || (b.o.test && audio_test)
    {
        return Err("q800 accepts only --out, --source, --test and -- --audio-test".into());
    }
    if !b.o.test {
        return Ok((json!("q800-desktop"), q800_desktop(b, audio_test)?));
    }
    // Bind the GNU m68k kernel and boot task to the shared ABI's numbers.
    let headers = b.o.out.join("include");
    fs::create_dir(&headers).map_err(|e| e.to_string())?;
    let header = format!(
        "#define DROSS_LOG {}\n#define DROSS_PROCESS_EXIT {}\n#define DROSS_INVALID_ARGS ({})\n\
         #define DROSS_ACCESS_DENIED ({})\n#define DROSS_BAD_SYSCALL ({})\n",
        sys::LOG, sys::PROCESS_EXIT, Error::InvalidArgs as i64,
        Error::AccessDenied as i64, Error::BadSyscall as i64
    );
    fs::write(headers.join("dross-sys.h"), header).map_err(|e| e.to_string())?;
    let out = b.o.out.display().to_string();
    let source = b.o.source.clone();
    b.run("./m68k/build.sh", &[&out, &headers.display().to_string()], &[("DROSS_SOURCE_SHA", &source)])?;
    fs::remove_file(headers.join("dross-sys.h")).map_err(|e| e.to_string())?;
    fs::remove_dir(headers).map_err(|e| e.to_string())?;
    Ok((json!("q800-serial"), ["kernel.elf", "init.elf"].map(|f| b.o.out.join(f)).to_vec()))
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
    let mut args = vec!["desktop/tools/build-mac-desktop.py".to_string(), "--source-sha".into(), b.o.source.clone()];
    args.extend(browser_args_if_built(b, "x86_64"));
    args.extend(b.o.rest.iter().cloned());
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    b.run("python3", &args, &[])?;
    let efi = b.copy("target/mac-desktop/DROSS.EFI", "DROSS.EFI")?;
    b.copy("target/mac-desktop/manifest.json", "manifest.json")?;
    b.copy("target/mac-desktop/init.conf", "init.conf")?;
    x86_pi_data(b, "target/mac-desktop")?;
    Ok((json!("indite-boot"), vec![efi]))
}

fn deck(b: &mut Build) -> Result<(Value, Vec<PathBuf>)> {
    let mut args = vec!["deck/build-desktop.py".to_string(), "--source-sha".into(), b.o.source.clone()];
    args.extend(browser_args_if_built(b, "x86_64"));
    args.extend(b.o.rest.iter().cloned());
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    b.run("python3", &args, &[])?;
    let efi = b.copy("target/deck-desktop/DROSS.EFI", "DROSS.EFI")?;
    b.copy("target/deck-desktop/manifest.json", "manifest.json")?;
    x86_pi_data(b, "target/deck-desktop")?;
    Ok((json!("deck-boot"), vec![efi]))
}

fn x86_pi_data(b: &Build, directory: &str) -> Result<()> {
    if b.o.rest.iter().any(|arg| arg == "--pi-runtime" || arg.starts_with("--pi-runtime=")) {
        for name in ["pi-runtime-data.tar", "pi-runtime-manifest.json"] {
            b.copy(&format!("{directory}/{name}"), name)?;
        }
    }
    Ok(())
}

/// Five's desktop graph, for the board (`five`) or its QEMU virt twin (`five-vm`, which also gets its data disk).
fn five(b: &mut Build, platform: &str) -> Result<(Value, Vec<PathBuf>)> {
    // Five's desktop is the one desktop graph (rv64/build-graph.py --platform five), as every platform's.
    if b.o.test {
        return Err("--test is gone: Five has one desktop, the graph's; check it with stability/five_run.py options".into());
    }
    // Mesa r600 for RISC-V, built once per tree from pinned sources (desktop/gpu/build-mesa-rv64.sh).
    let mesa = b.root.join("target/mesa-riscv64-install");
    if !mesa.join("usr/lib/libgallium-25.1.9.so").exists() {
        let dest = mesa.display().to_string();
        b.run("sh", &["desktop/gpu/build-mesa-rv64.sh", &dest], &[("DROSS_LINUX_ARCH", "riscv64")])?;
    }
    let quake = b.o.quake_data.clone().ok_or(format!("{platform} needs --quake-data DIR (the folder holding pak0.pak)"))?;
    b.run("python3", &["unix/build.py", "--arch", "riscv64"], &[])?;
    b.run("python3", &["linux/python/fetch-alpine.py", "--arch", "riscv64"], &[])?;
    let graph = b.o.out.join("graph");
    let (mesa, quake, source, graph_dir) =
        (mesa.display().to_string(), quake.display().to_string(), b.o.source.clone(), graph.display().to_string());
    let env = [("MESA", mesa.as_str()), ("QUAKE_DATA", quake.as_str()), ("DROSS_SOURCE_SHA", source.as_str()),
               ("DROSS_BUILD_SHA", source.as_str())];
    let mut args = vec!["rv64/build-graph.py".to_string(), "--platform".into(), platform.into(), "--out".into(),
                        graph_dir, "--source-sha".into(), source.clone(), "--unix-ready".into()];
    args.extend(browser_args(b, "riscv64")?);
    args.extend(b.o.rest.iter().cloned());
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    b.run("python3", &args, &env)?;
    let mut artifacts = Vec::new();
    let disk: &[&str] = if platform == "five-vm" { &["data.img"] } else { &[] };
    for name in ["kernel.Image", "desktop.bundle"].iter().chain(disk) {
        let dest = b.o.out.join(name);
        fs::copy(graph.join(name), &dest).map_err(|e| format!("{name}: {e}"))?;
        artifacts.push(dest);
    }
    for name in ["init.conf", "manifest.json"] {
        fs::copy(graph.join(name), b.o.out.join(name)).map_err(|e| format!("{name}: {e}"))?;
    }
    Ok((json!(if platform == "five-vm" { "five-vm" } else { "five-boot" }), artifacts))
}

/// The Sony VAIO PCG-C1MSX's desktop graph (`vaio`), or its QEMU pc twin (`vaio-vm`, which also gets the disk a BIOS
/// boots). i586/build-graph.py builds every program for i586 and refuses one with an instruction a Pentium lacks.
fn vaio(b: &mut Build, platform: &str) -> Result<(Value, Vec<PathBuf>)> {
    if b.o.test {
        return Err("--test is gone: the VAIO has one desktop, the graph's".into());
    }
    let graph = b.o.out.join("graph");
    let (source, graph_dir) = (b.o.source.clone(), graph.display().to_string());
    let mut args = vec!["i586/build-graph.py".to_string(), "--platform".into(), platform.into(), "--out".into(), graph_dir,
                        "--source-sha".into(), source.clone()];
    args.extend(b.o.rest.iter().cloned());
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    b.run("python3", &args, &[("DROSS_SOURCE_SHA", source.as_str())])?;
    // The VM's disk a BIOS boots and its boot slots' FAT volume (boot.img, the primary slave, where boot-image reads
    // the booted image's paged files); the machine's GRUB loader for XP's boot menu (i586/grub.py) and the boot slots'
    // image (boot.bin), which `install` sends to the running Dross beside disk-programs.tar, or `vaio/xp.py resident` puts on D: first.
    let disk: &[&str] =
        if platform == "vaio-vm" { &["disk.img", "boot.img"] } else { &["g2ldr", "g2ldr.mbr", "boot.bin", "disk-programs.tar"] };
    let mut artifacts = Vec::new();
    for name in ["kernel", "desktop.bundle", "data.img"].iter().chain(disk) {
        let dest = b.o.out.join(name);
        fs::copy(graph.join(name), &dest).map_err(|e| format!("{name}: {e}"))?;
        artifacts.push(dest);
    }
    for name in ["init.conf", "apps.conf", "manifest.json"] {
        fs::copy(graph.join(name), b.o.out.join(name)).map_err(|e| format!("{name}: {e}"))?;
    }
    Ok((json!(platform), artifacts))
}

/// Every image carries the browser (desktop/tools/browser_input.py): --browser ELF, by default where
/// desktop/browser/tools/build.py --arch ARCH leaves it.
fn browser_inputs(b: &Build, arch: &str) -> Result<PathBuf> {
    let browser = b.o.browser.clone()
        .unwrap_or_else(|| b.root.join(format!("desktop/browser/target/{arch}/oscar-browser-window")));
    if !browser.is_file() {
        return Err(format!("every image carries the browser, and there is none at {}: build it with python3 \
            desktop/browser/tools/build.py --arch {arch} --bin oscar-browser-window --out NEW_DIR (it leaves it there), \
            or give --browser ELF", browser.display()));
    }
    Ok(browser)
}

fn browser_args(b: &Build, arch: &str) -> Result<Vec<String>> {
    Ok(vec!["--browser".into(), browser_inputs(b, arch)?.display().to_string()])
}

/// For a builder that decides itself whether the image carries the apps (an x86 check image doesn't): the browser
/// where there is one; the builder stops an image that needs it and has none.
fn browser_args_if_built(b: &Build, arch: &str) -> Vec<String> {
    browser_args(b, arch).unwrap_or_default()
}

fn aarch64(b: &mut Build) -> Result<(Value, Vec<PathBuf>)> {
    let out = b.o.out.join("image").display().to_string();
    let mut args = vec!["aarch64/build-desktop.py".to_string(), "--out".into(), out, "--source-sha".into(), b.o.source.clone()];
    args.extend(browser_args(b, "aarch64")?);
    args.extend(b.o.rest.iter().cloned());
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let source = b.o.source.clone();
    // Its software Mesa (softpipe), built once per tree from pinned sources, as hallow's base desktop takes it;
    // MESA names another install.
    let mesa = match std::env::var("MESA") {
        Ok(m) if !m.is_empty() => m,
        _ => {
            let mesa = b.root.join("target/mesa-aarch64");
            if !mesa.join("usr/lib/libgallium-25.1.9.so").exists() {
                let dest = mesa.display().to_string();
                b.run("sh", &["desktop/gpu/build-mesa-rv64.sh", &dest], &[("DROSS_LINUX_ARCH", "aarch64")])?;
            }
            mesa.display().to_string()
        }
    };
    b.run("python3", &args, &[("DROSS_SOURCE_SHA", &source), ("DROSS_BUILD_SHA", &source), ("MESA", &mesa)])?;
    let image = b.o.out.join("image");
    Ok((json!("phone-boot"), ["kernel.Image", "desktop.bundle", "data.img", "manifest.json"].iter().map(|n| image.join(n)).collect()))
}

/// The OnePlus 6 or 6T touch shell (phone/shell_image.py): its boot image, with the native programs as modules, in
/// DIR/image. The Unix side comes first (unix/build.py --arch aarch64); ARGS name the board's inputs.
fn phone(b: &mut Build) -> Result<(Value, Vec<PathBuf>)> {
    b.run("python3", &["unix/build.py", "--arch", "aarch64"], &[])?;
    let image = b.o.out.join("image");
    let (out, record) = (image.display().to_string(), b.o.out.join("phone.json").display().to_string());
    let mut args = vec!["phone/shell_image.py".to_string(), "--out".into(), out, "--record".into(), record];
    args.extend(b.o.rest.iter().cloned());
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let source = b.o.source.clone();
    b.run("python3", &args, &[("DROSS_SOURCE_SHA", &source), ("DROSS_BUILD_SHA", &source)])?;
    let mut artifacts = Vec::new();
    for entry in fs::read_dir(&image).map_err(|e| e.to_string())? {
        let path = entry.map_err(|e| e.to_string())?.path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let wanted = (name.starts_with("dross-") && (name.ends_with(".img") || name.ends_with(".dtb")))
            || ["dross.Image", "native.bundle", "init.conf"].contains(&name);
        if wanted {
            artifacts.push(path);
        }
    }
    artifacts.sort();
    // The phones' boot_a and boot_b are 64 MiB: a bigger image is refused here, not by the bootloader at the flash.
    // Anything large the shell and the disk don't need belongs on the disk (the catalog's `disk` list, ship.py).
    for path in artifacts.iter().filter(|p| p.extension().is_some_and(|e| e == "img")) {
        let bytes = fs::metadata(path).map_err(|e| e.to_string())?.len();
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if bytes > BOOT_PARTITION_BYTES {
            return Err(format!("{name} is {bytes} bytes, {:.1} MiB more than the phone's 64 MiB boot partition holds",
                               (bytes - BOOT_PARTITION_BYTES) as f64 / MIB));
        }
        println!("phone: {name} is {bytes} bytes, {:.1} MiB under the 64 MiB boot partition",
                 (BOOT_PARTITION_BYTES - bytes) as f64 / MIB);
    }
    artifacts.push(b.o.out.join("phone.json"));
    Ok((json!("phone-boot"), artifacts))
}

/// A phone's boot_a or boot_b.
const BOOT_PARTITION_BYTES: u64 = 64 << 20;
const MIB: f64 = (1 << 20) as f64;

/// The x86 QEMU desktop: the one graph on platforms/x86-vm.toml's devices, software only.
fn x86_vm(b: &mut Build) -> Result<(Value, Vec<PathBuf>)> {
    let (out, source) = (b.o.out.display().to_string(), b.o.source.clone());
    let mut args = vec!["desktop/tools/build-x86-vm.py".to_string(), "--out".into(), out, "--source-sha".into(), source];
    args.extend(browser_args(b, "x86_64")?);
    args.extend(b.o.rest.iter().cloned());
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    b.run("python3", &args, &[])?;
    let image = b.o.out.join("esp.img");
    esp::create(&b.o.out.join("DROSS.EFI"), &image).map_err(|e| format!("building x86 VM ESP: {e}"))?;
    let manifest_path = b.o.out.join("manifest.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&manifest_path).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    manifest["files"]["esp.img"] = json!({"bytes": fs::metadata(&image).map_err(|e| e.to_string())?.len(),
        "sha256": sha256(&image)?});
    fs::write(&manifest_path, serde_json::to_string_pretty(&manifest).unwrap() + "\n").map_err(|e| e.to_string())?;
    Ok((json!(null), ["DROSS.EFI", "esp.img", "data.img", "init.conf", "manifest.json"]
        .iter().map(|n| b.o.out.join(n)).collect()))
}

/// The AArch64 software desktop, then J413's drivers, powerd and network settings (aarch64/apple/desktop.py),
/// with the trackpad firmware fetched once per tree (aarch64/apple/firmware.py).
fn hallow(b: &mut Build) -> Result<(Value, Vec<PathBuf>)> {
    let data = b.o.quake_data.clone().ok_or("hallow needs --quake-data DIR, holding the player's pak0.pak")?;
    for gone in ["--agx", "--wifi", "--mic", "--camera", "--camera-test", "--audio", "--no-bluetooth", "--dcp"] {
        if b.o.rest.iter().any(|a| a == gone) {
            return Err(format!("{gone} is gone: every hallow image is the whole machine (desktop.py's --dcp-settings \
                and the checks remain)"));
        }
    }
    let browser = browser_inputs(b, "aarch64")?;
    // And the whole machine: the speakers' safety model, from the speakersafetyd commit and file hashes that
    // toolchain/speaker-safety/upstream.json pins, fetched into this tree's target/ and built here.
    b.run("python3", &["toolchain/speaker-safety/build-native.py"], &[])?;
    let speaker_model = b.root.join("toolchain/target/build/aarch64-unknown-dross/release/dross-speaker-model");
    let mesa = b.root.join("target/mesa-aarch64");
    if !mesa.join("usr/lib/libgallium-25.1.9.so").exists() {
        let dest = mesa.display().to_string();
        b.run("sh", &["desktop/gpu/build-mesa-rv64.sh", &dest], &[("DROSS_LINUX_ARCH", "aarch64")])?;
    }
    // The trackpad firmware: given (`-- --firmware FILE`, as `cargo xtask build hallow` does from the input store), or
    // extracted from Apple's restore image, which needs macOS (aarch64/apple/firmware.py).
    let firmware_given = b.o.rest.iter().any(|a| a == "--firmware");
    if !firmware_given && !b.root.join("target/apple-m2-firmware/tpmtfw-j413.bin").exists() {
        b.run("python3", &["aarch64/apple/firmware.py"], &[])?;
    }
    // The wired SSH test keys hallow's runners trust (capture-network.py), not a new pair per tree: unix/build.py
    // keeps keys already in its output. DROSS_TEST_KEYS names their directory (`cargo xtask build hallow` assembles it
    // from the input store); otherwise the controller's own copy.
    let (keys, required) = match std::env::var("DROSS_TEST_KEYS") {
        Ok(dir) if !dir.is_empty() => (PathBuf::from(dir), true),
        _ => (PathBuf::from(std::env::var("HOME").map_err(|e| e.to_string())?).join(".config/dross/apple-m2-20261110/aarch64"), false),
    };
    if required && !keys.join("test-hostkey").exists() {
        return Err(format!("DROSS_TEST_KEYS={} holds no test-hostkey", keys.display()));
    }
    if keys.join("test-hostkey").exists() {
        let unix = b.root.join("unix/target/aarch64");
        fs::create_dir_all(&unix).map_err(|e| e.to_string())?;
        for name in ["test-hostkey", "test-hostkey.pub", "test-client", "test-client.pub", "test-stranger", "test-stranger.pub"] {
            fs::copy(keys.join(name), unix.join(name)).map_err(|e| format!("{name}: {e}"))?;
        }
        b.steps.push(format!("test keys from {}", keys.display()));
    }
    // desktop.py takes its inputs and output under target/; both are rebuilt each time.
    let work = b.root.join("target/hallow-image");
    let _ = fs::remove_dir_all(&work);
    let (base, desktop) = (work.join("base").display().to_string(), work.join("desktop").display().to_string());
    let (mesa, data, source) = (mesa.display().to_string(), data.display().to_string(), b.o.source.clone());
    let env = [("MESA", mesa.as_str()), ("QUAKE_DATA", data.as_str()), ("DROSS_SOURCE_SHA", source.as_str()), ("DROSS_BUILD_SHA", source.as_str())];
    let mut desktop_args = vec!["aarch64/build-desktop.py".to_string(), "--platform".into(), "hallow".into(), "--out".into(), base.clone(),
                                "--source-sha".into(), source.clone()];
    desktop_args.extend(["--browser".into(), browser.display().to_string()]);
    let desktop_args: Vec<&str> = desktop_args.iter().map(String::as_str).collect();
    b.run("python3", &desktop_args, &env)?;
    let mut args = vec!["aarch64/apple/desktop.py".to_string(), "--inputs".into(), base, "--out".into(), desktop,
                        "--speaker-model".into(), speaker_model.display().to_string()];
    if !firmware_given {
        args.extend(["--firmware".into(), "target/apple-m2-firmware/tpmtfw-j413.bin".into()]);
    }
    // Honeykrisp's driver module, the compositor, its check and the native Quake, built in this checkout: every
    // hallow image runs the GPU, with no option to leave it out, so a test runs on the real configuration.
    b.run("python3", &["desktop/gpu/build-m2.py", "--quake"], &[])?;
    let built = b.root.join("toolchain/target/build/aarch64-unknown-dross/release");
    let module = b.root.join("toolchain/target/modules/aarch64/vulkan-honeykrisp");
    args.extend(["--vulkan-driver".into(), module.display().to_string()]);
    args.extend(["--windowd-gpu".into(), built.join("oscar-windowd-gpu").display().to_string()]);
    if b.o.gpu_check {
        args.extend(["--vkcheck".into(), built.join("oscar-vkcheck").display().to_string()]);
    }
    args.extend(["--quake".into(), built.join("oscar-quake").display().to_string()]);
    if b.o.quake_timedemo {
        // The native Quake's data is the user's own folder, not the image's autoexec.cfg: the launcher tells it.
        args.extend(["--quake-demo".into(), "demo1".into()]);
    }
    args.extend(b.o.rest.iter().cloned());
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    b.run("python3", &args, &[])?;
    let image = b.copy("target/hallow-image/desktop/kernel.Image", "kernel.Image")?;
    let bundle = b.copy("target/hallow-image/desktop/desktop.bundle", "desktop.bundle")?;
    // desktop.py's record of both (their hashes, the source commit): the DROSSBOOT packager (prepare_update.py) checks it.
    let manifest = b.copy("target/hallow-image/desktop/manifest.json", "manifest.json")?;
    Ok((json!("hallow-boot"), vec![image, bundle, manifest]))
}

fn native_gpu(b: &mut Build) -> Result<(Value, Vec<PathBuf>)> {
    let mut args=vec!["toolchain/gpu-hardware/build-image.py".into(),"--source-sha".into(),b.o.source.clone(),"--out".into(),b.o.out.display().to_string()];
    args.extend(b.o.rest.clone());
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    b.run("python3", &args, &[])?;
    Ok((json!("native-gpud-hardware"),vec![b.o.out.join("DROSS.EFI")]))
}

fn hoki(b: &mut Build) -> Result<(Value, Vec<PathBuf>)> {
    let mut args = vec![
        "watch/build_hoki.py".to_string(),
        "--out".into(),
        b.o.out.display().to_string(),
        "--source-sha".into(),
        b.o.source.clone(),
    ];
    args.extend(b.o.rest.clone());
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    b.run("python3", &args, &[])?;
    Ok((
        json!("hoki-watch"),
        ["kernel.Image", "hoki.dtb", "watch.bundle", "dross-hoki.img", "init.conf"]
            .iter()
            .map(|n| b.o.out.join(n))
            .collect(),
    ))
}
