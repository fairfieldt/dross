//! A strict reader of GUID partition tables: both copies must be sound and agree, or nothing they say about bounds can be
//! believed. Unlike fsd's it doesn't choose anything; see safety.rs for that.
use alloc::string::String;
use alloc::vec::Vec;

const SIGNATURE: &[u8; 8] = b"EFI PART";
const REVISION: u32 = 0x0001_0000;
const HEADER_MIN: u32 = 92;
pub const ENTRY_BYTES: u32 = 128;
/// Far more than a phone's 128, and what bounds what has to be read.
pub const ENTRIES_MAX: u32 = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GptError {
    Signature,
    Revision,
    HeaderSize,
    HeaderCrc,
    /// The header isn't where it says it is, or its other copy isn't at the end of the logical unit.
    Location,
    UsableRange,
    EntryLayout,
    EntriesRange,
    EntriesCrc,
    /// This entry ends before it starts, or lies outside the usable range.
    EntryRange(u32),
    /// Two entries claim the same blocks.
    Overlap,
    /// The copies disagree.
    BackupMismatch,
}

pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for &byte in bytes {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = crc >> 1 ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub alternate: u64,
    pub first_usable: u64,
    pub last_usable: u64,
    pub disk: [u8; 16],
    pub entries_at: u64,
    pub entry_count: u32,
    pub entries_crc: u32,
}

impl Header {
    /// How many blocks the entries take.
    pub fn entries_blocks(&self, block_size: u32) -> u32 {
        (self.entry_count * ENTRY_BYTES).div_ceil(block_size)
    }
}

/// One block holding a header, found at `at`, on a logical unit of `blocks` blocks.
pub fn parse_header(block: &[u8], at: u64, blocks: u64, block_size: u32) -> Result<Header, GptError> {
    let u32_at = |offset: usize| u32::from_le_bytes(block[offset..offset + 4].try_into().unwrap());
    let u64_at = |offset: usize| u64::from_le_bytes(block[offset..offset + 8].try_into().unwrap());
    if block.len() < HEADER_MIN as usize || &block[..8] != SIGNATURE {
        return Err(GptError::Signature);
    }
    if u32_at(8) != REVISION {
        return Err(GptError::Revision);
    }
    let size = u32_at(12);
    if size < HEADER_MIN || size > block_size || size as usize > block.len() {
        return Err(GptError::HeaderSize);
    }
    let mut copy = Vec::from(&block[..size as usize]);
    copy[16..20].fill(0);
    if crc32(&copy) != u32_at(16) {
        return Err(GptError::HeaderCrc);
    }
    let header = Header {
        alternate: u64_at(32),
        first_usable: u64_at(40),
        last_usable: u64_at(48),
        disk: block[56..72].try_into().unwrap(),
        entries_at: u64_at(72),
        entry_count: u32_at(80),
        entries_crc: u32_at(88),
    };
    let last = blocks.checked_sub(1).ok_or(GptError::Location)?;
    if u64_at(24) != at || (at != 1 && at != last) {
        return Err(GptError::Location);
    }
    if header.first_usable > header.last_usable || header.last_usable >= last {
        return Err(GptError::UsableRange);
    }
    if u32_at(84) != ENTRY_BYTES || header.entry_count == 0 || header.entry_count > ENTRIES_MAX {
        return Err(GptError::EntryLayout);
    }
    let entries_end = header.entries_at.checked_add(header.entries_blocks(block_size) as u64).ok_or(GptError::EntriesRange)?;
    let clear = entries_end <= header.first_usable || header.entries_at > header.last_usable;
    if header.entries_at < 2 || entries_end > last || !clear {
        return Err(GptError::EntriesRange);
    }
    Ok(header)
}

