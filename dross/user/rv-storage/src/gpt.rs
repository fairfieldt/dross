//! GPT reading and the firmware write boundary. Every Unmatched boot reads SPL,
//! U-Boot and the DTB (`mmc 0:3`) from this card, so `boundary` refuses all of
//! them whatever range a caller asks for, and refuses every write if it cannot
//! prove where they are. Layout: UEFI 2.10 section 5.3.
use crate::sd::{Error, Result, BLOCK_SIZE};

pub const ENTRY_SIZE: usize = 128;
/// LBA 0..34: protective MBR, primary header and the usual 128 entries.
pub const TABLE_BLOCKS: u64 = 34;
/// The last partition number the firmware needs: `mmc 0:3` holds the DTB.
pub const FIRMWARE_PARTITIONS: usize = 3;
pub const MAX_PARTITIONS: usize = 16;
/// Unallocated, but holds the network boot's chainloaded U-Boot as raw bytes. That
/// agent writes it by its own path; nothing through this driver may touch it.
pub const RESERVED: (u64, u64) = (62_000_000, 62_200_000);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Partition { pub first: u64, pub last: u64, pub kind: [u8; 16] }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Table {
    pub first_usable: u64, pub last_usable: u64, pub backup: u64,
    pub partitions: [Option<Partition>; MAX_PARTITIONS],
}
/// Blocks a write may never touch: `[0, floor)` and `[ceiling, device end)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Boundary { pub floor: u64, pub ceiling: u64 }

