// SPDX-License-Identifier: GPL-2.0-or-later
//! No MMIO, device resource, DMA, IRQ or radio capability. The trusted launcher
//! supplies a fresh directory confined to a private0700 RAM-backed directory.
use alloc::{vec, vec::Vec};
use apple_otp_check::{Inspection, SaveError, Sink, inspect};
use dross_abi::{rights, sys as number};
use dross_rt::{
    Error, Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::{self, OwnedHandle},
    println,
    protocol::filesystem::{Directory, File, open_flags},
    sys,
};
use pcid::apple::link::{SNAPSHOT_FILE, SNAPSHOT_READY};

fn checked(handle: &OwnedHandle) -> Result<(), Error> {
    let mut info = [0u64; 6];
    sys::raw(
        number::OBJECT_INFO,
        [
            handle.as_handle().as_raw().0 as u64,
            info.as_mut_ptr() as u64,
            0,
            0,
            0,
            0,
        ],
    )?;
    let required = (rights::READ | rights::WRITE | rights::WAIT) as u64;
    if info[0] != 2 || info[1] & required != required {
        return Err(Error::AccessDenied);
    }
    Ok(())
}
struct RamFile {
    file: File,
    deadline: Deadline,
}
impl Sink for RamFile {
    fn write(&mut self, bytes: &[u8]) -> Result<(), SaveError> {
        self.file
            .write_all(0, bytes, self.deadline)
            .map_err(|_| SaveError::Write)
    }
    fn readback(&mut self) -> Result<Vec<u8>, SaveError> {
        let info = self
            .file
            .info(self.deadline)
            .map_err(|_| SaveError::Readback)?;
        if info.size > dross_abi::MSG_BYTES as u64 || info.mode & 0o777 != 0o600 {
            return Err(SaveError::Readback);
        }
        let bytes = self
            .file
            .read_to_end(dross_abi::MSG_BYTES, self.deadline)
            .map_err(|_| SaveError::Readback)?;
        if bytes.len() as u64 != info.size {
            return Err(SaveError::Mismatch);
        }
        Ok(bytes)
    }
}
fn metadata(bytes: &[u8], count: usize) -> Result<Bootstrap, Error> {
    let text = core::str::from_utf8(bytes).map_err(|_| Error::InvalidArgs)?;
    let meta = Bootstrap::parse(bytes, &vec![Handle(0); count]);
    if count != 2
        || meta.handles.len() != 2
        || text.lines().filter(|l| l.starts_with('@')).count() != 2
        || meta.handles[0].0 == meta.handles[1].0
        || !meta
            .handles
            .iter()
            .all(|v| matches!(v.0.as_str(), "snapshot" | "directory"))
        || meta
            .values
            .iter()
            .enumerate()
            .any(|(i, v)| meta.values[..i].iter().any(|old| old.0 == v.0))
        || !meta.values.iter().all(|v| match v.0.as_str() {
            "program" => v.1 == "apple-otp-check",
            "boot-epoch" => meta.value_u64("boot-epoch").is_some(),
            _ => false,
        })
        || text
            .lines()
            .any(|l| l.is_empty() || (!l.starts_with('@') && !l.contains(' ')))
    {
        return Err(Error::InvalidArgs);
    }
    Ok(meta)
}
fn run(boot: Handle) -> Result<(), Error> {
    let mut seed = owned::receive(
        // SAFETY: boot is this process's live inherited bootstrap channel.
        unsafe { dross_rt::owned::BorrowedHandle::<dross_rt::owned::Untyped>::from_raw(boot) },
        Deadline::from_now(Duration::from_secs(5)),
    )?;
    let meta = metadata(seed.bytes(), seed.handle_count())?;
    let snapshot_at = meta
        .handles
        .iter()
        .position(|v| v.0 == "snapshot")
        .ok_or(Error::InvalidArgs)?;
    let directory_at = meta
        .handles
        .iter()
        .position(|v| v.0 == "directory")
        .ok_or(Error::InvalidArgs)?;
    let snapshot = seed.take_handle(snapshot_at).ok_or(Error::BadHandle)?;
    let directory = seed.take_handle(directory_at).ok_or(Error::BadHandle)?;
    checked(&snapshot)?;
    checked(&directory)?;
    sys::close(boot)?;
    let mut directory = Directory::new(directory).map_err(|_| Error::AccessDenied)?;
    let setup_deadline = Deadline::from_now(Duration::from_secs(5));
    let mut file = directory
        .open(
            SNAPSHOT_FILE,
            open_flags::READ | open_flags::WRITE | open_flags::CREATE | open_flags::EXCLUSIVE,
            setup_deadline,
        )
        .map_err(|_| Error::AccessDenied)?;
    file.set_permissions(0o600, setup_deadline)
        .map_err(|_| Error::AccessDenied)?;
    let info = file.info(setup_deadline).map_err(|_| Error::AccessDenied)?;
    if info.size != 0 || info.mode & 0o777 != 0o600 {
        return Err(Error::AccessDenied);
    }
    sys::channel_write(snapshot.as_handle().as_raw(), SNAPSHOT_READY, &[])?;
    let message = owned::receive(
        snapshot.as_handle(),
        Deadline::from_now(Duration::from_secs(10)),
    )?;
    // Keep received bytes even for a malformed diagnostic. Any unexpected
    // attachments are closed on Message drop and never become data authority.
    let attachments = message.handle_count();
    let bytes = message.bytes();
    let mut sink = RamFile {
        file,
        deadline: Deadline::from_now(Duration::from_secs(5)),
    };
    let ack = apple_otp_check::save(&mut sink, bytes).map_err(|error| {
        println!("apple-otp-check: snapshot save STOP {error:?}");
        Error::InvalidArgs
    })?;
    if attachments != 0 {
        return Err(Error::InvalidArgs);
    }
    sys::channel_write(snapshot.as_handle().as_raw(), &ack, &[])?;
    println!(
        "apple-otp-check: private {SNAPSHOT_FILE} saved and read back, bytes={}; saved ACK is not a hardware success proof",
        bytes.len()
    );
    match inspect(bytes) {
        Ok(Inspection::Diagnostic { capture, error }) => println!(
            "apple-otp-check: DIAGNOSTIC EROM_words={} topology_complete={} components={} OTP_halfwords={} fault={:?} data_check={error:?}; no OTP parser authority",
            capture.erom.len(),
            capture.topology_complete,
            capture.component_count,
            capture.otp.len(),
            capture.fault
        ),
        Ok(Inspection::Complete { capture, otp }) => println!(
            "apple-otp-check: DATA COMPLETE EROM_words={} components={} OTP_halfwords={} tuple_parse={}; filenames deferred pending observed board/antenna",
            capture.erom.len(),
            capture.component_count,
            capture.otp.len(),
            if otp.is_ok() { "OK" } else { "FAILED" }
        ),
        Err(error) => println!(
            "apple-otp-check: malformed private frame {error:?}; exact received bytes retained"
        ),
    }
    Ok(())
}
pub fn main(boot: Handle) -> i32 {
    match run(boot) {
        Ok(()) => 0,
        Err(error) => {
            println!("apple-otp-check: STOP {error:?}; no hardware capability");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_private_snapshot_and_fresh_directory_roles_are_admitted() {
        for good in [
            b"@snapshot\n@directory\n".as_slice(),
            b"@directory\n@snapshot\nprogram apple-otp-check\nboot-epoch 7\n",
        ] {
            assert!(metadata(good, 2).is_ok());
        }
        for (bytes, count) in [
            (b"@snapshot\n@directory\n".as_slice(), 1),
            (b"@snapshot\n@directory\n".as_slice(), 3),
            (b"@snapshot\n@snapshot\n".as_slice(), 2),
            (b"@snapshot\n@hardware\n".as_slice(), 2),
            (b"@snapshot\n@directory\n@extra\n".as_slice(), 2),
            (b"@snapshot\n@directory\nprogram wrong\n".as_slice(), 2),
            (
                b"@snapshot\n@directory\nprogram apple-otp-check\nprogram apple-otp-check\n"
                    .as_slice(),
                2,
            ),
            (b"@snapshot\n@directory\nboot-epoch bad\n".as_slice(), 2),
            (b"@snapshot\n@directory\n\n".as_slice(), 2),
            (b"@snapshot\n@directory\n\xff\n".as_slice(), 2),
        ] {
            assert!(metadata(bytes, count).is_err());
        }
    }
}
