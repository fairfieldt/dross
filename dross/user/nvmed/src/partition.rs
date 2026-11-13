//! One GPT partition as the whole block device a client sees. A driver that may write the internal SSD binds to a
//! partition by its unique GUID, and only one of dross's types: Linux filesystem data (dross-data) or Microsoft basic
//! data (the FAT boot partition, DROSSBOOT). It can't reach macOS's partitions (APFS, Apple_Boot, recovery), the GPT
//! itself or free space, whatever a client asks.

/// GPT's Linux filesystem data type, 0FC63DAF-8483-4772-8E79-3D69D8477DE4, as stored on disk.
pub const LINUX_DATA: [u8; 16] = [
    0xaf, 0x3d, 0xc6, 0x0f, 0x83, 0x84, 0x72, 0x47, 0x8e, 0x79, 0x3d, 0x69, 0xd8, 0x47, 0x7d, 0xe4,
];

/// GPT's Microsoft basic data type, EBD0A0A2-B9E5-4433-87C0-68B6B72699C7, as stored on disk: FAT boot partitions.
pub const BASIC_DATA: [u8; 16] = [
    0xa2, 0xa0, 0xd0, 0xeb, 0xe5, 0xb9, 0x33, 0x44, 0x87, 0xc0, 0x68, 0xb6, 0xb7, 0x26, 0x99, 0xc7,
];

