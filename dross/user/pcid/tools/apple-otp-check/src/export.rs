// SPDX-License-Identifier: GPL-2.0-or-later
//! Static Linux export peer. No device/MMIO/IRQ/DMA/radio capability. Its
//! filesystem operations are confined in trusted code to one fresh /tmp path.
use apple_otp_check::{Inspection, SaveError, Sink, inspect};
use dross_abi::{rights, sys as number};
use dross_rt::{
    Error, Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::{self, OwnedHandle},
    sys,
};
use pcid::apple::link::{self, ClockGuard, SNAPSHOT_FILE, SNAPSHOT_READY};
use std::{
    fs::{self, DirBuilder, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::Path,
};

const PRIVATE_DIRECTORY: &str = "/tmp/dross-wifi-otp";
fn metadata(bytes: &[u8], count: usize) -> Result<Bootstrap, Error> {
    let text = core::str::from_utf8(bytes).map_err(|_| Error::InvalidArgs)?;
    let meta = Bootstrap::parse(bytes, &vec![Handle(0); count]);
    if count != 1
        || meta.handles.len() != 1
        || meta.handles[0].0 != "snapshot"
        || text.lines().filter(|l| l.starts_with('@')).count() != 1
        || text
            .lines()
            .any(|l| l.is_empty() || (!l.starts_with('@') && !l.contains(' ')))
        || meta
            .values
            .iter()
            .enumerate()
            .any(|(i, v)| meta.values[..i].iter().any(|old| old.0 == v.0))
        || !meta.values.iter().all(|v| match v.0.as_str() {
            "program" => v.1 == "apple-otp-export",
            "boot-epoch" => meta.value_u64("boot-epoch").is_some(),
            _ => false,
        })
    {
        return Err(Error::InvalidArgs);
    }
    Ok(meta)
}
fn checked(handle: &OwnedHandle) -> Result<(), Error> {
    let mut words = [0u64; 6];
    sys::raw(
        number::OBJECT_INFO,
        [
            handle.as_handle().as_raw().0 as u64,
            words.as_mut_ptr() as u64,
            0,
            0,
            0,
            0,
        ],
    )?;
    let needed = (rights::READ | rights::WRITE | rights::WAIT) as u64;
    if words[0] != 2 || words[1] & needed != needed {
        return Err(Error::AccessDenied);
    }
    Ok(())
}
fn memory_filesystem(kind: i64) -> bool {
    kind == 0x01021994
}
#[cfg(target_os = "linux")]
fn ram_tmp() -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    unsafe extern "C" {
        fn fstatfs(fd: i32, buffer: *mut core::ffi::c_void) -> i32;
    }
    // LP64 Linux UAPI statfs:120 bytes, type at0; repository abi-test.c and
    // unixd::compat::linux::abi validate this exact layout on AArch64.
    let temporary = File::open("/tmp")?;
    let mut words = [0i64; 15];
    let result = unsafe { fstatfs(temporary.as_raw_fd(), words.as_mut_ptr().cast()) };
    if result != 0 {
        return Err(std::io::Error::last_os_error());
    }
    if !memory_filesystem(words[0]) {
        return Err(std::io::Error::other("/tmp is not RAM backed"));
    }
    let meta = fs::symlink_metadata("/tmp")?;
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Err(std::io::Error::other("/tmp is not a directory"));
    }
    Ok(())
}
#[cfg(not(target_os = "linux"))]
fn ram_tmp() -> std::io::Result<()> {
    Err(std::io::Error::other("requires Oscar Linux ABI"))
}

