//! NTFS, read only: enough to find one file by path, map its unnamed `$DATA`, and decide whether Windows left the
//! volume in a state where writing inside that file's clusters can harm nothing else.
//!
//! Layouts and checks follow ntfs-3g 2022.10.3 (`layout.h`, `logfile.h`, `bootsect.c`, `mst.c`, `volume.c`,
//! `logfile.c`), which is what Linux trusts for writing to volumes Windows made:
//! - the boot sector is checked as `ntfs_boot_sector_is_ntfs` does;
//! - every MFT record and index block gets its update-sequence fixups checked and applied (`ntfs_mst_post_read_fixup`),
//!   and a torn one is refused;
//! - `$MFTMirr`'s first four records must match `$MFT`'s (`ntfs_mount`);
//! - the volume must not be marked dirty, `$LogFile` must be clean and not version 2.0 (`ntfs_volume_check_logfile`,
//!   `ntfs_check_logfile`, `ntfs_is_logfile_clean`), and `hiberfil.sys` must not say Windows is hibernated
//!   (`ntfs_volume_check_hiberfile`).
//!
//! A directory is searched by walking its whole B+ tree from `$INDEX_ROOT` down through the `$INDEX_ALLOCATION`
//! nodes it points to, rather than by collation, so no `$UpCase` table is needed: only nodes the tree reaches are
//! read, never a stale block, and every entry is compared (name.rs).
use crate::{Disk, Map, Partition, Refusal, SECTOR, name, read_bytes, u16_at, u32_at, u64_at};
use alloc::vec;
use alloc::vec::Vec;

/// An MFT reference's record number; its top 16 bits are the record's sequence number.
pub const RECORD_MASK: u64 = (1 << 48) - 1;

pub const STANDARD_INFORMATION: u32 = 0x10;
pub const ATTRIBUTE_LIST: u32 = 0x20;
pub const FILE_NAME: u32 = 0x30;
pub const VOLUME_INFORMATION: u32 = 0x70;
pub const DATA: u32 = 0x80;
pub const INDEX_ROOT: u32 = 0x90;
pub const INDEX_ALLOCATION: u32 = 0xa0;
pub const REPARSE_POINT: u32 = 0xc0;
const END: u32 = 0xffff_ffff;

pub const MFT: u64 = 0;
pub const MFT_MIRROR: u64 = 1;
pub const LOG_FILE: u64 = 2;
pub const VOLUME: u64 = 3;
pub const ROOT: u64 = 5;
pub const BITMAP: u64 = 6;
pub const BOOT: u64 = 7;

/// MFT record flags.
const IN_USE: u16 = 0x0001;
const IS_DIRECTORY: u16 = 0x0002;
/// Attribute flags: compression's mask, encryption, sparseness.
const COMPRESSED: u16 = 0x00ff;
const ENCRYPTED: u16 = 0x4000;
const SPARSE: u16 = 0x8000;
/// `$STANDARD_INFORMATION` file attributes that mean the data is not plain bytes in the file's clusters.
const FILE_SPARSE: u32 = 0x0200;
const FILE_REPARSE_POINT: u32 = 0x0400;
const FILE_COMPRESSED: u32 = 0x0800;
const FILE_OFFLINE: u32 = 0x1000;
const FILE_ENCRYPTED: u32 = 0x4000;
/// `$Volume` flags that refuse: dirty, and chkdsk under way.
const VOLUME_IS_DIRTY: u16 = 0x0001;
const VOLUME_CHKDSK_UNDERWAY: u16 = 0x4000;
/// Index entry flags.
const ENTRY_NODE: u16 = 0x0001;
const ENTRY_END: u16 = 0x0002;
/// `$I30`, the name of a directory's file-name index.
const I30: [u16; 4] = [b'$' as u16, b'I' as u16, b'3' as u16, b'0' as u16];
/// The most bytes of `$ATTRIBUTE_LIST` read: far more than any file has.
const MOST_LIST: u64 = 256 * 1024;

/// `length` clusters from VCN `vcn`, at LCN `lcn`, or a hole.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
    pub vcn: u64,
    pub lcn: Option<u64>,
    pub length: u64,
}

/// One attribute, out of its record.
#[derive(Clone, Debug)]
pub struct Attr {
    pub kind: u32,
    pub name: Vec<u16>,
    pub flags: u16,
    pub instance: u16,
    pub body: Body,
}

#[derive(Clone, Debug)]
pub enum Body {
    Resident(Vec<u8>),
    /// The sizes mean something only in the extent whose `lowest` is 0.
    Runs { lowest: u64, highest: u64, runs: Vec<Run>, allocated: u64, size: u64, initialized: u64 },
}

/// A file's base record and its attributes, wherever they are kept.
#[derive(Clone, Debug)]
pub struct File {
    /// Its reference: record number, and its sequence number in the top 16 bits.
    pub reference: u64,
    pub flags: u16,
    pub attributes: Vec<Attr>,
    /// Some attributes are in other records, through `$ATTRIBUTE_LIST`.
    pub listed: bool,
}

/// One named attribute of a file, its extents joined.
#[derive(Clone, Debug)]
pub enum Stream {
    Resident(Vec<u8>),
    Runs { runs: Vec<Run>, allocated: u64, size: u64, initialized: u64, flags: u16, extents: usize },
}

/// The image file, mapped and checked.
#[derive(Debug)]
pub struct Image {
    pub map: Map,
    /// The file's size in bytes (a copy's map runs on to its last sector's end).
    pub size: u64,
    pub fragments: usize,
    /// Its data's runs continue in other MFT records.
    pub attribute_list: bool,
}

#[derive(Debug)]
pub struct Ntfs {
    /// The partition's first byte and its bytes on the disk.
    pub start: u64,
    pub partition: core::ops::Range<u64>,
    pub cluster: u64,
    pub clusters: u64,
    pub record_size: usize,
    pub mft_lcn: u64,
    pub mirror_lcn: u64,
    /// `$MFT`'s own runs, and how many records it holds.
    pub mft: Vec<Run>,
    pub records: u64,
    pub version: (u8, u8),
    pub volume_flags: u16,
}

fn corrupt(what: &'static str) -> Refusal {
    Refusal::Corrupt(what)
}

/// A little-endian signed integer of `bytes.len()` (1 to 8) bytes.
fn signed(bytes: &[u8]) -> i64 {
    let mut value = if bytes.last().is_some_and(|b| b & 0x80 != 0) { -1i64 } else { 0 };
    for &b in bytes.iter().rev() {
        value = value << 8 | b as i64;
    }
    value
}