/// The only partition types a driver binds to.
pub const BINDABLE: [[u8; 16]; 2] = [LINUX_DATA, BASIC_DATA];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    /// First block of the partition, in device blocks.
    pub first: u64,
    /// Blocks in the partition.
    pub blocks: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// No valid primary GPT header, or its checksums don't match.
    NoTable,
    /// No partition has that unique GUID.
    NotFound,
    /// It exists but its type isn't one of BINDABLE.
    WrongType,
    /// Its extent is outside the table's usable area, or overlaps another partition.
    BadExtent,
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { crc >> 1 ^ 0xedb8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

/// Where the entry array is and how big it is, from the header block (LBA 1): (first LBA, bytes).
pub fn entries_of(header: &[u8]) -> Result<(u64, usize), Error> {
    if header.len() < 92 || &header[..8] != b"EFI PART" {
        return Err(Error::NoTable);
    }
    let size = u32_at(header, 12) as usize;
    if !(92..=header.len()).contains(&size) {
        return Err(Error::NoTable);
    }
    let mut check = [0u8; 512];
    check[..size.min(512)].copy_from_slice(&header[..size.min(512)]);
    check[16..20].fill(0);
    if crc32(&check[..size]) != u32_at(header, 16) {
        return Err(Error::NoTable);
    }
    let (count, entry) = (u32_at(header, 80) as usize, u32_at(header, 84) as usize);
    if entry < 128 || entry % 8 != 0 || count == 0 || count > 1024 {
        return Err(Error::NoTable);
    }
    Ok((u64_at(header, 72), count * entry))
}

/// The partition with this unique GUID (on-disk byte order), which must be of a BINDABLE type, inside the usable area,
/// and overlap no other entry.
pub fn find(header: &[u8], entries: &[u8], unique: &[u8; 16]) -> Result<Range, Error> {
    let (_, bytes) = entries_of(header)?;
    if entries.len() < bytes || crc32(&entries[..bytes]) != u32_at(header, 88) {
        return Err(Error::NoTable);
    }
    let (first_usable, last_usable) = (u64_at(header, 40), u64_at(header, 48));
    let entry = u32_at(header, 84) as usize;
    let used = entries[..bytes].chunks_exact(entry).filter(|e| e[..16] != [0; 16]);
    let mut found = None;
    for e in used.clone() {
        if &e[16..32] == unique {
            if !BINDABLE.iter().any(|kind| e[..16] == kind[..]) {
                return Err(Error::WrongType);
            }
            found = Some((u64_at(e, 32), u64_at(e, 40)));
        }
    }
    let (start, end) = found.ok_or(Error::NotFound)?;
    if start > end || start < first_usable || end > last_usable {
        return Err(Error::BadExtent);
    }
    for e in used {
        if &e[16..32] != unique && u64_at(e, 32) <= end && start <= u64_at(e, 40) {
            return Err(Error::BadExtent);
        }
    }
    Ok(Range { first: start, blocks: end - start + 1 })
}

/// Bytes of entry array `bind` reads: 128 entries of 128 bytes, the size every GPT writer uses.
const MOST_ENTRIES: usize = 16384;

/// Reads the primary GPT through `controller` and binds to the partition with this unique GUID.
pub fn bind<H: crate::controller::Hw>(controller: &mut crate::controller::Controller<H>, unique: &[u8; 16])
    -> Result<Range, BindError> {
    let block = controller.identity.block_bytes as usize;
    let window = controller.window();
    if block > 4096 || window.bytes < MOST_ENTRIES {
        return Err(BindError::Table(Error::NoTable));
    }
    let mut header = [0u8; 4096];
    controller.read(1, 1).map_err(BindError::Read)?;
    // SAFETY: the driver's own window, which the controller has finished writing.
    unsafe { core::ptr::copy_nonoverlapping(window.cpu, header.as_mut_ptr(), block) };
    let (lba, bytes) = entries_of(&header[..block]).map_err(BindError::Table)?;
    if bytes > MOST_ENTRIES {
        return Err(BindError::Table(Error::NoTable));
    }
    let mut entries = [0u8; MOST_ENTRIES];
    controller.read(lba, bytes.div_ceil(block) as u32).map_err(BindError::Read)?;
    // SAFETY: as above.
    unsafe { core::ptr::copy_nonoverlapping(window.cpu, entries.as_mut_ptr(), bytes) };
    let range = find(&header[..block], &entries[..bytes], unique).map_err(BindError::Table)?;
    if range.first.checked_add(range.blocks).is_none_or(|end| end > controller.identity.blocks) {
        return Err(BindError::Table(Error::BadExtent));
    }
    Ok(range)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindError {
    Read(crate::controller::Error),
    Table(Error),
}

/// A GUID in its text form, as diskutil prints it, to on-disk (mixed-endian) bytes.
pub fn guid(text: &str) -> Option<[u8; 16]> {
    let bytes = text.as_bytes();
    if bytes.len() != 36 || [8, 13, 18, 23].iter().any(|&i| bytes[i] != b'-') {
        return None;
    }
    let mut hex = bytes.iter().filter(|b| **b != b'-');
    let mut plain = [0u8; 16];
    for byte in plain.iter_mut() {
        let digit = |c: u8| (c as char).to_digit(16);
        *byte = (digit(*hex.next()?)? << 4 | digit(*hex.next()?)?) as u8;
    }
    let mut out = plain;
    out[..4].copy_from_slice(&[plain[3], plain[2], plain[1], plain[0]]);
    out[4..6].copy_from_slice(&[plain[5], plain[4]]);
    out[6..8].copy_from_slice(&[plain[7], plain[6]]);
    Some(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::vec;
    use std::vec::Vec;

    pub const DATA: &str = "6A5E1D3C-0B4F-4C2A-9D8E-7F6A5B4C3D2E";
    pub const MACOS: &str = "D9D36338-97AF-4F8B-9D88-DD848CDA5DD0";
    pub const BOOT: &str = "8BA673CE-7483-40A4-B417-94081283AA78";
    const RECOVERY: &str = "F873B32E-626B-4208-9A55-C8DA81A89FEC";
    const APFS: &str = "7C3457EF-0000-11AA-AA11-00306543ECAC";
    const APPLE_BOOT: &str = "426F6F74-0000-11AA-AA11-00306543ECAC";

    /// A table like hallow's after the approved change, scaled down: macOS, then dross-data.
    pub fn table(entries_lba: u64, data_extent: (u64, u64)) -> (Vec<u8>, Vec<u8>) {
        let mut entries = vec![0u8; 128 * 128];
        let mut put = |i: usize, kind: &str, unique: &str, (a, b): (u64, u64)| {
            let e = &mut entries[i * 128..(i + 1) * 128];
            e[..16].copy_from_slice(&guid(kind).unwrap());
            e[16..32].copy_from_slice(&guid(unique).unwrap());
            e[32..40].copy_from_slice(&a.to_le_bytes());
            e[40..48].copy_from_slice(&b.to_le_bytes());
        };
        put(0, APFS, MACOS, (6, 999));
        put(1, "0FC63DAF-8483-4772-8E79-3D69D8477DE4", DATA, data_extent);
        put(2, "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7", BOOT, (5000, 5999));
        put(3, APPLE_BOOT, RECOVERY, (6000, 6999));
        let mut header = vec![0u8; 4096];
        header[..8].copy_from_slice(b"EFI PART");
        header[8..12].copy_from_slice(&[0, 0, 1, 0]);
        header[12..16].copy_from_slice(&92u32.to_le_bytes());
        header[24..32].copy_from_slice(&1u64.to_le_bytes());
        header[40..48].copy_from_slice(&6u64.to_le_bytes());
        header[48..56].copy_from_slice(&8000u64.to_le_bytes());
        header[72..80].copy_from_slice(&entries_lba.to_le_bytes());
        header[80..84].copy_from_slice(&128u32.to_le_bytes());
        header[84..88].copy_from_slice(&128u32.to_le_bytes());
        header[88..92].copy_from_slice(&crc32(&entries).to_le_bytes());
        let crc = crc32(&header[..92]);
        header[16..20].copy_from_slice(&crc.to_le_bytes());
        (header, entries)
    }

    #[test]
    fn binds_only_the_named_linux_partition() {
        let (header, entries) = table(2, (1000, 4999));
        assert_eq!(entries_of(&header), Ok((2, 128 * 128)));
        assert_eq!(find(&header, &entries, &guid(DATA).unwrap()), Ok(Range { first: 1000, blocks: 4000 }));
        // The FAT boot partition binds too; macOS's container and its Apple_Boot partition never do.
        assert_eq!(find(&header, &entries, &guid(BOOT).unwrap()), Ok(Range { first: 5000, blocks: 1000 }));
        assert_eq!(find(&header, &entries, &guid(MACOS).unwrap()), Err(Error::WrongType));
        assert_eq!(find(&header, &entries, &guid(RECOVERY).unwrap()), Err(Error::WrongType));
        assert_eq!(find(&header, &entries, &guid("00000000-0000-0000-0000-000000000001").unwrap()), Err(Error::NotFound));
    }

    #[test]
    fn a_damaged_or_overlapping_table_binds_nothing() {
        let (mut header, entries) = table(2, (1000, 4999));
        header[50] ^= 1;
        assert_eq!(find(&header, &entries, &guid(DATA).unwrap()), Err(Error::NoTable));
        let (header, mut entries) = table(2, (1000, 4999));
        entries[300] ^= 1;
        assert_eq!(find(&header, &entries, &guid(DATA).unwrap()), Err(Error::NoTable));
        let (header, entries) = table(2, (900, 4999));
        assert_eq!(find(&header, &entries, &guid(DATA).unwrap()), Err(Error::BadExtent));
        let (header, entries) = table(2, (1000, 9000));
        assert_eq!(find(&header, &entries, &guid(DATA).unwrap()), Err(Error::BadExtent));
    }

    #[test]
    fn guid_text_matches_the_disk_layout() {
        // The Linux type's on-disk bytes, from its text form.
        assert_eq!(guid("0FC63DAF-8483-4772-8E79-3D69D8477DE4"), Some(LINUX_DATA));
        assert_eq!(guid("EBD0A0A2-B9E5-4433-87C0-68B6B72699C7"), Some(BASIC_DATA));
        assert_eq!(guid("0FC63DAF84834772-8E79-3D69D8477DE4"), None);
    }
}
