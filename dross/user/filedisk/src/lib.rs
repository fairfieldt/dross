//! filedisk's library: from the sectors of a whole disk to the extent map of one file on its Windows partition, and
//! the translation of block requests through that map. Nothing here makes a system call, so host tests reach all of it
//! (tests/); the service (main.rs) reads the disk through its block client (`lower`, the one module that does) and
//! answers its own client through the map.
//!
//! `locate` reads, and only reads: the MBR (and the extended partition's chain), then the NTFS or FAT32 volume that
//! holds the configured path. It refuses (`Refused`) unless the volume is one Windows left cleanly and the file is
//! plain data in clusters of its own; see README.md for every condition and what the user does about each. What it
//! returns is a `Map`: the file's bytes, in order, as ranges of the disk. Writes go only inside those ranges
//! (`Map::holds`), and nothing else on the disk is ever written: no table, directory, FAT, MFT record, bitmap,
//! journal or timestamp.
#![cfg_attr(not(test), no_std)]
extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

pub mod fat;
pub mod io;
pub mod map;
pub mod proof;
pub mod mbr;
pub mod name;
pub mod ntfs;
mod refusal;
#[cfg(feature = "native")]
pub mod lower;

pub use map::{Extent, Map};
pub use mbr::Partition;
pub use refusal::{Refusal, Refused};

/// The disk's sector: what MBR addresses count, and the only block size filedisk reads or serves.
pub const SECTOR: usize = 512;
/// The image's size must be a whole number of these: ext4's block.
pub const IMAGE_BLOCK: u64 = 4096;
/// The largest file a `copyN` copies.
pub const COPY_LIMIT: u64 = 1 << 20;

/// The whole disk, as filedisk's library reads it.
pub trait Disk {
    /// The disk's size in 512-byte sectors.
    fn sectors(&self) -> u64;
    /// `buf.len() / 512` sectors from `sector` into `buf`. The library asks only for whole sectors inside the disk.
    fn read(&mut self, sector: u64, buf: &mut [u8]) -> Result<(), Refusal>;
}

/// What the service was asked to serve (its init.conf line).
#[derive(Clone, Copy, Debug)]
pub struct Config<'a> {
    /// The file, from the partition's root: `/dross/data.img` (or with `\`). ASCII; compared without case.
    pub path: &'a str,
    /// Only this partition (Linux numbering: 1-4 primary, 5 on logical), if given. Without it the path must be on
    /// exactly one NTFS or FAT32 partition.
    pub partition: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filesystem {
    Ntfs { major: u8, minor: u8, cluster: u64 },
    Fat32 { cluster: u64 },
}

/// The file found, checked, and its map.
#[derive(Debug)]
pub struct Found {
    pub partition: Partition,
    pub filesystem: Filesystem,
    pub map: Map,
    /// The file's size in bytes: the map's, but for a copy, whose map ends at its last sector's end.
    pub size: u64,
    /// NTFS: the file's MFT record. FAT32: its first cluster.
    pub record: u64,
    /// Runs or chain pieces the filesystem keeps the file in (before `map` joins neighbours on disk).
    pub fragments: usize,
    /// NTFS: its runs continue in other MFT records, through `$ATTRIBUTE_LIST`.
    pub attribute_list: bool,
}

/// Finds `config.path` on `disk`, checks that the volume and the file are safe to write through, and maps the file.
/// `notes` gets a line for each partition looked at, for the log.
pub fn locate<D: Disk>(disk: &mut D, config: &Config, notes: &mut Vec<String>) -> Result<Found, Refused> {
    locate_as(disk, config, notes, false)
}

/// As `locate`, for a file only ever read and copied whole (a `copyN`, such as a driver's microcode from Windows' own
/// folders): the same checks of the volume and the file, but any size up to `COPY_LIMIT`.
pub fn locate_copy<D: Disk>(disk: &mut D, config: &Config, notes: &mut Vec<String>) -> Result<Found, Refused> {
    locate_as(disk, config, notes, true)
}