/// Checks and applies a record's update-sequence fixups (ntfs-3g `ntfs_mst_post_read_fixup`): the last two bytes of
/// each 512-byte stride must hold the sequence number, and get back what the array kept of them. A mismatch is a write
/// that was torn by a crash.
pub fn fixup(buf: &mut [u8], magic: &[u8; 4]) -> Result<(), Refusal> {
    if &buf[..4] == b"BAAD" {
        return Err(corrupt("a record Windows marked as torn (BAAD)"));
    }
    if &buf[..4] != magic {
        return Err(corrupt("a record without its magic number"));
    }
    let (offset, count) = (u16_at(buf, 4) as usize, u16_at(buf, 6) as usize);
    if !buf.len().is_multiple_of(SECTOR) || offset % 2 != 0 || count != 1 + buf.len() / SECTOR || offset + count * 2 > SECTOR - 2 {
        return Err(corrupt("a record whose update sequence array doesn't fit it"));
    }
    let usn = [buf[offset], buf[offset + 1]];
    for i in 1..count {
        if buf[i * SECTOR - 2..i * SECTOR] != usn {
            return Err(corrupt("a record torn by an interrupted write (update sequence mismatch)"));
        }
    }
    for i in 1..count {
        let saved = [buf[offset + 2 * i], buf[offset + 2 * i + 1]];
        buf[i * SECTOR - 2..i * SECTOR].copy_from_slice(&saved);
    }
    Ok(())
}

/// The runs of a mapping-pairs array for VCNs `lowest` to `highest` (-1 for none), each inside `clusters`.
pub fn decode_runs(pairs: &[u8], lowest: i64, highest: i64, clusters: u64) -> Result<Vec<Run>, Refusal> {
    if lowest < 0 || highest < -1 || highest < lowest - 1 || highest == i64::MAX {
        return Err(corrupt("an attribute's VCN range runs backwards"));
    }
    let mut runs = Vec::new();
    let (mut vcn, mut lcn, mut i) = (lowest as u64, 0i64, 0usize);
    while i < pairs.len() && pairs[i] != 0 {
        let (length_bytes, offset_bytes) = ((pairs[i] & 0x0f) as usize, (pairs[i] >> 4) as usize);
        i += 1;
        if length_bytes == 0 || length_bytes > 8 || offset_bytes > 8 || i + length_bytes + offset_bytes > pairs.len() {
            return Err(corrupt("a malformed run list"));
        }
        let length = signed(&pairs[i..i + length_bytes]);
        i += length_bytes;
        if length <= 0 {
            return Err(corrupt("a run of no clusters"));
        }
        let length = length as u64;
        let at = if offset_bytes == 0 {
            None
        } else {
            lcn = lcn.checked_add(signed(&pairs[i..i + offset_bytes])).ok_or(corrupt("a run list that overflows"))?;
            i += offset_bytes;
            if lcn < 0 || (lcn as u64).checked_add(length).is_none_or(|end| end > clusters) {
                return Err(Refusal::OutsidePartition("a run of an NTFS file"));
            }
            Some(lcn as u64)
        };
        runs.push(Run { vcn, lcn: at, length });
        vcn = vcn.checked_add(length).ok_or(corrupt("a run list that overflows"))?;
    }
    if vcn != (highest + 1) as u64 {
        return Err(corrupt("a run list that doesn't cover its attribute's VCNs"));
    }
    Ok(runs)
}

/// The attributes of a fixed-up record, in order.
pub fn attributes(record: &[u8], clusters: u64) -> Result<Vec<Attr>, Refusal> {
    let used = u32_at(record, 0x18) as usize;
    let mut at = u16_at(record, 0x14) as usize;
    let mut out = Vec::new();
    loop {
        if at + 4 > used {
            return Err(corrupt("a record whose attributes run past its end"));
        }
        let kind = u32_at(record, at);
        if kind == END {
            return Ok(out);
        }
        if at + 0x18 > used {
            return Err(corrupt("a record whose attributes run past its end"));
        }
        let length = u32_at(record, at + 4) as usize;
        if length < 0x18 || !length.is_multiple_of(8) || length > used - at {
            return Err(corrupt("an attribute of a bad length"));
        }
        out.push(attribute(&record[at..at + length], clusters)?);
        at += length;
    }
}

fn attribute(a: &[u8], clusters: u64) -> Result<Attr, Refusal> {
    let kind = u32_at(a, 0);
    let (name_length, name_offset) = (a[9] as usize, u16_at(a, 0x0a) as usize);
    if name_offset + 2 * name_length > a.len() {
        return Err(corrupt("an attribute's name runs past it"));
    }
    let name = (0..name_length).map(|i| u16_at(a, name_offset + 2 * i)).collect();
    let (flags, instance) = (u16_at(a, 0x0c), u16_at(a, 0x0e));
    let body = match a[8] {
        0 => {
            let (length, offset) = (u32_at(a, 0x10) as usize, u16_at(a, 0x14) as usize);
            if offset.checked_add(length).is_none_or(|end| end > a.len()) {
                return Err(corrupt("a resident value runs past its attribute"));
            }
            Body::Resident(a[offset..offset + length].to_vec())
        }
        1 => {
            if a.len() < 0x40 {
                return Err(corrupt("a non-resident attribute too short for its header"));
            }
            let pairs = u16_at(a, 0x20) as usize;
            if pairs < 0x40 || pairs > a.len() {
                return Err(corrupt("a run list outside its attribute"));
            }
            let (lowest, highest) = (u64_at(a, 0x10) as i64, u64_at(a, 0x18) as i64);
            if highest == i64::MAX {
                return Err(corrupt("an attribute's VCN range runs backwards"));
            }
            let (allocated, size, initialized) = (u64_at(a, 0x28) as i64, u64_at(a, 0x30) as i64, u64_at(a, 0x38) as i64);
            if lowest == 0 && (allocated < 0 || size < 0 || initialized < 0) {
                return Err(corrupt("an attribute of negative size"));
            }
            let runs = decode_runs(&a[pairs..], lowest, highest, clusters)?;
            Body::Runs {
                lowest: lowest as u64,
                highest: (highest + 1) as u64,
                runs,
                allocated: allocated as u64,
                size: size as u64,
                initialized: initialized as u64,
            }
        }
        _ => return Err(corrupt("an attribute neither resident nor not")),
    };
    Ok(Attr { kind, name, flags, instance, body })
}

/// An `$ATTRIBUTE_LIST` entry: where one attribute (or one extent of it) of the file is kept.
#[derive(Clone, Debug)]
struct Listed {
    kind: u32,
    name: Vec<u16>,
    lowest: u64,
    reference: u64,
    instance: u16,
}

fn attribute_list(value: &[u8]) -> Result<Vec<Listed>, Refusal> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < value.len() {
        if at + 0x1a > value.len() {
            return Err(corrupt("an attribute list entry runs past the list"));
        }
        let length = u16_at(value, at + 4) as usize;
        let (name_length, name_offset) = (value[at + 6] as usize, value[at + 7] as usize);
        if length < 0x1a || at + length > value.len() || name_offset + 2 * name_length > length {
            return Err(corrupt("an attribute list entry of a bad length"));
        }
        let e = &value[at..at + length];
        out.push(Listed {
            kind: u32_at(e, 0),
            name: (0..name_length).map(|i| u16_at(e, name_offset + 2 * i)).collect(),
            lowest: u64_at(e, 8),
            reference: u64_at(e, 0x10),
            instance: u16_at(e, 0x18),
        });
        at += length;
    }
    Ok(out)
}

