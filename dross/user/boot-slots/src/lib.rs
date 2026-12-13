//! Boot image slots on a FAT partition, for every platform whose stage 1 loads its next stage from FAT: hallow's
//! DROSSBOOT through apple-ans, and EFI system partitions elsewhere.
//!
//! Layout, as aarch64/apple/stage2_slots.py writes it from macOS:
//!   dross/boot.bin      what stage 1 loads
//!   dross/previous.bin  the image before it
//!   dross/rollback      if present, stage 1 loads previous.bin (set by hand)
//!   dross/trial         boot.bin has not yet booted OK; a start that ends in a watchdog reset loads previous.bin
//!   dross/slots.json    hashes of both and how many installs there have been, for people and tools
//!
//! The trial marker is a GRUB environment block (`trial_marker`): its `dross_trial` names this trial, by the image's
//! SHA-256 and the install's number. A stage 1 that can't write the slots but can record elsewhere what it started
//! (GRUB on the Sony VAIO, in its grubenv on C:) tells the second start of one trial from the first start of the
//! next, even when both install the same image. A stage 1 that only asks whether the marker is there (hallow's m1n1)
//! needn't read it.
//!
//! An install writes next.bin and checks its SHA-256 before anything else changes, then renames: previous.bin goes,
//! boot.bin becomes previous.bin, next.bin becomes boot.bin. An interruption leaves an image stage 1 can load: it
//! falls back to previous.bin when boot.bin can't be opened.
#![no_std]
extern crate alloc;
#[cfg(any(test, feature = "host"))]
extern crate std;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::fmt::Debug;
use fatfs::{FileSystem, FsOptions, IoBase, Read, ReadWriteSeek, Seek, SeekFrom, Write};
use sha2::{Digest, Sha256};

pub const DIR: &str = "dross";
pub const BOOT: &str = "dross/boot.bin";
pub const PREVIOUS: &str = "dross/previous.bin";
pub const NEXT: &str = "dross/next.bin";
pub const FAILED: &str = "dross/failed.bin";
pub const ROLLBACK: &str = "dross/rollback";
pub const TRIAL: &str = "dross/trial";
pub const RECORD: &str = "dross/slots.json";
/// One start of the machine's other system, for stage 1 (other_once).
pub const OTHER_ONCE: &str = "dross/other-once";
const CHUNK: usize = 1 << 20;
/// The trial marker's size: GRUB's environment block, as grub-editenv makes one.
pub const TRIAL_BYTES: usize = 1024;
const ENVIRONMENT_BLOCK: &str = "# GRUB Environment Block\n";

/// A partition, addressed in its own blocks from 0.
pub trait BlockDevice {
    type Error: Debug;
    fn block_bytes(&self) -> usize;
    fn blocks(&self) -> u64;
    /// The most blocks one read or write may move.
    fn most_blocks(&self) -> u32;
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), Self::Error>;
    fn write(&mut self, lba: u64, buf: &[u8]) -> Result<(), Self::Error>;
    fn flush(&mut self) -> Result<(), Self::Error>;
}

/// A borrowed device, so that one can be read directly again once a file system over it is done with.
impl<B: BlockDevice> BlockDevice for &mut B {
    type Error = B::Error;
    fn block_bytes(&self) -> usize {
        (**self).block_bytes()
    }
    fn blocks(&self) -> u64 {
        (**self).blocks()
    }
    fn most_blocks(&self) -> u32 {
        (**self).most_blocks()
    }
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), Self::Error> {
        (**self).read(lba, buf)
    }
    fn write(&mut self, lba: u64, buf: &[u8]) -> Result<(), Self::Error> {
        (**self).write(lba, buf)
    }
    fn flush(&mut self) -> Result<(), Self::Error> {
        (**self).flush()
    }
}