fn word(b: &[u8], at: usize) -> u32 { u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) }
fn long(b: &[u8], at: usize) -> u64 { u64::from_le_bytes(b[at..at + 8].try_into().unwrap()) }
pub fn crc32(data: &[u8]) -> u32 { !extend_crc32(!0, data) }
/// Reflected CRC-32 without its final inversion, for hashing across blocks.
pub fn extend_crc32(mut crc: u32, data: &[u8]) -> u32 {
    for &v in data {
        crc ^= v as u32;
        for _ in 0..8 { crc = if crc & 1 != 0 { crc >> 1 ^ 0xedb8_8320 } else { crc >> 1 }; }
    }
    crc
}
/// `header` is LBA 1; `entries` is LBA 2 onward, at least `TABLE_BLOCKS - 2` blocks.
pub fn parse(header: &[u8; BLOCK_SIZE], entries: &[u8], blocks: u64) -> Result<Table> {
    if &header[..8] != b"EFI PART" || long(header, 24) != 1 || long(header, 72) != 2 { return Err(Error::Unsupported); }
    let size = word(header, 12) as usize;
    if !(92..=BLOCK_SIZE).contains(&size) { return Err(Error::Unsupported); }
    let mut check = [0; BLOCK_SIZE];
    check[..size].copy_from_slice(&header[..size]);
    check[16..20].fill(0);
    if crc32(&check[..size]) != word(header, 16) { return Err(Error::Crc); }
    let (count, entry) = (word(header, 80) as usize, word(header, 84) as usize);
    if entry != ENTRY_SIZE || count == 0 || count * entry > entries.len() { return Err(Error::Unsupported); }
    if crc32(&entries[..count * entry]) != word(header, 88) { return Err(Error::Crc); }
    let (first_usable, last_usable, backup) = (long(header, 40), long(header, 48), long(header, 32));
    if first_usable > last_usable || last_usable >= backup || backup >= blocks { return Err(Error::Bounds); }
    let mut partitions = [None; MAX_PARTITIONS];
    for (i, e) in entries[..count * entry].chunks_exact(entry).enumerate() {
        if e[..16] == [0; 16] { continue; }
        // A partition this table can't name can't be excluded from writes.
        if i >= MAX_PARTITIONS { return Err(Error::Unsupported); }
        let (first, last) = (long(e, 32), long(e, 40));
        if first > last || first < first_usable || last > last_usable { return Err(Error::Bounds); }
        partitions[i] = Some(Partition { first, last, kind: e[..16].try_into().unwrap() });
    }
    Ok(Table { first_usable, last_usable, backup, partitions })
}
/// Writes must stay above every firmware partition and every lower table copy,
/// and below the backup table. Partition slots 1..=3 must all exist: if the
/// card doesn't look like the known boot layout, nothing here is writable.
pub fn boundary(table: &Table) -> Result<Boundary> {
    let mut floor = table.first_usable;
    for p in &table.partitions[..FIRMWARE_PARTITIONS] {
        floor = floor.max(p.ok_or(Error::Unsupported)?.last + 1);
    }
    let ceiling = table.last_usable + 1;
    if floor >= ceiling { return Err(Error::Bounds); }
    Ok(Boundary { floor, ceiling })
}
impl Boundary {
    /// True only when every block of `[start, start + count)` may be written.
    pub fn allows(&self, start: u64, count: u64) -> bool {
        count != 0 && start >= self.floor && start.checked_add(count).is_some_and(|end| {
            end <= self.ceiling && (end <= RESERVED.0 || start >= RESERVED.1)
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    extern crate std;
    use super::*;
    use std::vec;
    use std::vec::Vec;
    /// Built by hand, as sgdisk would: returns LBA 1 and the entry array.
    pub fn table(blocks: u64, parts: &[(u64, u64)]) -> ([u8; BLOCK_SIZE], Vec<u8>) {
        let mut entries = vec![0; 128 * ENTRY_SIZE];
        for (i, &(first, last)) in parts.iter().enumerate() {
            let e = &mut entries[i * ENTRY_SIZE..(i + 1) * ENTRY_SIZE];
            e[..16].fill(i as u8 + 1);
            e[32..40].copy_from_slice(&first.to_le_bytes());
            e[40..48].copy_from_slice(&last.to_le_bytes());
        }
        let mut h = [0; BLOCK_SIZE];
        h[..8].copy_from_slice(b"EFI PART");
        h[12..16].copy_from_slice(&92u32.to_le_bytes());
        h[24..32].copy_from_slice(&1u64.to_le_bytes());
        h[32..40].copy_from_slice(&(blocks - 1).to_le_bytes());
        h[40..48].copy_from_slice(&34u64.to_le_bytes());
        h[48..56].copy_from_slice(&(blocks - 34).to_le_bytes());
        h[72..80].copy_from_slice(&2u64.to_le_bytes());
        h[80..84].copy_from_slice(&128u32.to_le_bytes());
        h[84..88].copy_from_slice(&(ENTRY_SIZE as u32).to_le_bytes());
        let crc = crc32(&entries);
        h[88..92].copy_from_slice(&crc.to_le_bytes());
        let crc = crc32(&h[..92]);
        h[16..20].copy_from_slice(&crc.to_le_bytes());
        (h, entries)
    }
    const STOCK: [(u64, u64); 4] = [(34, 2081), (2082, 10273), (16384, 282623), (286720, 1000000)];
    #[test]
    fn crc_vector() { assert_eq!(crc32(b"123456789"), 0xcbf4_3926); }
    #[test]
    fn boundary_excludes_all_firmware_and_tables() {
        let (h, e) = table(2_000_000, &STOCK);
        let b = boundary(&parse(&h, &e, 2_000_000).unwrap()).unwrap();
        assert_eq!(b, Boundary { floor: 282624, ceiling: 2_000_000 - 33 });
        for (first, last) in [(0, 33), (34, 2081), (2082, 10273), (16384, 282623)] {
            for lba in [first, last] { assert!(!b.allows(lba, 1), "{lba}"); }
        }
        assert!(!b.allows(0, u64::MAX));
        assert!(!b.allows(282623, 2)); // straddles the end of `mmc 0:3`
        assert!(!b.allows(u64::MAX, 2));
        assert!(!b.allows(b.ceiling - 1, 2)); // reaches the backup table
        assert!(!b.allows(b.floor, 0));
        assert!(b.allows(b.floor, 1) && b.allows(b.ceiling - 1, 1));
    }
    #[test]
    fn the_reserved_range_is_refused_whole_and_at_both_edges() {
        let b = Boundary { floor: 282624, ceiling: 62333919 };
        let (first, end) = RESERVED;
        for (start, count) in [(first, 1), (end - 1, 1), (first, end - first), (first - 1, 2), (end - 1, 2), (first - 1, end - first + 2), (282624, 62_000_000)] {
            assert!(!b.allows(start, count), "{start}+{count}");
        }
        assert!(b.allows(first - 1, 1) && b.allows(end, 1));
    }
    #[test]
    fn an_unprovable_table_gives_no_boundary() {
        let (h, e) = table(2_000_000, &STOCK);
        let mut bad = h; bad[16] ^= 1;
        assert_eq!(parse(&bad, &e, 2_000_000), Err(Error::Crc));
        let mut bad = e.clone(); bad[40] ^= 1;
        assert_eq!(parse(&h, &bad, 2_000_000), Err(Error::Crc));
        let mut bad = h; bad[0] = 0;
        assert_eq!(parse(&bad, &e, 2_000_000), Err(Error::Unsupported));
        assert_eq!(parse(&h, &e, 1000), Err(Error::Bounds)); // header's backup past the end
        // Missing `mmc 0:3`: writes can't be placed safely.
        let (h, e) = table(2_000_000, &STOCK[..2]);
        assert_eq!(boundary(&parse(&h, &e, 2_000_000).unwrap()), Err(Error::Unsupported));
    }
}