/// Joins a non-resident attribute's extents, given in any order, into one run list.
fn join(mut extents: Vec<&Attr>, cluster: u64) -> Result<Stream, Refusal> {
    extents.sort_by_key(|a| match a.body {
        Body::Runs { lowest, .. } => lowest,
        Body::Resident(_) => 0,
    });
    let mut joined = Vec::new();
    let (mut next, mut flags) = (0u64, 0u16);
    let mut sizes = None;
    for a in &extents {
        let Body::Runs { lowest, highest, runs, allocated, size, initialized } = &a.body else {
            return Err(corrupt("an attribute both resident and not"));
        };
        if *lowest != next {
            return Err(corrupt("an attribute's extents leave a gap or overlap"));
        }
        if *lowest == 0 {
            sizes = Some((*allocated, *size, *initialized));
        }
        joined.extend_from_slice(runs);
        next = *highest;
        flags |= a.flags;
    }
    let (allocated, size, initialized) = sizes.ok_or(corrupt("an attribute without its first extent"))?;
    if next.checked_mul(cluster) != Some(allocated) || size > allocated || initialized > size {
        return Err(corrupt("an attribute whose sizes disagree with its runs"));
    }
    Ok(Stream::Runs { runs: joined, allocated, size, initialized, flags, extents: extents.len() })
}

impl Ntfs {
    /// The volume on `partition`: its boot sector checked, and `$MFT`'s runs and `$Volume` read.
    pub fn open<D: Disk>(disk: &mut D, partition: &Partition) -> Result<Ntfs, Refusal> {
        let start = partition.first * SECTOR as u64;
        let mut boot = [0u8; SECTOR];
        read_bytes(disk, start, &mut boot)?;
        // ntfs-3g's ntfs_boot_sector_is_ntfs.
        if &boot[3..11] != b"NTFS    " {
            return Err(Refusal::NotThisFilesystem);
        }
        let sector = u16_at(&boot, 0x0b) as u64;
        if !(256..=4096).contains(&sector) {
            return Err(Refusal::NotThisFilesystem);
        }
        let per_cluster = match boot[0x0d] {
            n @ (1 | 2 | 4 | 8 | 16 | 32 | 64 | 128) => n as u64,
            240..=253 => return Err(Refusal::Unsupported("NTFS clusters of more than 64 KiB")),
            _ => return Err(Refusal::NotThisFilesystem),
        };
        if u16_at(&boot, 0x0e) != 0 || u16_at(&boot, 0x11) != 0 || u16_at(&boot, 0x13) != 0 || u16_at(&boot, 0x16) != 0
            || u32_at(&boot, 0x20) != 0 || boot[0x10] != 0
        {
            return Err(Refusal::NotThisFilesystem);
        }
        if sector != SECTOR as u64 {
            return Err(Refusal::Unsupported("NTFS sectors of other than 512 bytes"));
        }
        let cluster = sector * per_cluster;
        if cluster > 65536 {
            return Err(Refusal::Unsupported("NTFS clusters of more than 64 KiB"));
        }
        let size_of = |code: u8| -> Result<u64, Refusal> {
            match code {
                1 | 2 | 4 | 8 | 0x10 | 0x20 | 0x40 => Ok(code as u64 * cluster),
                0xe1..=0xf7 => Ok(1 << (256 - code as u32)),
                _ => Err(Refusal::NotThisFilesystem),
            }
        };
        let record_size = size_of(boot[0x40])?;
        size_of(boot[0x44])?;
        if !(1024..=4096).contains(&record_size) {
            return Err(Refusal::Unsupported("MFT records of other than 1, 2 or 4 KiB"));
        }
        let sectors = u64_at(&boot, 0x28);
        let (mft_lcn, mirror_lcn) = (u64_at(&boot, 0x30) as i64, u64_at(&boot, 0x38) as i64);
        if mft_lcn <= 0 || mirror_lcn <= 0 || mft_lcn == mirror_lcn {
            return Err(corrupt("the boot sector puts $MFT or $MFTMirr at the boot sector or both in one place"));
        }
        if sectors > partition.sectors {
            return Err(Refusal::OutsidePartition("the NTFS volume"));
        }
        let clusters = sectors / per_cluster;
        let (mft_lcn, mirror_lcn) = (mft_lcn as u64, mirror_lcn as u64);
        let record_clusters = record_size.div_ceil(cluster);
        if mft_lcn.checked_add(record_clusters).is_none_or(|end| end > clusters) || mirror_lcn.checked_add(record_clusters).is_none_or(|end| end > clusters) {
            return Err(Refusal::OutsidePartition("$MFT or $MFTMirr"));
        }
        let mut volume = Ntfs {
            start,
            partition: partition.bytes(),
            cluster,
            clusters,
            record_size: record_size as usize,
            mft_lcn,
            mirror_lcn,
            // Enough to read record 0, until its own runs say where the rest is.
            mft: vec![Run { vcn: 0, lcn: Some(mft_lcn), length: record_clusters }],
            records: record_clusters * cluster / record_size,
            version: (0, 0),
            volume_flags: 0,
        };
        volume.load_mft(disk)?;
        let file = volume.file(disk, VOLUME)?;
        match volume.stream(&file, VOLUME_INFORMATION, &[])? {
            Some(Stream::Resident(value)) if value.len() >= 12 => {
                volume.version = (value[8], value[9]);
                volume.volume_flags = u16_at(&value, 10);
            }
            _ => return Err(corrupt("$Volume has no volume information")),
        }
        Ok(volume)
    }