fn open_private(directory: &Path) -> std::io::Result<File> {
    // create_dir/create_new reject an existing path or symlink. No caller
    // supplies a runtime path; the parameter exists only for task-owned tests.
    DirBuilder::new().mode(0o700).create(directory)?;
    let meta = fs::symlink_metadata(directory)?;
    if !meta.is_dir() || meta.file_type().is_symlink() || meta.permissions().mode() & 0o777 != 0o700
    {
        return Err(std::io::Error::other("private directory permissions"));
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(directory.join(SNAPSHOT_FILE))?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() != 0 || meta.permissions().mode() & 0o777 != 0o600 {
        return Err(std::io::Error::other("private file permissions"));
    }
    Ok(file)
}
struct PrivateFile {
    file: File,
    deadline: u64,
    clock: ClockGuard,
}
impl PrivateFile {
    fn check(&mut self, error: SaveError) -> Result<(), SaveError> {
        self.clock
            .observe(sys::clock(), self.deadline)
            .map(|_| ())
            .map_err(|_| error)
    }
}
impl Sink for PrivateFile {
    fn write(&mut self, mut bytes: &[u8]) -> Result<(), SaveError> {
        while !bytes.is_empty() {
            self.check(SaveError::Write)?;
            let written = self.file.write(bytes).map_err(|_| SaveError::Write)?;
            self.check(SaveError::Write)?;
            if written == 0 || written > bytes.len() {
                return Err(SaveError::Write);
            }
            bytes = &bytes[written..];
        }
        Ok(())
    }
    fn readback(&mut self) -> Result<Vec<u8>, SaveError> {
        self.check(SaveError::Readback)?;
        let meta = self.file.metadata().map_err(|_| SaveError::Readback)?;
        self.check(SaveError::Readback)?;
        if !meta.is_file()
            || meta.len() > dross_abi::MSG_BYTES as u64
            || meta.permissions().mode() & 0o777 != 0o600
        {
            return Err(SaveError::Readback);
        }
        self.file
            .seek(SeekFrom::Start(0))
            .map_err(|_| SaveError::Readback)?;
        self.check(SaveError::Readback)?;
        let mut bytes = vec![0; meta.len() as usize];
        let mut filled = 0;
        while filled < bytes.len() {
            self.check(SaveError::Readback)?;
            let read = self
                .file
                .read(&mut bytes[filled..])
                .map_err(|_| SaveError::Readback)?;
            self.check(SaveError::Readback)?;
            if read == 0 || read > bytes.len() - filled {
                return Err(SaveError::Readback);
            }
            filled += read;
        }
        let mut tail = [0];
        if self.file.read(&mut tail).map_err(|_| SaveError::Readback)? != 0 {
            return Err(SaveError::Mismatch);
        }
        self.check(SaveError::Readback)?;
        Ok(bytes)
    }
}
fn run() -> Result<(), String> {
    if std::env::args_os().len() != 1
        || std::env::var("DROSS_BOOTSTRAP").ok().as_deref() != Some("1")
    {
        return Err("requires a private Oscar bootstrap".into());
    }
    // SAFETY: SPAWN_LINUX installs the explicitly supplied bootstrap channel
    // at native handle1. It is not the Linux stdout descriptor namespace.
    let boot = unsafe { owned::BorrowedHandle::<owned::Untyped>::from_raw(Handle(1)) };
    let mut seed = owned::receive(boot, Deadline::from_now(Duration::from_secs(5)))
        .map_err(|e| format!("bootstrap {e:?}"))?;
    metadata(seed.bytes(), seed.handle_count()).map_err(|e| format!("bootstrap metadata {e:?}"))?;
    let snapshot = seed.take_handle(0).ok_or("missing snapshot endpoint")?;
    checked(&snapshot).map_err(|e| format!("snapshot endpoint {e:?}"))?;
    sys::close(Handle(1)).map_err(|e| format!("bootstrap close {e:?}"))?;
    ram_tmp().map_err(|e| format!("RAM admission {e}"))?;
    let file =
        open_private(Path::new(PRIVATE_DIRECTORY)).map_err(|e| format!("private file {e}"))?;
    sys::channel_write(snapshot.as_handle().as_raw(), SNAPSHOT_READY, &[])
        .map_err(|e| format!("ready {e:?}"))?;
    let message = owned::receive(
        snapshot.as_handle(),
        Deadline::from_now(Duration::from_secs(10)),
    )
    .map_err(|e| format!("snapshot receive {e:?}"))?;
    let mut sink = PrivateFile {
        file,
        deadline: sys::clock()
            .checked_add(5_000_000_000)
            .ok_or("clock overflow")?,
        clock: ClockGuard::new(),
    };
    let ack = apple_otp_check::save(&mut sink, message.bytes())
        .map_err(|e| format!("snapshot save {e:?}"))?;
    if message.handle_count() != 0 {
        return Err("unexpected snapshot attachments; raw bytes saved".into());
    }
    sys::channel_write(snapshot.as_handle().as_raw(), &ack, &[])
        .map_err(|e| format!("saved ACK {e:?}"))?;
    println!(
        "apple-otp-export: private {PRIVATE_DIRECTORY}/{SNAPSHOT_FILE} saved and read back, bytes={}; saved ACK is not a hardware success proof",
        message.bytes().len()
    );
    match inspect(message.bytes()) {
        Ok(Inspection::Diagnostic { capture, error }) => println!(
            "apple-otp-export: DIAGNOSTIC EROM_words={} topology_complete={} components={} OTP_halfwords={} fault={:?} data_check={error:?}; no OTP parser authority",
            capture.erom.len(),
            capture.topology_complete,
            capture.component_count,
            capture.otp.len(),
            capture.fault
        ),
        Ok(Inspection::Complete { capture, otp }) => println!(
            "apple-otp-export: DATA COMPLETE EROM_words={} components={} OTP_halfwords={} tuple_parse={}; filenames deferred pending observed board/antenna",
            capture.erom.len(),
            capture.component_count,
            capture.otp.len(),
            if otp.is_ok() { "OK" } else { "FAILED" }
        ),
        Err(error) => {
            println!("apple-otp-export: malformed private frame {error:?}; exact bytes saved")
        }
    }
    Ok(())
}
fn main() {
    if let Err(error) = run() {
        eprintln!("apple-otp-export: STOP {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bootstrap_and_ram_admission_reject_extra_authority_or_disk_types() {
        assert!(metadata(b"@snapshot\nprogram apple-otp-export\nboot-epoch 7\n", 1).is_ok());
        for (bytes, count) in [
            (b"@directory\n".as_slice(), 1),
            (b"@snapshot\n@extra\n".as_slice(), 2),
            (b"@snapshot\n@extra\n".as_slice(), 1),
            (b"@snapshot\nprogram wrong\n".as_slice(), 1),
            (
                b"@snapshot\nprogram apple-otp-export\nprogram apple-otp-export\n".as_slice(),
                1,
            ),
            (b"@snapshot\nboot-epoch bad\n".as_slice(), 1),
            (b"@snapshot\n\n".as_slice(), 1),
            (b"@snapshot\n\xff\n".as_slice(), 1),
        ] {
            assert!(metadata(bytes, count).is_err());
        }
        assert!(memory_filesystem(0x01021994));
        for kind in [0, 0xef53, 0x6969, -1] {
            assert!(!memory_filesystem(kind));
        }
    }
    #[test]
    fn private_file_creation_is_exclusive_and_permissions_precede_ready() {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../../../target/apple-m2/wifi-otp/export-file-test");
        assert!(
            !directory.exists(),
            "previous test artifact must be cleaned"
        );
        fs::create_dir_all(directory.parent().unwrap()).unwrap();
        let mut file = open_private(&directory).unwrap();
        assert_eq!(
            fs::metadata(&directory).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        assert!(open_private(&directory).is_err());
        file.write_all(b"partial diagnostic snapshot").unwrap();
        file.seek(SeekFrom::Start(0)).unwrap();
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"partial diagnostic snapshot");
        drop(file);
        fs::remove_file(directory.join(SNAPSHOT_FILE)).unwrap();
        fs::remove_dir(directory).unwrap();
    }
}