/// Reads `buf.len()` bytes at byte `at` of the device, which needn't be whole blocks.
pub fn read_bytes<B: BlockDevice>(device: &mut B, at: u64, buf: &mut [u8]) -> Result<(), B::Error> {
    let size = device.block_bytes() as u64;
    let most = (device.most_blocks().max(1) as u64 * size) as usize;
    let mut block = Vec::new();
    let mut done = 0;
    while done < buf.len() {
        let here = at + done as u64;
        let offset = (here % size) as usize;
        let whole = ((buf.len() - done) / size as usize) * size as usize;
        if offset == 0 && whole > 0 {
            let take = whole.min(most);
            device.read(here / size, &mut buf[done..done + take])?;
            done += take;
        } else {
            block.resize(size as usize, 0);
            device.read(here / size, &mut block)?;
            let take = (size as usize - offset).min(buf.len() - done);
            buf[done..done + take].copy_from_slice(&block[offset..offset + take]);
            done += take;
        }
    }
    Ok(())
}

#[derive(Debug)]
pub enum DiskError<E> {
    Device(E),
    /// A transfer past the partition's end; the device is never asked for it.
    OutOfRange,
    Eof,
}

impl<E: Debug> fatfs::IoError for DiskError<E> {
    fn is_interrupted(&self) -> bool {
        false
    }
    fn new_unexpected_eof_error() -> Self {
        DiskError::Eof
    }
    fn new_write_zero_error() -> Self {
        DiskError::Eof
    }
}

/// Byte-addressed storage over a BlockDevice for fatfs. Whole aligned blocks move directly, up to `most_blocks` at a
/// time; partial blocks go through a one-block cache, written through.
pub struct Disk<B: BlockDevice> {
    device: B,
    position: u64,
    block: Vec<u8>,
    cached: Option<u64>,
}

impl<B: BlockDevice> Disk<B> {
    pub fn new(device: B) -> Self {
        let block = vec![0; device.block_bytes()];
        Disk { device, position: 0, block, cached: None }
    }

    pub fn into_inner(self) -> B {
        self.device
    }

    fn bytes(&self) -> u64 {
        self.device.blocks() * self.device.block_bytes() as u64
    }

    fn load(&mut self, lba: u64) -> Result<(), DiskError<B::Error>> {
        if self.cached != Some(lba) {
            self.cached = None;
            self.device.read(lba, &mut self.block).map_err(DiskError::Device)?;
            self.cached = Some(lba);
        }
        Ok(())
    }
}

impl<B: BlockDevice> IoBase for Disk<B> {
    type Error = DiskError<B::Error>;
}

impl<B: BlockDevice> Read for Disk<B> {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
        let size = self.device.block_bytes() as u64;
        let len = (buf.len() as u64).min(self.bytes().saturating_sub(self.position)) as usize;
        let mut done = 0;
        while done < len {
            let lba = self.position / size;
            let offset = (self.position % size) as usize;
            let whole = (len - done) / size as usize;
            if offset == 0 && whole > 0 {
                let count = whole.min(self.device.most_blocks() as usize);
                let bytes = count * size as usize;
                self.device.read(lba, &mut buf[done..done + bytes]).map_err(DiskError::Device)?;
                done += bytes;
                self.position += bytes as u64;
            } else {
                self.load(lba)?;
                let take = (size as usize - offset).min(len - done);
                buf[done..done + take].copy_from_slice(&self.block[offset..offset + take]);
                done += take;
                self.position += take as u64;
            }
        }
        Ok(done)
    }
}