    /// `$MFT`'s runs from its record 0, through its attribute list if it has one: each extension record is read with
    /// the runs known so far (Windows keeps them in records 16-23, inside the first extent).
    fn load_mft<D: Disk>(&mut self, disk: &mut D) -> Result<(), Refusal> {
        let record = self.record(disk, MFT)?;
        let attributes = attributes(&record, self.clusters)?;
        let reference = MFT | (u16_at(&record, 0x10) as u64) << 48;
        let mut data: Vec<Attr> = Vec::new();
        match attributes.iter().find(|a| a.kind == ATTRIBUTE_LIST) {
            None => data.extend(attributes.iter().filter(|a| a.kind == DATA && a.name.is_empty()).cloned()),
            Some(list) => {
                let mut listed: Vec<Listed> =
                    attribute_list(&self.list_value(disk, list)?)?.into_iter().filter(|e| e.kind == DATA && e.name.is_empty()).collect();
                listed.sort_by_key(|e| e.lowest);
                for entry in listed {
                    let found = if entry.reference & RECORD_MASK == MFT {
                        attributes.iter().find(|a| a.kind == DATA && a.name.is_empty() && a.instance == entry.instance).cloned()
                    } else {
                        // The extension record is read through the runs known so far.
                        let mut runs = Vec::new();
                        for a in &data {
                            if let Body::Runs { runs: more, .. } = &a.body {
                                runs.extend_from_slice(more);
                            }
                        }
                        if runs.iter().any(|r| r.lcn.is_none()) {
                            return Err(corrupt("$MFT's runs have holes"));
                        }
                        if let Some(last) = runs.last() {
                            self.records = (last.vcn + last.length) * self.cluster / self.record_size as u64;
                            self.mft = runs;
                        }
                        self.extension(disk, reference, &entry)?
                    };
                    data.push(found.ok_or(corrupt("$MFT's attribute list names an extent it doesn't have"))?);
                }
            }
        }
        let Stream::Runs { runs, size, .. } = join(data.iter().collect(), self.cluster)? else {
            return Err(corrupt("$MFT has no data"));
        };
        if runs.first().and_then(|r| r.lcn) != Some(self.mft_lcn) || runs.iter().any(|r| r.lcn.is_none()) {
            return Err(corrupt("$MFT's runs don't start where the boot sector says, or have holes"));
        }
        if !size.is_multiple_of(self.record_size as u64) || size / (self.record_size as u64) < 16 {
            return Err(corrupt("$MFT holds no whole number of records, or too few"));
        }
        self.mft = runs;
        self.records = size / self.record_size as u64;
        Ok(())
    }

    /// Reads volume bytes [at, at + buf.len()).
    fn read<D: Disk>(&self, disk: &mut D, at: u64, buf: &mut [u8]) -> Result<(), Refusal> {
        let end = at.checked_add(buf.len() as u64).ok_or(corrupt("a read past the volume"))?;
        if end > self.clusters * self.cluster {
            return Err(Refusal::OutsidePartition("a read of the NTFS volume"));
        }
        read_bytes(disk, self.start + at, buf)
    }

    /// Reads bytes [offset, offset + buf.len()) of the data `runs` hold. Holes read as zeros if `holes` allows.
    fn read_runs<D: Disk>(&self, disk: &mut D, runs: &[Run], mut offset: u64, mut buf: &mut [u8], holes: bool) -> Result<(), Refusal> {
        while !buf.is_empty() {
            let vcn = offset / self.cluster;
            let index = runs.partition_point(|r| r.vcn <= vcn).checked_sub(1).ok_or(corrupt("a read before a file's first run"))?;
            let run = runs[index];
            if vcn >= run.vcn + run.length {
                return Err(corrupt("a read past a file's runs"));
            }
            let into = offset - run.vcn * self.cluster;
            // In u64 before narrowing: a run can be longer than a 32-bit usize counts.
            let n = (run.length * self.cluster - into).min(buf.len() as u64) as usize;
            let (now, rest) = buf.split_at_mut(n);
            match run.lcn {
                Some(lcn) => self.read(disk, lcn * self.cluster + into, now)?,
                None if holes => now.fill(0),
                None => return Err(corrupt("a hole where data must be")),
            }
            buf = rest;
            offset += n as u64;
        }
        Ok(())
    }

    /// MFT record `n`, fixed up and checked, which must be in use.
    pub fn record<D: Disk>(&self, disk: &mut D, n: u64) -> Result<Vec<u8>, Refusal> {
        if n >= self.records {
            return Err(corrupt("a reference past the end of the MFT"));
        }
        let mut record = vec![0u8; self.record_size];
        self.read_runs(disk, &self.mft, n * self.record_size as u64, &mut record, false)?;
        self.check_record(&mut record, n)?;
        Ok(record)
    }

    fn check_record(&self, record: &mut [u8], n: u64) -> Result<(), Refusal> {
        fixup(record, b"FILE")?;
        let (used, allocated, first) = (u32_at(record, 0x18) as usize, u32_at(record, 0x1c) as usize, u16_at(record, 0x14) as usize);
        let header = u16_at(record, 4) as usize + 2 * u16_at(record, 6) as usize;
        if allocated != self.record_size || used > allocated || first % 8 != 0 || first < header || first + 8 > used {
            return Err(corrupt("an MFT record whose header doesn't fit it"));
        }
        if u16_at(record, 0x16) & IN_USE == 0 {
            return Err(corrupt("a reference to an MFT record not in use"));
        }
        // NTFS 3.1 records carry their own number (after the 3.0 header, where the update sequence array then starts).
        if u16_at(record, 4) >= 0x30 && u32_at(record, 0x2c) as u64 != n & 0xffff_ffff {
            return Err(corrupt("an MFT record that is not the one its place says"));
        }
        Ok(())
    }

    /// An attribute list's value, resident or not.
    fn list_value<D: Disk>(&self, disk: &mut D, list: &Attr) -> Result<Vec<u8>, Refusal> {
        match &list.body {
            Body::Resident(value) => Ok(value.clone()),
            Body::Runs { runs, size, initialized, allocated, .. } => {
                if *size > MOST_LIST || *initialized != *size || list.flags & (COMPRESSED | ENCRYPTED | SPARSE) != 0
                    || runs.last().map_or(0, |r| r.vcn + r.length) * self.cluster != *allocated
                {
                    return Err(corrupt("an attribute list too large or not plain"));
                }
                let mut value = vec![0u8; (*size as usize).next_multiple_of(SECTOR)];
                self.read_runs(disk, runs, 0, &mut value, false)?;
                value.truncate(*size as usize);
                Ok(value)
            }
        }
    }

    /// The attribute `entry` names in an extension record of the file `base`.
    fn extension<D: Disk>(&self, disk: &mut D, base: u64, entry: &Listed) -> Result<Option<Attr>, Refusal> {
        let n = entry.reference & RECORD_MASK;
        let record = self.record(disk, n)?;
        if u16_at(&record, 0x10) as u64 != entry.reference >> 48 || u64_at(&record, 0x20) != base {
            return Err(corrupt("an attribute list names a record that isn't the file's"));
        }
        let found = attributes(&record, self.clusters)?
            .into_iter()
            .find(|a| a.kind == entry.kind && a.instance == entry.instance && a.name == entry.name);
        if let Some(Attr { body: Body::Runs { lowest, .. }, .. }) = &found
            && *lowest != entry.lowest
        {
            return Err(corrupt("an attribute list and an extent disagree where it starts"));
        }
        Ok(found)
    }

