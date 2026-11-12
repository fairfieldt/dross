//! Read a known Android system property file through fsd's native file protocol.
//! Only READ is requested; no sync, write, create or filesystem replay path.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    println,
    protocol::filesystem::{Directory, FileError, open_flags},
};
dross_rt::main!(main);
fn run(boot: &Bootstrap) -> Result<(), FileError> {
    let endpoint = boot.handle("files").ok_or(FileError::Failed)?;
    let mut directory = Directory::new(unsafe { OwnedHandle::from_raw(endpoint) })?;
    let deadline = Deadline::from_now(Duration::from_secs(3));
    for path in ["system/build.prop", "build.prop"] {
        let mut file = match directory.open(path, open_flags::READ, deadline) {
            Ok(file) => file,
            Err(FileError::NotFound) => continue,
            Err(e) => return Err(e),
        };
        let info = file.info(deadline)?;
        let bytes = file.read(0, 4096, deadline)?;
        if bytes.is_empty() || info.size == 0 {
            return Err(FileError::Failed);
        }
        println!(
            "ufs-file-check: {path} size={} read={} CRC={:08x}",
            info.size,
            bytes.len(),
            ufsd::gpt::crc32(&bytes)
        );
        return Ok(());
    }
    Err(FileError::NotFound)
}
fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("readonly fs client bootstrap");
    match run(&boot) {
        Ok(()) => {
            println!("ufs-file-check: readonly fsd file read PASS");
            0
        }
        Err(e) => {
            println!("ufs-file-check: {e:?}");
            1
        }
    }
}
