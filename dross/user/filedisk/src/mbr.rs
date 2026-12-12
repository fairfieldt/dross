//! The MBR partition table: the four primary entries in sector 0, and the logical partitions in an extended
//! partition's chain of boot records. Read only: filedisk never writes a table.
//!
//! Numbers are Linux's: a primary entry is its slot, 1 to 4, and logical partitions are 5, 6, ... in chain order.
use crate::{Disk, Refusal, SECTOR, read_bytes, u32_at};
use alloc::vec::Vec;

pub const NTFS: u8 = 0x07;
pub const FAT32: u8 = 0x0b;
pub const FAT32_LBA: u8 = 0x0c;
pub const EXTENDED: [u8; 3] = [0x05, 0x0f, 0x85];
pub const GPT: u8 = 0xee;
/// More logical partitions than this is taken for a loop.
pub const MOST_LOGICAL: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Partition {
    pub number: u32,
    pub kind: u8,
    /// First sector, and length in sectors.
    pub first: u64,
    pub sectors: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Ntfs,
    Fat32,
}

impl Partition {
    /// A partition filedisk looks for files on: NTFS's type or FAT32's.
    pub fn is_candidate(&self) -> bool {
        matches!(self.kind, NTFS | FAT32 | FAT32_LBA)
    }
    /// The filesystem a candidate's type names.
    pub fn filesystem(&self) -> Kind {
        if self.kind == NTFS { Kind::Ntfs } else { Kind::Fat32 }
    }
    pub fn describe(&self) -> &'static str {
        match self.kind {
            NTFS => "NTFS",
            FAT32 | FAT32_LBA => "FAT32",
            _ => "another type",
        }
    }
    /// The partition's bytes on the disk.
    pub fn bytes(&self) -> core::ops::Range<u64> {
        self.first * SECTOR as u64..(self.first + self.sectors) * SECTOR as u64
    }
}

/// The four entries of a boot record: (status, type, first, sectors), first relative to wherever the record says.
fn entries(sector: &[u8]) -> Result<[(u8, u8, u64, u64); 4], Refusal> {
    if sector[510..512] != [0x55, 0xaa] {
        return Err(Refusal::NoTable);
    }
    let mut out = [(0, 0, 0, 0); 4];
    for (i, entry) in out.iter_mut().enumerate() {
        let e = &sector[446 + 16 * i..446 + 16 * (i + 1)];
        *entry = (e[0], e[4], u32_at(e, 8) as u64, u32_at(e, 12) as u64);
    }
    Ok(out)
}

fn overlaps(a: (u64, u64), b: (u64, u64)) -> bool {
    a.0 < b.0 + b.1 && b.0 < a.0 + a.1
}

/// Every partition of the disk, extended ones included (they are no candidate).
pub fn partitions<D: Disk>(disk: &mut D) -> Result<Vec<Partition>, Refusal> {
    let total = disk.sectors();
    let mut sector = [0u8; SECTOR];
    if total == 0 {
        return Err(Refusal::NoTable);
    }
    read_bytes(disk, 0, &mut sector)?;
    let primary = entries(&sector)?;
    // A FAT boot sector or anything else in sector 0 has other bytes where a table's status bytes are.
    if primary.iter().any(|&(status, ..)| status != 0 && status != 0x80) {
        return Err(Refusal::NoTable);
    }
    if primary.iter().any(|&(_, kind, ..)| kind == GPT) {
        return Err(Refusal::Gpt);
    }
    let mut found = Vec::new();
    for (i, &(_, kind, first, sectors)) in primary.iter().enumerate() {
        if kind == 0 {
            continue;
        }
        if sectors == 0 || first == 0 || first + sectors > total {
            return Err(Refusal::BadTable("a primary partition is empty, covers sector 0 or runs past the disk"));
        }
        found.push(Partition { number: i as u32 + 1, kind, first, sectors });
    }
    for (i, a) in found.iter().enumerate() {
        if found[i + 1..].iter().any(|b| overlaps((a.first, a.sectors), (b.first, b.sectors))) {
            return Err(Refusal::BadTable("two primary partitions overlap"));
        }
    }
    let mut extended = found.iter().filter(|p| EXTENDED.contains(&p.kind));
    let Some(&outer) = extended.next() else { return Ok(found) };
    if extended.next().is_some() {
        return Err(Refusal::BadTable("two extended partitions"));
    }
    // The chain: each record's first entry is a logical partition, relative to that record; its second the next
    // record, relative to the extended partition's start. Records only move forward, so the chain can't loop.
    let mut record = outer.first;
    let mut logical: Vec<Partition> = Vec::new();
    loop {
        if logical.len() == MOST_LOGICAL {
            return Err(Refusal::BadTable("the extended partition's chain does not end"));
        }
        read_bytes(disk, record * SECTOR as u64, &mut sector)?;
        let entries = entries(&sector).map_err(|_| Refusal::BadTable("an extended boot record has no signature"))?;
        let (_, kind, first, sectors) = entries[0];
        if kind != 0 {
            let first = record + first;
            if sectors == 0 || first <= record || first + sectors > outer.first + outer.sectors {
                return Err(Refusal::BadTable("a logical partition lies outside its extended partition"));
            }
            if EXTENDED.contains(&kind) || kind == GPT {
                return Err(Refusal::BadTable("a logical partition of an extended type"));
            }
            let new = Partition { number: 5 + logical.len() as u32, kind, first, sectors };
            if logical.iter().any(|p| overlaps((p.first, p.sectors), (new.first, new.sectors))) {
                return Err(Refusal::BadTable("two logical partitions overlap"));
            }
            logical.push(new);
        }
        let (_, next_kind, next, _) = entries[1];
        if next_kind == 0 {
            break;
        }
        let next = outer.first + next;
        if !EXTENDED.contains(&next_kind) || next <= record || next >= outer.first + outer.sectors {
            return Err(Refusal::BadTable("an extended boot record's link points backwards or outside"));
        }
        if logical.iter().any(|p| (p.first..p.first + p.sectors).contains(&next)) {
            return Err(Refusal::BadTable("an extended boot record lies inside a logical partition"));
        }
        record = next;
    }
    found.extend(logical);
    Ok(found)
}