    /// The file with reference `reference` (a sequence number of 0 is not checked), with all its attributes.
    pub fn file<D: Disk>(&self, disk: &mut D, reference: u64) -> Result<File, Refusal> {
        let n = reference & RECORD_MASK;
        let record = self.record(disk, n)?;
        let sequence = u16_at(&record, 0x10) as u64;
        if reference >> 48 != 0 && reference >> 48 != sequence {
            return Err(corrupt("a folder entry for a file since deleted"));
        }
        if u64_at(&record, 0x20) != 0 {
            return Err(corrupt("a folder entry naming an extension record"));
        }
        let reference = n | sequence << 48;
        let flags = u16_at(&record, 0x16);
        let mut attributes = attributes(&record, self.clusters)?;
        let Some(list) = attributes.iter().find(|a| a.kind == ATTRIBUTE_LIST).cloned() else {
            return Ok(File { reference, flags, attributes, listed: false });
        };
        let mut all = Vec::new();
        for entry in attribute_list(&self.list_value(disk, &list)?)? {
            let found = if entry.reference & RECORD_MASK == n {
                if entry.reference >> 48 != sequence {
                    return Err(corrupt("an attribute list naming its own record with another sequence number"));
                }
                attributes.iter().find(|a| a.kind == entry.kind && a.instance == entry.instance && a.name == entry.name).cloned()
            } else {
                self.extension(disk, reference, &entry)?
            };
            all.push(found.ok_or(corrupt("an attribute list names an attribute that isn't there"))?);
        }
        attributes = all;
        Ok(File { reference, flags, attributes, listed: true })
    }

    /// The attribute `kind` named `name` of `file`, its extents joined, if it has one.
    pub fn stream(&self, file: &File, kind: u32, name: &[u16]) -> Result<Option<Stream>, Refusal> {
        let found: Vec<&Attr> = file.attributes.iter().filter(|a| a.kind == kind && a.name == name).collect();
        match found[..] {
            [] => Ok(None),
            [Attr { body: Body::Resident(value), .. }] => Ok(Some(Stream::Resident(value.clone()))),
            _ => join(found, self.cluster).map(Some),
        }
    }

    /// Bytes [offset, offset + buf.len()) of a stream's data, as Windows reads them: past the valid data length and in
    /// holes, zeros. Compressed or encrypted data can't be read here.
    fn read_stream<D: Disk>(&self, disk: &mut D, stream: &Stream, offset: u64, buf: &mut [u8]) -> Result<(), Refusal> {
        let end = offset.checked_add(buf.len() as u64).ok_or(corrupt("a read past a file"))?;
        match stream {
            Stream::Resident(value) => {
                if end > value.len() as u64 {
                    return Err(corrupt("a read past a file"));
                }
                buf.copy_from_slice(&value[offset as usize..end as usize]);
            }
            Stream::Runs { runs, size, initialized, flags, .. } => {
                if flags & (COMPRESSED | ENCRYPTED) != 0 {
                    return Err(Refusal::Unsupported("compressed or encrypted metadata files"));
                }
                if end > *size {
                    return Err(corrupt("a read past a file"));
                }
                let valid = (*initialized).clamp(offset, end) - offset;
                let (data, zeros) = buf.split_at_mut(valid as usize);
                zeros.fill(0);
                // Whole sectors from the disk, then the bytes wanted.
                let first = offset / SECTOR as u64 * SECTOR as u64;
                let mut sectors = vec![0u8; ((offset + valid).next_multiple_of(SECTOR as u64) - first) as usize];
                self.read_runs(disk, runs, first, &mut sectors, true)?;
                data.copy_from_slice(&sectors[(offset - first) as usize..][..valid as usize]);
            }
        }
        Ok(())
    }

    /// The references of every entry in directory `dir` named `want` (without case), each once.
    pub fn search<D: Disk>(&self, disk: &mut D, dir: &File, want: &str) -> Result<Vec<u64>, Refusal> {
        let Some(Stream::Resident(root)) = self.stream(dir, INDEX_ROOT, &I30)? else {
            return Err(corrupt("a folder without its file name index"));
        };
        if root.len() < 0x20 || u32_at(&root, 0) != FILE_NAME || u32_at(&root, 4) != 1 {
            return Err(corrupt("a folder index of the wrong kind"));
        }
        let block = u32_at(&root, 8) as u64;
        if !block.is_power_of_two() || !(512..=65536).contains(&block) {
            return Err(corrupt("a folder index with blocks of a bad size"));
        }
        let mut hits = Vec::new();
        let mut children = Vec::new();
        self.entries(&root, 0x10, dir.reference, want, &mut hits, &mut children)?;
        if children.is_empty() {
            return Ok(hits);
        }
        let Some(allocation @ Stream::Runs { allocated, flags, .. }) = self.stream(dir, INDEX_ALLOCATION, &I30)? else {
            return Err(corrupt("a folder index with nodes but no allocation for them"));
        };
        if flags & (COMPRESSED | ENCRYPTED | SPARSE) != 0 {
            return Err(corrupt("a folder index allocation that is not plain"));
        }
        let shift = if self.cluster <= block { self.cluster.trailing_zeros() } else { 9 };
        let mut visited: Vec<u64> = Vec::new();
        let mut node = vec![0u8; block as usize];
        while let Some(vcn) = children.pop() {
            if visited.contains(&vcn) || visited.len() as u64 >= allocated / block {
                return Err(corrupt("a folder index whose tree reaches a node twice"));
            }
            visited.push(vcn);
            let offset = vcn.checked_shl(shift).filter(|&o| o >> shift == vcn).ok_or(corrupt("a folder index node past its allocation"))?;
            if offset.checked_add(block).is_none_or(|end| end > allocated) {
                return Err(corrupt("a folder index node past its allocation"));
            }
            self.read_stream(disk, &allocation, offset, &mut node)?;
            fixup(&mut node, b"INDX")?;
            if u64_at(&node, 0x10) != vcn {
                return Err(corrupt("a folder index node that is not the one its place says"));
            }
            self.entries(&node, 0x18, dir.reference, want, &mut hits, &mut children)?;
        }
        Ok(hits)
    }

