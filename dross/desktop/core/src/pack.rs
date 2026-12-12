//! Packs: many files as one object.
use alloc::vec::Vec;

/// What a pack holds (desktop/tools/desktop_graph.py `pack`): many files as one object, so a bootstrap message carries
/// one handle for all of an image's programs (a boot module), or all of its fonts (a file in the root). `DROSSPK1`, a u32 count,
/// then for each file a u32 name length, the name, and its u64 offset and size in the pack; little-endian. None if
/// the bytes are not a whole, well-formed pack: an offset, a size or a name's length the address space can't hold is
/// outside the pack, whatever its low bits are.
pub fn unpack(bytes: &[u8]) -> Option<Vec<(&str, &[u8])>> {
    let u32_at = |at: usize| bytes.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize);
    let u64_at = |at: usize| bytes.get(at..at + 8).and_then(|b| usize::try_from(u64::from_le_bytes(b.try_into().unwrap())).ok());
    if bytes.get(..8)? != b"DROSSPK1" {
        return None;
    }
    let count = u32_at(8)?;
    let mut at = 12;
    let mut files = Vec::new();
    for _ in 0..count.min(4096) {
        let length = u32_at(at)?;
        let name = core::str::from_utf8(bytes.get(at + 4..(at + 4).checked_add(length)?)?).ok()?;
        let (offset, size) = (u64_at(at + 4 + length)?, u64_at(at + 12 + length)?);
        files.push((name, bytes.get(offset..offset.checked_add(size)?)?));
        at += 20 + length;
    }
    (files.len() == count).then_some(files)
}

#[cfg(test)]
mod tests {
    use super::unpack;
    use alloc::vec::Vec;

    fn pack(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut header = Vec::from(&b"DROSSPK1"[..]);
        header.extend_from_slice(&(files.len() as u32).to_le_bytes());
        let table: usize = files.iter().map(|(name, _)| 20 + name.len()).sum();
        let mut offset = 12 + table;
        let mut data = Vec::new();
        for (name, bytes) in files {
            header.extend_from_slice(&(name.len() as u32).to_le_bytes());
            header.extend_from_slice(name.as_bytes());
            header.extend_from_slice(&(offset as u64).to_le_bytes());
            header.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
            offset += bytes.len();
            data.extend_from_slice(bytes);
        }
        header.extend_from_slice(&data);
        header
    }

    #[test]
    fn files_come_back_by_name_and_bad_packs_are_refused() {
        let bytes = pack(&[("oscar-notepad", b"\x7fELF one"), ("NotoSans-Regular.ttf", b"font")]);
        assert_eq!(unpack(&bytes), Some(alloc::vec![("oscar-notepad", &b"\x7fELF one"[..]), ("NotoSans-Regular.ttf", &b"font"[..])]));
        assert_eq!(unpack(&bytes[..bytes.len() - 1]), None);
        assert_eq!(unpack(b"DROSSPK0\0\0\0\0"), None);
        assert_eq!(unpack(&pack(&[])), Some(Vec::new()));
        // The one file's offset, with a bit set that only a 64-bit address has.
        let mut far = pack(&[("a", b"file")]);
        far[21] = 1;
        assert_eq!(unpack(&far), None);
    }
}