fn locate_as<D: Disk>(disk: &mut D, config: &Config, notes: &mut Vec<String>, copy: bool) -> Result<Found, Refused> {
    let path = name::parse(config.path).map_err(Refused::disk)?;
    let partitions = mbr::partitions(disk).map_err(Refused::disk)?;
    let candidates: Vec<Partition> = match config.partition {
        Some(number) => match partitions.iter().find(|p| p.number == number) {
            Some(p) if p.is_candidate() => alloc::vec![*p],
            found => return Err(Refused::disk(Refusal::NoPartition { number, kind: found.map(|p| p.kind) })),
        },
        None => partitions.iter().filter(|p| p.is_candidate()).copied().collect(),
    };
    let pinned = config.partition.is_some();
    let mut hits = Vec::new();
    for partition in candidates {
        let held = match partition.filesystem() {
            mbr::Kind::Ntfs => ntfs::Ntfs::open(disk, &partition).and_then(|v| Ok(v.lookup(disk, &path)?.map(|_| ()))),
            mbr::Kind::Fat32 => fat::Fat::open(disk, &partition).and_then(|v| Ok(v.lookup(disk, &path)?.map(|_| ()))),
        };
        match held {
            Ok(Some(())) => {
                notes.push(alloc::format!("partition {}: {}, holds {}", partition.number, partition.describe(), config.path));
                hits.push(partition);
            }
            Ok(None) => notes.push(alloc::format!("partition {}: {}, no {}", partition.number, partition.describe(), config.path)),
            // A partition typed NTFS or FAT32 that holds another filesystem (exFAT shares NTFS's type) isn't searched.
            Err(Refusal::NotThisFilesystem) if !pinned => {
                notes.push(alloc::format!("partition {}: type {:#04x} but not {}: not searched", partition.number,
                    partition.kind, partition.describe()));
            }
            Err(refusal) => return Err(Refused { partition: Some(partition.number), refusal, searching: !pinned }),
        }
    }
    let partition = match hits[..] {
        [one] => one,
        [] => return Err(Refused::disk(Refusal::NotFound)),
        _ => return Err(Refused::disk(Refusal::Ambiguous(hits.iter().map(|p| p.number).collect()))),
    };
    let refused = |refusal| Refused { partition: Some(partition.number), refusal, searching: false };
    match partition.filesystem() {
        mbr::Kind::Ntfs => {
            let volume = ntfs::Ntfs::open(disk, &partition).map_err(refused)?;
            volume.check(disk).map_err(refused)?;
            let record = volume.lookup(disk, &path).map_err(refused)?.ok_or(refused(Refusal::NotFound))?;
            let file = volume.file_map(disk, record, copy).map_err(refused)?;
            Ok(Found {
                partition,
                filesystem: Filesystem::Ntfs { major: volume.version.0, minor: volume.version.1, cluster: volume.cluster },
                map: file.map,
                size: file.size,
                record: record & ntfs::RECORD_MASK,
                fragments: file.fragments,
                attribute_list: file.attribute_list,
            })
        }
        mbr::Kind::Fat32 => {
            let volume = fat::Fat::open(disk, &partition).map_err(refused)?;
            volume.check(disk).map_err(refused)?;
            let entry = volume.lookup(disk, &path).map_err(refused)?.ok_or(refused(Refusal::NotFound))?;
            let file = volume.file_map(disk, &entry, copy).map_err(refused)?;
            Ok(Found {
                partition,
                filesystem: Filesystem::Fat32 { cluster: volume.cluster },
                map: file.map,
                size: file.size,
                record: entry.first_cluster as u64,
                fragments: file.fragments,
                attribute_list: false,
            })
        }
    }
}

/// Reads `buf.len()` bytes at byte `at` of the disk: whole sectors only.
pub(crate) fn read_bytes<D: Disk>(disk: &mut D, at: u64, buf: &mut [u8]) -> Result<(), Refusal> {
    let sector = SECTOR as u64;
    if !at.is_multiple_of(sector) || !(buf.len() as u64).is_multiple_of(sector) {
        return Err(Refusal::Corrupt("a read not on sector boundaries"));
    }
    let end = at.checked_add(buf.len() as u64).ok_or(Refusal::Corrupt("a read past the disk"))?;
    if end > disk.sectors().saturating_mul(sector) {
        return Err(Refusal::Corrupt("a read past the end of the disk"));
    }
    if buf.is_empty() {
        return Ok(());
    }
    disk.read(at / sector, buf)
}

pub(crate) fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}
pub(crate) fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}
pub(crate) fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}