    /// One index node's entries (its header at `header`): matches to `hits`, child nodes to `children`.
    fn entries(&self, node: &[u8], header: usize, parent: u64, want: &str, hits: &mut Vec<u64>, children: &mut Vec<u64>) -> Result<(), Refusal> {
        let bad = || corrupt("a folder index node whose entries don't fit it");
        if header + 0x10 > node.len() {
            return Err(bad());
        }
        let (first, length, allocated) = (u32_at(node, header) as u64, u32_at(node, header + 4) as u64, u32_at(node, header + 8) as u64);
        if first < 0x10 || first % 8 != 0 || length < first || length > allocated || header as u64 + length > node.len() as u64 {
            return Err(bad());
        }
        let (start, end) = (header + first as usize, header + length as usize);
        let mut at = start;
        loop {
            if at + 0x10 > end {
                return Err(corrupt("a folder index node without its last entry"));
            }
            let (reference, size, key, flags) = (u64_at(node, at), u16_at(node, at + 8) as usize, u16_at(node, at + 10) as usize, u16_at(node, at + 12));
            let tail = if flags & ENTRY_NODE != 0 { 8 } else { 0 };
            if size < 0x10 + tail || size % 8 != 0 || at + size > end {
                return Err(bad());
            }
            if flags & ENTRY_NODE != 0 {
                children.push(u64_at(node, at + size - 8));
            }
            if flags & ENTRY_END != 0 {
                return Ok(());
            }
            if key < 0x42 || 0x10 + key > size - tail {
                return Err(bad());
            }
            let key = &node[at + 0x10..at + 0x10 + key];
            let units = key[0x40] as usize;
            if 0x42 + 2 * units > key.len() {
                return Err(bad());
            }
            if u64_at(key, 0) & RECORD_MASK != parent & RECORD_MASK {
                return Err(corrupt("a folder index entry whose name belongs to another folder"));
            }
            if name::matches_utf16(want, (0..units).map(|i| u16_at(key, 0x42 + 2 * i))) && !hits.contains(&reference) {
                hits.push(reference);
            }
            at += size;
        }
    }

    /// The reference of the file at `path`, if there is one. Refuses a path through a file, or one that names a folder.
    pub fn lookup<D: Disk>(&self, disk: &mut D, path: &[&str]) -> Result<Option<u64>, Refusal> {
        let mut dir = self.file(disk, ROOT)?;
        for (i, want) in path.iter().enumerate() {
            if dir.flags & IS_DIRECTORY == 0 {
                return Err(Refusal::NotADirectory);
            }
            let reference = match self.search(disk, &dir, want)?[..] {
                [] => return Ok(None),
                [one] => one,
                _ => return Err(Refusal::AmbiguousName),
            };
            let file = self.file(disk, reference)?;
            if i + 1 == path.len() {
                if file.flags & IS_DIRECTORY != 0 {
                    return Err(Refusal::NotAFile);
                }
                return Ok(Some(file.reference));
            }
            dir = file;
        }
        Ok(None)
    }

    /// Whether Windows left the volume so that writing inside a file's clusters is safe: NTFS 3.1, not marked dirty,
    /// `$MFTMirr` matching `$MFT`, `$LogFile` clean, not hibernated.
    pub fn check<D: Disk>(&self, disk: &mut D) -> Result<(), Refusal> {
        if self.version != (3, 1) {
            return Err(Refusal::NtfsVersion { major: self.version.0, minor: self.version.1 });
        }
        if self.volume_flags & (VOLUME_IS_DIRTY | VOLUME_CHKDSK_UNDERWAY) != 0 {
            return Err(Refusal::VolumeDirty { flags: self.volume_flags });
        }
        self.check_mirror(disk)?;
        self.check_log(disk)?;
        self.check_hibernation(disk)
    }

    fn data_runs<D: Disk>(&self, disk: &mut D, n: u64) -> Result<(Vec<Run>, u64), Refusal> {
        match self.stream(&self.file(disk, n)?, DATA, &[])? {
            Some(Stream::Runs { runs, size, flags, .. }) if flags & (COMPRESSED | ENCRYPTED) == 0 => Ok((runs, size)),
            _ => Err(corrupt("a system file without plain data")),
        }
    }

    /// `$MFTMirr`'s first four records against `$MFT`'s, as ntfs-3g's mount compares them.
    fn check_mirror<D: Disk>(&self, disk: &mut D) -> Result<(), Refusal> {
        let (runs, size) = self.data_runs(disk, MFT_MIRROR)?;
        if runs.first().and_then(|r| r.lcn) != Some(self.mirror_lcn) || size < 4 * self.record_size as u64 {
            return Err(corrupt("$MFTMirr is not where the boot sector says, or too small"));
        }
        let mut copy = vec![0u8; self.record_size];
        for n in 0..4 {
            let record = self.record(disk, n)?;
            self.read_runs(disk, &runs, n * self.record_size as u64, &mut copy, false)?;
            self.check_record(&mut copy, n)?;
            let used = u32_at(&record, 0x18) as usize;
            if copy[..used] != record[..used] {
                return Err(corrupt("$MFTMirr does not match $MFT"));
            }
        }
        Ok(())
    }

    /// ntfs-3g's `ntfs_check_logfile` and `ntfs_is_logfile_clean`: find the restart pages, take the more recent, and
    /// say clean only if no log client is in use or the volume-is-clean flag is set. A log that is all empty records
    /// (as mkntfs and ntfs-3g leave it) is clean; a version 2.0 restart page means Windows cached metadata.
    fn check_log<D: Disk>(&self, disk: &mut D) -> Result<(), Refusal> {
        let file = self.file(disk, LOG_FILE)?;
        let Some(log) = self.stream(&file, DATA, &[])? else { return Err(corrupt("$LogFile has no data")) };
        let Stream::Runs { size, .. } = log else { return Err(corrupt("$LogFile is resident")) };
        let size = size.min(1 << 32) & !4095;
        if size < 2 * 4096 || (size - 2 * 4096) / 4096 < 48 {
            return Err(corrupt("$LogFile is too small"));
        }
        let mut empty = true;
        let mut pages: Vec<(Vec<u8>, i64)> = Vec::new();
        let mut head = [0u8; SECTOR];
        let mut at = 0u64;
        while at < size {
            self.read_stream(disk, &log, at, &mut head)?;
            let magic = &head[..4];
            if magic != [0xff; 4] {
                empty = false;
            } else if !empty {
                break;
            }
            if magic == b"RCRD" {
                break;
            }
            if (magic == b"RSTR" || magic == b"CHKD")
                && let Some(page) = self.restart_page(disk, &log, &head, at, size)? {
                    pages.push(page);
                    if at != 0 {
                        break;
                    }
                }
            at = if at == 0 { SECTOR as u64 } else { at << 1 };
        }
        if empty {
            return Ok(());
        }
        let page = match pages.len() {
            0 => return Err(Refusal::LogNotClean),
            1 => &pages[0].0,
            _ if pages[1].1 > pages[0].1 => &pages[1].0,
            _ => &pages[0].0,
        };
        if (u16_at(page, 28), u16_at(page, 26)) == (2, 0) {
            return Err(Refusal::LogCached);
        }
        let area = u16_at(page, 24) as usize;
        let (in_use, flags) = (u16_at(page, area + 12), u16_at(page, area + 14));
        if in_use != 0xffff && flags & 0x0002 == 0 {
            return Err(Refusal::LogNotClean);
        }
        Ok(())
    }

