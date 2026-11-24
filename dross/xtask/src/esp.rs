//! The x86 VM's boot volume, built with the same FAT implementation as boot-slots.
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;

use fatfs::{FatType, FileSystem, FormatVolumeOptions, FsOptions, StdIoWrapper};
use sha2::{Digest, Sha256};

const MIB: u64 = 1024 * 1024;
const BOOT_PATH: &str = "EFI/BOOT/BOOTX64.EFI";

/// Publish a FAT32 volume only after reopening and verifying the complete boot file.
pub fn create(efi: &Path, output: &Path) -> io::Result<()> {
    let mut source = File::open(efi)?;
    let size = source.metadata()?.len();
    if size == 0 || size > u32::MAX as u64 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "EFI must fit FAT32's nonempty file size"));
    }
    if output.try_exists()? {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, "ESP image already exists"));
    }
    // Two FATs and directory entries fit well within 32 MiB at FAT32's selected
    // cluster sizes. The 64 MiB minimum also permits FAT32 for small test loaders.
    let capacity = (size + 32 * MIB).max(64 * MIB).div_ceil(MIB) * MIB;
    let partial = output.with_extension("img.partial");
    let mut disk = StdIoWrapper::new(OpenOptions::new().read(true).write(true).create_new(true).open(&partial)?);
    let result = (|| -> io::Result<()> {
        // Reopen only our newly created file to set its sparse extent.
        OpenOptions::new().write(true).open(&partial)?.set_len(capacity)?;
        fatfs::format_volume(&mut disk, FormatVolumeOptions::new().fat_type(FatType::Fat32)
            .bytes_per_sector(512).volume_label(*b"DROSS ESP  "))?;
        let volume = FileSystem::new(disk, FsOptions::new())?;
        let mut expected = Sha256::new();
        let mut buffer = vec![0u8; MIB as usize];
        let mut copied = 0u64;
        {
            let root = volume.root_dir();
            let efi_dir = root.create_dir("EFI")?;
            let boot_dir = efi_dir.create_dir("BOOT")?;
            let mut destination = boot_dir.create_file("BOOTX64.EFI")?;
            loop {
                let count = source.read(&mut buffer)?;
                if count == 0 { break; }
                copied += count as u64;
                if copied > size { return Err(io::Error::other("EFI changed while packaging")); }
                destination.write_all(&buffer[..count])?;
                expected.update(&buffer[..count]);
            }
            destination.flush()?;
        }
        volume.stats()?; // Publish the free-cluster count with the directory/FAT updates.
        volume.unmount()?;
        if copied != size { return Err(io::Error::other("EFI changed while packaging")); }
        let volume = FileSystem::new(StdIoWrapper::new(File::open(&partial)?), FsOptions::new())?;
        let mut actual = Sha256::new();
        let mut read_back = 0u64;
        {
            let mut boot = volume.root_dir().open_file(BOOT_PATH)?;
            loop {
                let count = boot.read(&mut buffer)?;
                if count == 0 { break; }
                actual.update(&buffer[..count]);
                read_back += count as u64;
            }
        }
        volume.unmount()?;
        if read_back != size || actual.finalize() != expected.finalize() {
            return Err(io::Error::other("ESP boot file readback differs"));
        }
        OpenOptions::new().write(true).open(&partial)?.sync_all()?;
        fs::rename(&partial, output)
    })();
    if result.is_err() { let _ = fs::remove_file(&partial); }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Seek, SeekFrom, Write};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Scratch(PathBuf);
    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/esp-tests");
            let path = root.join(format!("{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) { fs::remove_dir_all(&self.0).unwrap(); }
    }

    #[test]
    fn boot_file_larger_than_vvfat_capacity_survives_full_readback() {
        let scratch = Scratch::new();
        let source = scratch.0.join("DROSS.EFI");
        let output = scratch.0.join("esp.img");
        let size = 600 * MIB + 193;
        let mut file = File::create(&source).unwrap();
        file.set_len(size).unwrap();
        // Distinct markers cross the old 504 MiB boundary and the final cluster.
        for offset in [0, 503 * MIB, 505 * MIB, size - 16] {
            file.seek(SeekFrom::Start(offset)).unwrap();
            file.write_all(&offset.to_le_bytes()).unwrap();
            file.write_all(&(!offset).to_le_bytes()).unwrap();
        }
        drop(file);
        create(&source, &output).unwrap();
        let volume = FileSystem::new(StdIoWrapper::new(File::open(&output).unwrap()), FsOptions::new()).unwrap();
        assert_eq!(volume.fat_type(), FatType::Fat32);
        let mut boot = volume.root_dir().open_file(BOOT_PATH).unwrap();
        let mut original = File::open(&source).unwrap();
        let mut expected = vec![0u8; MIB as usize];
        let mut actual = vec![0u8; MIB as usize];
        loop {
            let n = original.read(&mut expected).unwrap();
            boot.read_exact(&mut actual[..n]).unwrap();
            assert_eq!(actual[..n], expected[..n]);
            if n == 0 { break; }
        }
        assert_eq!(boot.read(&mut actual[..1]).unwrap(), 0);
        drop(boot);
        volume.unmount().unwrap();
        if Path::new("/usr/sbin/fsck.fat").exists() {
            assert!(std::process::Command::new("/usr/sbin/fsck.fat").args(["-n", "-v"])
                .arg(&output).status().unwrap().success());
        }
    }

    #[test]
    fn invalid_loader_and_existing_output_leave_no_partial_image() {
        let scratch = Scratch::new();
        let source = scratch.0.join("DROSS.EFI");
        let output = scratch.0.join("esp.img");
        let file = File::create(&source).unwrap();
        assert_eq!(create(&source, &output).unwrap_err().kind(), io::ErrorKind::InvalidInput);
        file.set_len(u32::MAX as u64 + 1).unwrap();
        assert_eq!(create(&source, &output).unwrap_err().kind(), io::ErrorKind::InvalidInput);
        file.set_len(1024).unwrap();
        fs::write(&output, b"retained").unwrap();
        assert_eq!(create(&source, &output).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&output).unwrap(), b"retained");
        assert!(!output.with_extension("img.partial").exists());
    }
}