impl<B: BlockDevice> Write for Disk<B> {
    fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
        let size = self.device.block_bytes() as u64;
        if self.position + buf.len() as u64 > self.bytes() {
            return Err(DiskError::OutOfRange);
        }
        let mut done = 0;
        while done < buf.len() {
            let lba = self.position / size;
            let offset = (self.position % size) as usize;
            let whole = (buf.len() - done) / size as usize;
            if offset == 0 && whole > 0 {
                let count = whole.min(self.device.most_blocks() as usize);
                let bytes = count * size as usize;
                self.device.write(lba, &buf[done..done + bytes]).map_err(DiskError::Device)?;
                if self.cached.is_some_and(|cached| cached >= lba && cached < lba + count as u64) {
                    self.cached = None;
                }
                done += bytes;
                self.position += bytes as u64;
            } else {
                self.load(lba)?;
                let take = (size as usize - offset).min(buf.len() - done);
                self.block[offset..offset + take].copy_from_slice(&buf[done..done + take]);
                self.device.write(lba, &self.block).map_err(DiskError::Device)?;
                done += take;
                self.position += take as u64;
            }
        }
        Ok(done)
    }

    fn flush(&mut self) -> Result<(), Self::Error> {
        self.device.flush().map_err(DiskError::Device)
    }
}

impl<B: BlockDevice> Seek for Disk<B> {
    fn seek(&mut self, from: SeekFrom) -> Result<u64, Self::Error> {
        let target = match from {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::End(delta) => self.bytes().checked_add_signed(delta),
            SeekFrom::Current(delta) => self.position.checked_add_signed(delta),
        };
        match target {
            Some(at) if at <= self.bytes() => {
                self.position = at;
                Ok(at)
            }
            _ => Err(DiskError::OutOfRange),
        }
    }
}

/// What the slots hold. Sizes in bytes; hashes from slots.json when it has them.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub boot: Option<u64>,
    pub previous: Option<u64>,
    pub next: Option<u64>,
    pub rollback: bool,
    pub trial: bool,
    pub boot_sha256: Option<String>,
    pub previous_sha256: Option<String>,
    /// The trial marker's `dross_trial` (`trial_marker`), while there is one.
    pub trial_id: Option<String>,
}

pub type Outcome<T> = core::result::Result<T, String>;

fn fail<E: Debug>(what: &str) -> impl FnOnce(E) -> String + '_ {
    move |error| format!("{what}: {error:?}")
}

fn size_of<IO: ReadWriteSeek>(fs: &FileSystem<IO>, path: &str) -> Option<u64> {
    let mut file = fs.root_dir().open_file(path).ok()?;
    file.seek(SeekFrom::End(0)).ok()
}

fn exists<IO: ReadWriteSeek>(fs: &FileSystem<IO>, path: &str) -> bool {
    fs.root_dir().open_file(path).is_ok()
}

fn remove_if<IO: ReadWriteSeek>(fs: &FileSystem<IO>, path: &str) -> Outcome<()> {
    match fs.root_dir().remove(path) {
        Ok(()) | Err(fatfs::Error::NotFound) => Ok(()),
        Err(error) => Err(format!("remove {path}: {error:?}")),
    }
}

fn write_text<IO: ReadWriteSeek>(fs: &FileSystem<IO>, path: &str, text: &str) -> Outcome<()> {
    let mut file = fs.root_dir().create_file(path).map_err(fail(path))?;
    file.truncate().map_err(fail(path))?;
    let mut rest = text.as_bytes();
    while !rest.is_empty() {
        let wrote = file.write(rest).map_err(fail(path))?;
        if wrote == 0 {
            return Err(format!("{path}: short write"));
        }
        rest = &rest[wrote..];
    }
    file.flush().map_err(fail(path))
}

fn read_text<IO: ReadWriteSeek>(fs: &FileSystem<IO>, path: &str) -> Option<String> {
    let mut file = fs.root_dir().open_file(path).ok()?;
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 512];
    loop {
        match file.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => bytes.extend_from_slice(&chunk[..n]),
            Err(_) => return None,
        }
        if bytes.len() > 65536 {
            return None;
        }
    }
    String::from_utf8(bytes).ok()
}

/// The 64-hex-digit value of `"key": "..."` in slots.json, the only shape this crate and stage2_slots.py write.
fn record_value(record: &str, key: &str) -> Option<String> {
    let at = record.find(&format!("\"{key}\": \""))? + key.len() + 5;
    let value = record.get(at..at + 64)?;
    value.bytes().all(|b| b.is_ascii_hexdigit()).then(|| value.to_string())
}