    /// ntfs-3g's `ntfs_check_and_load_restart_page`: the whole restart page at `at` if it is consistent, with its LSN.
    /// None for one that isn't (another may be).
    fn restart_page<D: Disk>(&self, disk: &mut D, log: &Stream, head: &[u8], at: u64, size: u64) -> Result<Option<(Vec<u8>, i64)>, Refusal> {
        let (system, page_size) = (u32_at(head, 16) as usize, u32_at(head, 20) as usize);
        if system < SECTOR || page_size < SECTOR || !system.is_power_of_two() || !page_size.is_power_of_two() || system > 65536 {
            return Ok(None);
        }
        if at != 0 && at != system as u64 {
            return Ok(None);
        }
        if !matches!((u16_at(head, 28), u16_at(head, 26)), (1, 1) | (2, 0)) {
            return Ok(None);
        }
        let checked_by_chkdsk = &head[..4] == b"CHKD";
        let have_usa = !(checked_by_chkdsk && u16_at(head, 6) == 0);
        let usa_end = if have_usa {
            let count = u16_at(head, 6) as usize;
            if count != 1 + system / SECTOR {
                return Ok(None);
            }
            let offset = u16_at(head, 4) as usize;
            if offset < 30 || offset + count * 2 > SECTOR - 2 {
                return Ok(None);
            }
            offset + count * 2
        } else {
            30
        };
        let area = u16_at(head, 24) as usize;
        if !area.is_multiple_of(8) || area < usa_end || area > system {
            return Ok(None);
        }
        if !checked_by_chkdsk && u64_at(head, 8) != 0 {
            return Ok(None);
        }
        if system as u64 > size {
            return Ok(None);
        }
        let mut page = vec![0u8; system];
        self.read_stream(disk, log, at, &mut page)?;
        // ntfs_check_restart_area, on the page as read.
        if area + 48 > system || area + 24 > SECTOR - 2 {
            return Ok(None);
        }
        let clients_at = u16_at(&page, area + 22) as usize;
        if !clients_at.is_multiple_of(8) || area + clients_at > SECTOR - 2 {
            return Ok(None);
        }
        let clients = u16_at(&page, area + 8) as usize;
        let area_length = u16_at(&page, area + 20) as usize;
        let needed = clients_at + clients * 160;
        if area + needed > system || area + area_length > system || needed > area_length {
            return Ok(None);
        }
        let (free, in_use) = (u16_at(&page, area + 10), u16_at(&page, area + 12));
        if (free != 0xffff && free as usize >= clients) || (in_use != 0xffff && in_use as usize >= clients) {
            return Ok(None);
        }
        let bits = 64 - (u64_at(&page, area + 24) as i64 as u64).leading_zeros();
        if u32_at(&page, area + 16) != 67 - bits || !u16_at(&page, area + 36).is_multiple_of(8) || !u16_at(&page, area + 38).is_multiple_of(8) {
            return Ok(None);
        }
        if have_usa && fixup(&mut page, if checked_by_chkdsk { b"CHKD" } else { b"RSTR" }).is_err() && area + area_length > SECTOR - 2 {
            return Ok(None);
        }
        if !checked_by_chkdsk && in_use != 0xffff && !client_lists_consistent(&page, area, system) {
            return Ok(None);
        }
        let lsn = if checked_by_chkdsk { u64_at(&page, 8) } else { u64_at(&page, area) } as i64;
        Ok(Some((page, lsn)))
    }

    /// ntfs-3g's `ntfs_volume_check_hiberfile`: no `hiberfil.sys` in the root is fine; one shorter than 4096 bytes, or
    /// starting `hibr` or `HIBR`, means Windows is hibernated.
    fn check_hibernation<D: Disk>(&self, disk: &mut D) -> Result<(), Refusal> {
        let root = self.file(disk, ROOT)?;
        let reference = match self.search(disk, &root, "hiberfil.sys")?[..] {
            [] => return Ok(()),
            [one] => one,
            _ => return Err(Refusal::AmbiguousName),
        };
        let file = self.file(disk, reference)?;
        let Some(data) = self.stream(&file, DATA, &[])? else { return Err(Refusal::Hibernated) };
        let size = match &data {
            Stream::Resident(value) => value.len() as u64,
            Stream::Runs { size, .. } => *size,
        };
        if size < 4096 {
            return Err(Refusal::Hibernated);
        }
        let mut head = [0u8; 4096];
        self.read_stream(disk, &data, 0, &mut head)?;
        if &head[..4] == b"hibr" || &head[..4] == b"HIBR" {
            return Err(Refusal::Hibernated);
        }
        Ok(())
    }

    /// The file at `reference`, checked as an image filedisk may write inside, and its map.
    pub fn image<D: Disk>(&self, disk: &mut D, reference: u64) -> Result<Image, Refusal> {
        self.file_map(disk, reference, false)
    }

    /// As `image`, or with `copy` for a file only read and copied whole: then any size up to `COPY_LIMIT`.
    pub fn file_map<D: Disk>(&self, disk: &mut D, reference: u64, copy: bool) -> Result<Image, Refusal> {
        let file = self.file(disk, reference)?;
        if file.flags & IS_DIRECTORY != 0 {
            return Err(Refusal::NotAFile);
        }
        let Some(Stream::Resident(information)) = self.stream(&file, STANDARD_INFORMATION, &[])? else {
            return Err(corrupt("a file without its standard information"));
        };
        if information.len() < 0x24 {
            return Err(corrupt("a file's standard information too short"));
        }
        let attributes = u32_at(&information, 0x20);
        if attributes & FILE_ENCRYPTED != 0 {
            return Err(Refusal::Encrypted);
        }
        if attributes & FILE_COMPRESSED != 0 {
            return Err(Refusal::Compressed);
        }
        if attributes & FILE_SPARSE != 0 {
            return Err(Refusal::Sparse);
        }
        if attributes & (FILE_REPARSE_POINT | FILE_OFFLINE) != 0 || file.attributes.iter().any(|a| a.kind == REPARSE_POINT) {
            return Err(Refusal::Elsewhere);
        }
        let (runs, allocated, size, initialized, extents) = match self.stream(&file, DATA, &[])? {
            None => return Err(corrupt("a file without data")),
            Some(Stream::Resident(_)) => return Err(Refusal::Resident),
            Some(Stream::Runs { flags, .. }) if flags & ENCRYPTED != 0 => return Err(Refusal::Encrypted),
            Some(Stream::Runs { flags, .. }) if flags & COMPRESSED != 0 => return Err(Refusal::Compressed),
            Some(Stream::Runs { flags, .. }) if flags & SPARSE != 0 => return Err(Refusal::Sparse),
            Some(Stream::Runs { runs, allocated, size, initialized, extents, .. }) => (runs, allocated, size, initialized, extents),
        };
        if runs.iter().any(|r| r.lcn.is_none()) {
            return Err(Refusal::Holes);
        }
        if copy && (size == 0 || size > crate::COPY_LIMIT) {
            return Err(Refusal::CopySize { size, limit: crate::COPY_LIMIT });
        }
        if !copy && (size == 0 || !size.is_multiple_of(crate::IMAGE_BLOCK)) {
            return Err(Refusal::NotWholeBlocks { size });
        }
        if initialized != size {
            return Err(Refusal::Uninitialized { initialized, size });
        }
        if size > allocated {
            return Err(corrupt("a file larger than its clusters"));
        }
        let volume = self.start..self.start + self.clusters * self.cluster;
        let inside = volume.start.max(self.partition.start)..volume.end.min(self.partition.end);
        let pieces = runs.iter().map(|r| (self.start + r.lcn.unwrap() * self.cluster, r.length * self.cluster));
        let map = if copy { Map::copy(pieces, size, inside)? } else { Map::new(pieces, size, inside)? };
        self.check_clusters(disk, &runs)?;
        Ok(Image { map, size, fragments: runs.len(), attribute_list: extents > 1 })
    }

