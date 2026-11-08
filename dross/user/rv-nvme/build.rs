//! Embeds the programs this supervisor starts, and which check it runs.
use std::{env, fs, io::Read, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=DROSS_BUILD_SHA");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for name in ["DROSS_RV_NVMED", "DROSS_RV_NVME_CHECK", "DROSS_RV_FSD"] {
        println!("cargo:rerun-if-env-changed={name}");
        let path = PathBuf::from(env::var_os(name).unwrap_or_else(|| panic!("set {name} to the compact RV64 ELF")));
        println!("cargo:rerun-if-changed={}", path.display());
        fs::copy(path, out.join(name)).unwrap();
    }
    println!("cargo:rerun-if-env-changed=DROSS_RV_NVME_MODE");
    let mode = env::var("DROSS_RV_NVME_MODE").unwrap_or_else(|_| String::from("read-only"));
    assert!(["read-only", "files", "files-fail", "block", "hang", "raw", "install", "speed", "files-speed"].contains(&mode.as_str()), "unknown mode {mode}");
    println!("cargo:rustc-env=DROSS_RV_NVME_MODE={mode}");
    // Only `install` carries the filesystem it installs: the blocks that aren't zero, each as index then bytes.
    println!("cargo:rerun-if-env-changed=DROSS_RV_NVME_FIXTURE");
    let mut sparse = Vec::new();
    let mut logical = 0u64;
    if mode == "install" {
        let path = env::var_os("DROSS_RV_NVME_FIXTURE").expect("set DROSS_RV_NVME_FIXTURE to an ext4 image with 4 KiB blocks");
        println!("cargo:rerun-if-changed={}", PathBuf::from(&path).display());
        // A block at a time, as the image can be far larger than memory.
        let mut image = fs::File::open(path).unwrap();
        let mut block = [0u8; 4096];
        let mut index = 0u32;
        while image.read_exact(&mut block).is_ok() {
            if index == 0 {
                assert!(block[1080..1082] == [0x53, 0xef], "an ext4 image is required");
            }
            if block.iter().any(|&byte| byte != 0) {
                sparse.extend_from_slice(&index.to_le_bytes());
                sparse.extend_from_slice(&block);
            }
            index += 1;
            logical += 4096;
        }
    }
    fs::write(out.join("fixture.bin"), sparse).unwrap();
    println!("cargo:rustc-env=DROSS_RV_NVME_FIXTURE_BYTES={logical}");
}