/// The decimal value of `"key": N` in slots.json.
fn record_number(record: &str, key: &str) -> Option<u64> {
    let at = record.find(&format!("\"{key}\": "))? + key.len() + 4;
    let digits = record.get(at..)?.bytes().take_while(u8::is_ascii_digit).count();
    record.get(at..at + digits)?.parse().ok()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// slots.json. `installs` counts every install; the trial marker's name for a trial carries it.
fn record<IO: ReadWriteSeek>(fs: &FileSystem<IO>, boot: Option<&str>, previous: Option<&str>, installs: u64) -> Outcome<()> {
    let mut text = String::from("{\n");
    for (key, value) in [("boot", boot), ("previous", previous)] {
        if let Some(value) = value {
            text.push_str(&format!("  \"{key}\": \"{value}\",\n"));
        }
    }
    text.push_str(&format!("  \"installs\": {installs},\n  \"rollback\": {},\n  \"trial\": {}\n}}\n",
        exists(fs, ROLLBACK), exists(fs, TRIAL)));
    write_text(fs, RECORD, &text)
}

/// The trial marker for the `install`th install, of the image whose SHA-256 is `sha256` (hex): a GRUB environment
/// block of TRIAL_BYTES, `#` to its end as grub-editenv writes one, whose `dross_trial` is `SHA256-INSTALL`.
pub fn trial_marker(sha256: &str, install: u64) -> String {
    let mut text = String::from(ENVIRONMENT_BLOCK);
    text.push_str("# boot.bin has not yet booted OK; a start that ends in a watchdog reset loads previous.bin.\n");
    text.push_str(&format!("dross_trial={sha256}-{install}\n"));
    while text.len() < TRIAL_BYTES {
        text.push('#');
    }
    text
}

/// Asks stage 1 for one start of the machine's other system (the VAIO's Windows XP: vaio/xp.py's grub.cfg) by
/// writing OTHER_ONCE, a GRUB environment block of TRIAL_BYTES whose `dross_other` is one more than the last request's.
/// Stage 1 keeps the last one it acted on in its own environment block, so each request is one start, and a stage 1
/// that can't write here needn't. Returns the request's number.
pub fn other_once<IO: ReadWriteSeek>(fs: &FileSystem<IO>) -> Outcome<u64> {
    let last = read_text(fs, OTHER_ONCE)
        .and_then(|text| text.lines().find_map(|line| line.strip_prefix("dross_other=")).and_then(|n| n.parse().ok()))
        .unwrap_or(0u64);
    let mut text = String::from(ENVIRONMENT_BLOCK);
    text.push_str("# The other system once: stage 1 starts it when dross_other is not the last it acted on.\n");
    text.push_str(&format!("dross_other={}\n", last + 1));
    while text.len() < TRIAL_BYTES {
        text.push('#');
    }
    let _ = fs.root_dir().create_dir(DIR);
    write_text(fs, OTHER_ONCE, &text)?;
    Ok(last + 1)
}

/// `dross_trial` from a trial marker that is an environment block with one.
fn trial_id(marker: &str) -> Option<String> {
    if !marker.starts_with(ENVIRONMENT_BLOCK) {
        return None;
    }
    marker.lines().find_map(|line| line.strip_prefix("dross_trial=")).map(String::from)
}

/// Stronger than the best-effort status display: an unreadable marker is not a
/// missing one. A pending rename, trial or rollback blocks a sleep transaction.
pub fn settled_for_sleep<IO: ReadWriteSeek>(fs: &FileSystem<IO>) -> bool {
    size_of(fs, BOOT).is_some_and(|n| n != 0)
        && [TRIAL, ROLLBACK, NEXT].into_iter().all(|p| matches!(fs.root_dir().open_file(p), Err(fatfs::Error::NotFound)))
}

pub fn status<IO: ReadWriteSeek>(fs: &FileSystem<IO>) -> Status {
    let record = read_text(fs, RECORD).unwrap_or_default();
    Status {
        boot: size_of(fs, BOOT),
        previous: size_of(fs, PREVIOUS),
        next: size_of(fs, NEXT),
        rollback: exists(fs, ROLLBACK),
        trial: exists(fs, TRIAL),
        boot_sha256: record_value(&record, "boot"),
        previous_sha256: record_value(&record, "previous"),
        trial_id: read_text(fs, TRIAL).as_deref().and_then(trial_id),
    }
}

fn hash_file<IO: ReadWriteSeek>(fs: &FileSystem<IO>, path: &str, buffer: &mut [u8]) -> Outcome<([u8; 32], u64)> {
    let mut file = fs.root_dir().open_file(path).map_err(fail(path))?;
    let mut digest = Sha256::new();
    let mut total = 0u64;
    loop {
        let n = file.read(buffer).map_err(fail(path))?;
        if n == 0 {
            break;
        }
        digest.update(&buffer[..n]);
        total += n as u64;
    }
    Ok((digest.finalize().into(), total))
}

/// Installs an image of `size` bytes with SHA-256 `sha256`, read from `source` (which fills a buffer and returns how
/// many bytes it gave; 0 at the end). With `trial`, the new boot.bin must boot OK before it counts (`confirm`).
/// Nothing but next.bin changes until the copy is checked.
pub fn install<IO: ReadWriteSeek>(
    fs: &FileSystem<IO>,
    size: u64,
    sha256: [u8; 32],
    source: &mut dyn FnMut(&mut [u8]) -> Outcome<usize>,
    trial: bool,
) -> Outcome<Status> {
    let root = fs.root_dir();
    if root.open_dir(DIR).is_err() {
        root.create_dir(DIR).map_err(fail(DIR))?;
    }
    remove_if(fs, NEXT)?;
    let mut buffer = vec![0u8; CHUNK];
    {
        let mut next = root.create_file(NEXT).map_err(fail(NEXT))?;
        let mut copied = 0u64;
        while copied < size {
            let want = ((size - copied) as usize).min(CHUNK);
            let got = source(&mut buffer[..want])?;
            if got == 0 {
                drop(next);
                remove_if(fs, NEXT)?;
                return Err(format!("image ended at {copied} of {size} bytes; nothing changed"));
            }
            let mut rest = &buffer[..got];
            while !rest.is_empty() {
                match next.write(rest) {
                    Ok(0) => return Err(String::from("next.bin: short write")),
                    Ok(n) => rest = &rest[n..],
                    Err(fatfs::Error::NotEnoughSpace) => {
                        drop(next);
                        remove_if(fs, NEXT)?;
                        return Err(String::from("not enough space for next.bin; nothing changed"));
                    }
                    Err(error) => return Err(format!("next.bin: {error:?}")),
                }
            }
            copied += got as u64;
        }
        next.flush().map_err(fail(NEXT))?;
    }
    let (written, total) = hash_file(fs, NEXT, &mut buffer)?;
    if written != sha256 || total != size {
        remove_if(fs, NEXT)?;
        return Err(format!("next.bin reads back as {} ({total} bytes), not {}; nothing changed", hex(&written), hex(&sha256)));
    }
    let record_before = read_text(fs, RECORD).unwrap_or_default();
    let previous_hash = record_value(&record_before, "boot");
    let installs = record_number(&record_before, "installs").unwrap_or(0) + 1;
    remove_if(fs, PREVIOUS)?;
    if exists(fs, BOOT) {
        root.rename(BOOT, &root, PREVIOUS).map_err(fail("boot.bin to previous.bin"))?;
    }
    root.rename(NEXT, &root, BOOT).map_err(fail("next.bin to boot.bin"))?;
    remove_if(fs, ROLLBACK)?;
    if trial {
        write_text(fs, TRIAL, &trial_marker(&hex(&sha256), installs))?;
    } else {
        remove_if(fs, TRIAL)?;
    }
    record(fs, Some(&hex(&sha256)), previous_hash.as_deref(), installs)?;
    Ok(status(fs))
}

/// boot.bin booted OK: it is no longer on trial.
pub fn confirm<IO: ReadWriteSeek>(fs: &FileSystem<IO>) -> Outcome<Status> {
    remove_if(fs, TRIAL)?;
    let before = read_text(fs, RECORD).unwrap_or_default();
    record(fs, record_value(&before, "boot").as_deref(), record_value(&before, "previous").as_deref(),
        record_number(&before, "installs").unwrap_or(0))?;
    Ok(status(fs))
}

/// A trial failed and stage 1 loaded previous.bin: make previous.bin current again and keep the failed image as
/// failed.bin for inspection.
pub fn revert<IO: ReadWriteSeek>(fs: &FileSystem<IO>) -> Outcome<Status> {
    if !exists(fs, PREVIOUS) {
        return Err(String::from("no previous.bin to revert to"));
    }
    let root = fs.root_dir();
    let before = read_text(fs, RECORD).unwrap_or_default();
    remove_if(fs, FAILED)?;
    if exists(fs, BOOT) {
        root.rename(BOOT, &root, FAILED).map_err(fail("boot.bin to failed.bin"))?;
    }
    root.rename(PREVIOUS, &root, BOOT).map_err(fail("previous.bin to boot.bin"))?;
    remove_if(fs, TRIAL)?;
    remove_if(fs, ROLLBACK)?;
    record(fs, record_value(&before, "previous").as_deref(), None, record_number(&before, "installs").unwrap_or(0))?;
    Ok(status(fs))
}

/// Sets the manual rollback marker: stage 1 loads previous.bin until it is cleared.
pub fn rollback<IO: ReadWriteSeek>(fs: &FileSystem<IO>) -> Outcome<Status> {
    if !exists(fs, PREVIOUS) {
        return Err(String::from("no previous.bin to roll back to"));
    }
    write_text(fs, ROLLBACK, "Load previous.bin. Remove this file, or install an image, to load boot.bin.\n")?;
    Ok(status(fs))
}

pub fn clear<IO: ReadWriteSeek>(fs: &FileSystem<IO>) -> Outcome<Status> {
    remove_if(fs, ROLLBACK)?;
    Ok(status(fs))
}

/// Writes, reads back and removes dross/write-check.txt: a write test that leaves the slots as they were.
pub fn check_write<IO: ReadWriteSeek>(fs: &FileSystem<IO>) -> Outcome<Status> {
    const CHECK: &str = "dross/write-check.txt";
    let text = "boot-slots write check: written, read back and removed.\n";
    let root = fs.root_dir();
    if root.open_dir(DIR).is_err() {
        return Err(String::from("no dross directory"));
    }
    write_text(fs, CHECK, text)?;
    let back = read_text(fs, CHECK);
    remove_if(fs, CHECK)?;
    if back.as_deref() != Some(text) {
        return Err(format!("{CHECK} read back as {back:?}"));
    }
    if exists(fs, CHECK) {
        return Err(format!("{CHECK} still there after removing it"));
    }
    Ok(status(fs))
}

/// Where `path` starts on the volume, in bytes (its first cluster), if it is there and holds anything.
pub fn place<IO: ReadWriteSeek>(fs: &FileSystem<IO>, path: &str) -> Option<u64> {
    let mut file = fs.root_dir().open_file(path).ok()?;
    let first = file.extents().next()?.ok()?;
    Some(first.offset)
}

/// Opens the FAT on a partition without touching access times.
pub fn open<B: BlockDevice>(device: B) -> Outcome<FileSystem<Disk<B>>> {
    FileSystem::new(Disk::new(device), FsOptions::new().update_accessed_date(false)).map_err(fail("FAT"))
}

pub mod update;
pub mod image;
#[cfg(feature = "native")]
pub mod block_channel;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod update_tests;