    /// The image's clusters are none of NTFS's own (the boot sectors, `$MFT`, `$MFTMirr`, `$LogFile`, `$Bitmap`,
    /// `$Boot`) and all are allocated in `$Bitmap`.
    fn check_clusters<D: Disk>(&self, disk: &mut D, runs: &[Run]) -> Result<(), Refusal> {
        let mut own: Vec<(u64, u64)> = vec![(0, 8192u64.div_ceil(self.cluster))];
        own.extend(self.mft.iter().filter_map(|r| Some((r.lcn?, r.length))));
        let (bitmap, bitmap_size) = self.data_runs(disk, BITMAP)?;
        for n in [MFT_MIRROR, LOG_FILE, BOOT] {
            own.extend(self.data_runs(disk, n)?.0.iter().filter_map(|r| Some((r.lcn?, r.length))));
        }
        own.extend(bitmap.iter().filter_map(|r| Some((r.lcn?, r.length))));
        for run in runs {
            let lcn = run.lcn.unwrap();
            if own.iter().any(|&(start, length)| start < lcn + run.length && lcn < start + length) {
                return Err(Refusal::Overlap("NTFS's own files ($MFT, $MFTMirr, $LogFile, $Bitmap, $Boot)"));
            }
        }
        if bitmap_size < self.clusters.div_ceil(8) {
            return Err(corrupt("$Bitmap is smaller than the volume"));
        }
        let bitmap = Stream::Runs { runs: bitmap, allocated: bitmap_size.next_multiple_of(self.cluster), size: bitmap_size, initialized: bitmap_size, flags: 0, extents: 1 };
        let mut bits = vec![0u8; 64 * 1024];
        for run in runs {
            let (mut lcn, end) = (run.lcn.unwrap(), run.lcn.unwrap() + run.length);
            while lcn < end {
                let byte = lcn / 8;
                let count = ((end - lcn).div_ceil(8) + 1).min(bits.len() as u64).min(bitmap_size - byte);
                self.read_stream(disk, &bitmap, byte, &mut bits[..count as usize])?;
                let last = end.min((byte + count) * 8);
                for cluster in lcn..last {
                    if bits[(cluster / 8 - byte) as usize] & (1 << (cluster % 8)) == 0 {
                        return Err(Refusal::Unallocated);
                    }
                }
                lcn = last;
            }
        }
        Ok(())
    }
}

/// ntfs-3g's `ntfs_check_log_client_array`: the free and in-use client lists stay inside the array and end.
fn client_lists_consistent(page: &[u8], area: usize, system: usize) -> bool {
    let clients = u16_at(page, area + 8);
    let base = area + u16_at(page, area + 22) as usize;
    if base >= system {
        return false;
    }
    let mut left = clients;
    for head in [u16_at(page, area + 10), u16_at(page, area + 12)] {
        let mut index = head;
        let mut first = true;
        while index != 0xffff {
            if left == 0 || index >= clients || base + (index as usize + 1) * 160 > system {
                return false;
            }
            let record = base + index as usize * 160;
            if first && u16_at(page, record + 16) != 0xffff {
                return false;
            }
            first = false;
            index = u16_at(page, record + 18);
            left -= 1;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_lists_decode_with_signed_deltas_and_refuse_what_cant_be() {
        // 0x21: one length byte, two offset bytes. 16 clusters at 0x1000, then 8 at 0x1000 - 0x10 = 0xff0, then a hole of 4.
        let pairs = [0x21, 0x10, 0x00, 0x10, 0x11, 0x08, 0xf0, 0x01, 0x04, 0x00];
        let runs = decode_runs(&pairs, 0, 27, 1 << 20).unwrap();
        assert_eq!(runs, [
            Run { vcn: 0, lcn: Some(0x1000), length: 16 },
            Run { vcn: 16, lcn: Some(0xff0), length: 8 },
            Run { vcn: 24, lcn: None, length: 4 },
        ]);
        assert!(decode_runs(&pairs, 0, 28, 1 << 20).is_err(), "not covering highest");
        assert!(matches!(decode_runs(&pairs, 0, 27, 0x1000), Err(Refusal::OutsidePartition(_))));
        assert!(decode_runs(&[0x11, 0x00, 0x10, 0x00], 0, -1, 1 << 20).is_err(), "a run of no clusters");
        assert!(decode_runs(&[0x11, 0x01, 0xff, 0x00], 0, 0, 1 << 20).is_err(), "before cluster 0");
        assert!(decode_runs(&[0x19, 0x01], 0, 0, 1 << 20).is_err(), "runs past the array");
        assert_eq!(decode_runs(&[0x00], 0, -1, 1 << 20).unwrap(), []);
        assert_eq!(decode_runs(&[0x11, 0x02, 0x05, 0x00], 10, 11, 1 << 20).unwrap(), [Run { vcn: 10, lcn: Some(5), length: 2 }]);
    }

    #[test]
    fn fixups_put_back_the_saved_words_and_refuse_a_torn_record() {
        let mut record = vec![0u8; 1024];
        record[..4].copy_from_slice(b"FILE");
        record[4..8].copy_from_slice(&[0x30, 0, 3, 0]);
        record[0x30..0x36].copy_from_slice(&[0x07, 0x00, 0xaa, 0xbb, 0xcc, 0xdd]);
        record[510..512].copy_from_slice(&[0x07, 0x00]);
        record[1022..1024].copy_from_slice(&[0x07, 0x00]);
        let mut good = record.clone();
        fixup(&mut good, b"FILE").unwrap();
        assert_eq!((&good[510..512], &good[1022..1024]), (&[0xaa, 0xbb][..], &[0xcc, 0xdd][..]));
        let mut torn = record.clone();
        torn[1023] = 0x01;
        assert!(fixup(&mut torn, b"FILE").is_err());
        let mut wrong = record.clone();
        wrong[6] = 2;
        assert!(fixup(&mut wrong, b"FILE").is_err());
        assert!(fixup(&mut record.clone(), b"INDX").is_err());
        record[..4].copy_from_slice(b"BAAD");
        assert!(fixup(&mut record, b"FILE").is_err());
    }
}