/// Checks two copies of a table belong together: the primary at LBA 1 naming the backup in the last block.
pub fn check_copies(primary: &Header, backup: &Header, blocks: u64) -> Result<(), GptError> {
    if primary.alternate != blocks - 1 || backup.alternate != 1 {
        return Err(GptError::Location);
    }
    let same = primary.first_usable == backup.first_usable
        && primary.last_usable == backup.last_usable
        && primary.disk == backup.disk
        && primary.entry_count == backup.entry_count
        && primary.entries_crc == backup.entries_crc;
    if same { Ok(()) } else { Err(GptError::BackupMismatch) }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Partition {
    pub name: String,
    pub first: u64,
    pub last: u64,
}

/// The partitions in use. `bytes` is at least the whole table.
pub fn parse_entries(bytes: &[u8], header: &Header) -> Result<Vec<Partition>, GptError> {
    let table = (header.entry_count * ENTRY_BYTES) as usize;
    if bytes.len() < table || crc32(&bytes[..table]) != header.entries_crc {
        return Err(GptError::EntriesCrc);
    }
    let mut partitions = Vec::new();
    for (index, entry) in bytes[..table].chunks_exact(ENTRY_BYTES as usize).enumerate() {
        if entry[..16].iter().all(|&byte| byte == 0) {
            continue;
        }
        let first = u64::from_le_bytes(entry[32..40].try_into().unwrap());
        let last = u64::from_le_bytes(entry[40..48].try_into().unwrap());
        if first > last || first < header.first_usable || last > header.last_usable {
            return Err(GptError::EntryRange(index as u32));
        }
        let units = entry[56..128].chunks_exact(2).map(|unit| u16::from_le_bytes([unit[0], unit[1]])).take_while(|&unit| unit != 0);
        let name = char::decode_utf16(units).map(|unit| unit.unwrap_or(char::REPLACEMENT_CHARACTER)).collect();
        partitions.push(Partition { name, first, last });
    }
    let mut sorted: Vec<&Partition> = partitions.iter().collect();
    sorted.sort_by_key(|partition| partition.first);
    if sorted.windows(2).any(|pair| pair[1].first <= pair[0].last) {
        return Err(GptError::Overlap);
    }
    Ok(partitions)
}

/// The usable blocks no partition covers, as inclusive (first, last) runs in order: where a new partition could go
/// without moving another. `partitions` must be a table `parse_entries` accepted (inside usable, no overlap).
pub fn free_extents(header: &Header, partitions: &[Partition]) -> Vec<(u64, u64)> {
    let mut sorted: Vec<(u64, u64)> = partitions.iter().map(|p| (p.first, p.last)).collect();
    sorted.sort_unstable();
    let mut free = Vec::new();
    let mut next = header.first_usable;
    for (first, last) in sorted {
        if first > next {
            free.push((next, first - 1));
        }
        next = next.max(last + 1);
    }
    if next <= header.last_usable {
        free.push((next, header.last_usable));
    }
    free
}

/// Builds tables for tests, sound until a test breaks them.
#[cfg(test)]
pub mod image {
    use super::*;

    pub const FIRST_USABLE: u64 = 6;

    pub fn entries(partitions: &[(&str, u64, u64)]) -> Vec<u8> {
        let attributed: Vec<(&str, u64, u64, u64)> = partitions.iter().map(|&(n, f, l)| (n, f, l, 0)).collect();
        entries_attributed(&attributed)
    }

    /// As `entries`, with each partition's attribute bits.
    pub fn entries_attributed(partitions: &[(&str, u64, u64, u64)]) -> Vec<u8> {
        let mut table = alloc::vec![0; 128 * ENTRY_BYTES as usize];
        for (index, &(name, first, last, attributes)) in partitions.iter().enumerate() {
            let entry = &mut table[index * ENTRY_BYTES as usize..][..ENTRY_BYTES as usize];
            entry[0] = 0xaf;
            entry[16] = index as u8 + 1;
            entry[32..40].copy_from_slice(&first.to_le_bytes());
            entry[40..48].copy_from_slice(&last.to_le_bytes());
            entry[48..56].copy_from_slice(&attributes.to_le_bytes());
            for (at, unit) in name.encode_utf16().enumerate() {
                entry[56 + at * 2..][..2].copy_from_slice(&unit.to_le_bytes());
            }
        }
        table
    }

    pub fn header(at: u64, alternate: u64, entries_at: u64, last_usable: u64, table: &[u8]) -> [u8; 92] {
        let mut h = [0; 92];
        h[..8].copy_from_slice(SIGNATURE);
        h[8..12].copy_from_slice(&REVISION.to_le_bytes());
        h[12..16].copy_from_slice(&HEADER_MIN.to_le_bytes());
        h[24..32].copy_from_slice(&at.to_le_bytes());
        h[32..40].copy_from_slice(&alternate.to_le_bytes());
        h[40..48].copy_from_slice(&FIRST_USABLE.to_le_bytes());
        h[48..56].copy_from_slice(&last_usable.to_le_bytes());
        h[56] = 0x42;
        h[72..80].copy_from_slice(&entries_at.to_le_bytes());
        h[80..84].copy_from_slice(&128u32.to_le_bytes());
        h[84..88].copy_from_slice(&ENTRY_BYTES.to_le_bytes());
        h[88..92].copy_from_slice(&crc32(table).to_le_bytes());
        reseal(&mut h);
        h
    }

    /// Makes a modified header's checksum right, so that only what the test changed is wrong.
    pub fn reseal(header: &mut [u8]) {
        header[16..20].fill(0);
        let crc = crc32(&header[..HEADER_MIN as usize]);
        header[16..20].copy_from_slice(&crc.to_le_bytes());
    }

    /// Writes both copies into a logical unit's bytes.
    pub fn write(data: &mut [u8], block_size: usize, partitions: &[(&str, u64, u64)]) {
        let attributed: Vec<(&str, u64, u64, u64)> = partitions.iter().map(|&(n, f, l)| (n, f, l, 0)).collect();
        write_attributed(data, block_size, &attributed)
    }

    /// As `write`, with each partition's attribute bits.
    pub fn write_attributed(data: &mut [u8], block_size: usize, partitions: &[(&str, u64, u64, u64)]) {
        let blocks = (data.len() / block_size) as u64;
        let table = entries_attributed(partitions);
        let table_blocks = (table.len().div_ceil(block_size)) as u64;
        let backup_entries = blocks - 1 - table_blocks;
        let last_usable = backup_entries - 1;
        let primary = header(1, blocks - 1, 2, last_usable, &table);
        let backup = header(blocks - 1, 1, backup_entries, last_usable, &table);
        data[block_size..block_size + 92].copy_from_slice(&primary);
        data[2 * block_size..2 * block_size + table.len()].copy_from_slice(&table);
        data[backup_entries as usize * block_size..][..table.len()].copy_from_slice(&table);
        data[(blocks as usize - 1) * block_size..][..92].copy_from_slice(&backup);
    }
}

#[cfg(test)]
mod tests {
    use super::image::*;
    use super::*;

    const BLOCK: u32 = 4096;
    const BLOCKS: u64 = 1000;
    const PARTS: &[(&str, u64, u64)] = &[("persist", 10, 19), ("userdata", 20, 499)];

    fn valid() -> ([u8; 92], Vec<u8>) {
        let table = entries(PARTS);
        (header(1, BLOCKS - 1, 2, BLOCKS - 8, &table), table)
    }

    fn parse(bytes: &[u8]) -> Result<Header, GptError> {
        parse_header(bytes, 1, BLOCKS, BLOCK)
    }

    #[test]
    fn free_extents_are_the_usable_runs_no_partition_covers() {
        let (h, table) = valid();
        let header = parse(&h).unwrap();
        let usable = (header.first_usable, header.last_usable);
        assert_eq!(usable, (6, BLOCKS - 8));
        let partitions = parse_entries(&table, &header).unwrap();
        assert_eq!(free_extents(&header, &partitions), [(6, 9), (500, BLOCKS - 8)]);
        let part = |name: &str, first, last| Partition { name: name.into(), first, last };
        // Out of order in the table, touching, and filling everything.
        let full = [part("b", 501, BLOCKS - 8), part("a", 6, 500)];
        assert_eq!(free_extents(&header, &full), []);
        let holes = [part("c", 300, 300), part("a", 7, 7), part("b", 9, 299)];
        assert_eq!(free_extents(&header, &holes), [(6, 6), (8, 8), (301, BLOCKS - 8)]);
        assert_eq!(free_extents(&header, &[]), [usable]);
    }

    #[test]
    fn crc32_matches_published_check() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
        assert_eq!(crc32(b""), 0);
    }

    #[test]
    fn reads_a_sound_table() {
        let (h, table) = valid();
        let header = parse(&h).unwrap();
        assert_eq!(header.entries_blocks(BLOCK), 4);
        let partitions = parse_entries(&table, &header).unwrap();
        assert_eq!(partitions.len(), 2);
        assert_eq!(partitions[1], Partition { name: "userdata".into(), first: 20, last: 499 });
    }

    #[test]
    fn every_broken_header_field_is_an_error() {
        let (h, _) = valid();
        let cases: &[(usize, &[u8], GptError)] = &[
            (0, b"XFI PART", GptError::Signature),
            (8, &[0, 0, 2, 0], GptError::Revision),
            (12, &[91, 0, 0, 0], GptError::HeaderSize),
            (12, &[1, 16, 0, 0], GptError::HeaderSize),
            (24, &[2], GptError::Location),
            (40, &[0xff; 8], GptError::UsableRange),
            (48, &[(BLOCKS - 1) as u8, (BLOCKS >> 8) as u8], GptError::UsableRange),
            (84, &[64], GptError::EntryLayout),
            (80, &[0, 0, 0, 0], GptError::EntryLayout),
            (80, &[0, 0, 1, 0], GptError::EntryLayout),
            (72, &[1], GptError::EntriesRange),
            (72, &[6], GptError::EntriesRange),
            (72, &[0xff; 8], GptError::EntriesRange),
        ];
        for &(offset, bytes, expected) in cases {
            let mut broken = h;
            broken[offset..offset + bytes.len()].copy_from_slice(bytes);
            reseal(&mut broken);
            assert_eq!(parse(&broken), Err(expected), "{offset:#x}");
        }
    }

    #[test]
    fn a_header_with_a_stale_checksum_is_an_error() {
        let (mut h, _) = valid();
        h[40] ^= 1;
        assert_eq!(parse(&h), Err(GptError::HeaderCrc));
    }

    #[test]
    fn a_header_elsewhere_than_it_claims_is_an_error() {
        let (h, _) = valid();
        assert_eq!(parse_header(&h, 2, BLOCKS, BLOCK), Err(GptError::Location));
        assert_eq!(parse_header(&h, 1, 0, BLOCK), Err(GptError::Location));
    }

    #[test]
    fn broken_entries_are_errors() {
        let (h, _) = valid();
        let header = parse(&h).unwrap();
        let mut bad = entries(PARTS);
        bad[40] ^= 1;
        assert_eq!(parse_entries(&bad, &header), Err(GptError::EntriesCrc));
        assert_eq!(parse_entries(&bad[..100], &header), Err(GptError::EntriesCrc));

        let check = |parts: &[(&str, u64, u64)], expected| {
            let table = entries(parts);
            let header = Header { entries_crc: crc32(&table), ..header };
            assert_eq!(parse_entries(&table, &header), Err(expected));
        };
        check(&[("a", 30, 29)], GptError::EntryRange(0));
        check(&[("a", 2, 29)], GptError::EntryRange(0));
        check(&[("ok", 10, 11), ("a", 900, BLOCKS)], GptError::EntryRange(1));
        check(&[("a", 10, 20), ("b", 20, 30)], GptError::Overlap);
        check(&[("a", 10, 40), ("b", 20, 30)], GptError::Overlap);
    }

    #[test]
    fn name_stops_at_nul_and_unused_entries_do_not_count() {
        let mut table = entries(&[("userdata", 20, 30)]);
        table[56 + 8 * 2 + 2] = b'x'; // Past the NUL.
        let (h, _) = valid();
        let header = Header { entries_crc: crc32(&table), ..parse(&h).unwrap() };
        let partitions = parse_entries(&table, &header).unwrap();
        assert_eq!(partitions.len(), 1);
        assert_eq!(partitions[0].name, "userdata");
    }

    #[test]
    fn copies_must_agree() {
        let (h, table) = valid();
        let primary = parse(&h).unwrap();
        let backup_bytes = header(BLOCKS - 1, 1, BLOCKS - 5, BLOCKS - 8, &table);
        let backup = parse_header(&backup_bytes, BLOCKS - 1, BLOCKS, BLOCK).unwrap();
        assert_eq!(check_copies(&primary, &backup, BLOCKS), Ok(()));
        assert_eq!(check_copies(&primary, &backup, BLOCKS + 1), Err(GptError::Location));
        assert_eq!(check_copies(&primary, &Header { alternate: 2, ..backup }, BLOCKS), Err(GptError::Location));
        assert_eq!(check_copies(&primary, &Header { last_usable: 5, ..backup }, BLOCKS), Err(GptError::BackupMismatch));
        assert_eq!(check_copies(&primary, &Header { first_usable: 7, ..backup }, BLOCKS), Err(GptError::BackupMismatch));
        assert_eq!(check_copies(&primary, &Header { disk: [1; 16], ..backup }, BLOCKS), Err(GptError::BackupMismatch));
        assert_eq!(check_copies(&primary, &Header { entry_count: 64, ..backup }, BLOCKS), Err(GptError::BackupMismatch));
        assert_eq!(check_copies(&primary, &Header { entries_crc: 1, ..backup }, BLOCKS), Err(GptError::BackupMismatch));
    }

    #[test]
    fn a_table_too_big_to_read_is_an_error() {
        let (h, table) = valid();
        let mut broken = h;
        broken[80..84].copy_from_slice(&(ENTRIES_MAX + 1).to_le_bytes());
        reseal(&mut broken);
        assert_eq!(parse(&broken), Err(GptError::EntryLayout));
        let _ = table;
    }
}
