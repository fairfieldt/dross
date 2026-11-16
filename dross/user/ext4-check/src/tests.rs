//! Images made by e2fsprogs (mke2fs -d, as Linux formats a disk), checked clean, then damaged with debugfs and
//! caught. Skipped where e2fsprogs isn't installed.
use super::*;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::string::ToString;

struct File(std::fs::File);
impl Device for File {
    fn read(&mut self, at: u64, buf: &mut [u8]) -> Result<(), i64> {
        use std::io::{Read, Seek, SeekFrom};
        self.0.seek(SeekFrom::Start(at)).map_err(|_| -5)?;
        self.0.read_exact(buf).map_err(|_| -5)
    }
}

fn sbin() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var("E2FSPROGS").unwrap_or_else(|_| "/opt/homebrew/opt/e2fsprogs/sbin".into()));
    dir.join("mke2fs").exists().then_some(dir)
}

fn tree(dir: &Path) {
    std::fs::create_dir_all(dir.join("a/b/c")).unwrap();
    std::fs::create_dir_all(dir.join("many")).unwrap();
    std::fs::write(dir.join("small"), b"hello").unwrap();
    std::fs::write(dir.join("a/big"), vec![7u8; 3 << 20]).unwrap();
    std::fs::write(dir.join("a/b/c/deep"), b"deep").unwrap();
    for i in 0..300 {
        std::fs::write(dir.join(format!("many/f{i}")), i.to_string()).unwrap();
    }
    std::os::unix::fs::symlink("small", dir.join("link")).unwrap();
    std::os::unix::fs::symlink("x".repeat(200), dir.join("longlink")).unwrap();
    std::fs::hard_link(dir.join("small"), dir.join("a/hard")).unwrap();
}

fn image(name: &str, options: &[&str]) -> Option<PathBuf> {
    let sbin = sbin()?;
    let work = std::env::temp_dir().join(format!("ext4-check-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).unwrap();
    tree(&work.join("root"));
    let file = work.join("disk.img");
    let status = Command::new(sbin.join("mke2fs")).args(["-q", "-F", "-t", "ext4"]).args(options)
        .arg("-d").arg(work.join("root")).arg(&file).arg("64M").status().unwrap();
    assert!(status.success());
    Some(file)
}

fn run(file: &Path) -> Report {
    check(&mut File(std::fs::File::open(file).unwrap()))
}

fn debugfs(file: &Path, command: &str) {
    let status = Command::new(sbin().unwrap().join("debugfs")).args(["-w", "-R", command]).arg(file)
        .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().unwrap();
    assert!(status.success());
}

fn assert_clean(file: &Path) -> Report {
    let report = run(file);
    assert!(report.clean(), "{:?}", report.problems);
    assert!(report.files >= 300 && report.directories >= 6, "{report:?}");
    report
}

#[test]
fn a_default_ext4_is_clean() {
    let Some(file) = image("default", &[]) else { return };
    assert_clean(&file);
}

#[test]
fn the_features_dross_disks_use_are_clean() {
    // lwext4's mkfs (fsd's %format): no 64bit, no flex_bg, gdt_csum; and 4 KiB blocks without sparse_super.
    for (name, options) in [("lwext4-like", &["-b", "4096", "-O", "^64bit,^flex_bg,^metadata_csum,uninit_bg,^resize_inode"][..]),
                            ("1k", &["-b", "1024"][..]),
                            ("plain", &["-b", "4096", "-O", "^64bit,^flex_bg,^metadata_csum,^sparse_super,^resize_inode"][..])] {
        let Some(file) = image(name, options) else { return };
        assert_clean(&file);
    }
}

#[test]
fn a_block_marked_free_under_a_file_is_caught() {
    let Some(file) = image("freed", &[]) else { return };
    let block = blocks_of(&file, "/a/big");
    debugfs(&file, &format!("freeb {block}"));
    let report = run(&file);
    assert!(report.problems.iter().any(|p| p.contains("in use but marked free")), "{:?}", report.problems);
}

#[test]
fn a_link_count_that_is_wrong_is_caught() {
    let Some(file) = image("links", &[]) else { return };
    debugfs(&file, "sif /small links_count 5");
    let report = run(&file);
    assert!(report.problems.iter().any(|p| p.contains("5 links, 2 entries")), "{:?}", report.problems);
}

#[test]
fn an_entry_naming_a_freed_inode_is_caught() {
    let Some(file) = image("freedinode", &[]) else { return };
    debugfs(&file, "freei /a/b/c/deep");
    let report = run(&file);
    assert!(report.problems.iter().any(|p| p.contains("\"deep\" names inode") && p.contains("marked free")), "{:?}", report.problems);
}

#[test]
fn a_foreign_superblock_is_refused() {
    let Some(file) = image("foreign", &[]) else { return };
    let mut bytes = std::fs::read(&file).unwrap();
    bytes[1024..2048].fill(0x5a);
    std::fs::write(&file, &bytes).unwrap();
    let report = run(&file);
    assert!(!report.clean() && report.problems[0].contains("no ext4 superblock"), "{:?}", report.problems);
}

/// The first data block of `path`, from debugfs's `bmap`.
fn blocks_of(file: &Path, path: &str) -> u64 {
    let out = Command::new(sbin().unwrap().join("debugfs")).args(["-R", &format!("bmap {path} 0")]).arg(file).output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
}
