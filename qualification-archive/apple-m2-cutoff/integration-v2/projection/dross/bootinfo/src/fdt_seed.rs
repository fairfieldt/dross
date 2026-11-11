//! Consume firmware's standard /chosen/rng-seed before constructing shared FDT
//! views or publishing any userspace handles. No allocator or crypto fallback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Invalid;
pub(crate) fn word(b: &[u8], at: usize) -> Result<u32, Invalid> {
    Ok(u32::from_be_bytes(
        b.get(at..at.checked_add(4).ok_or(Invalid)?)
            .ok_or(Invalid)?
            .try_into()
            .unwrap(),
    ))
}
pub(crate) fn end(start: usize, len: usize, limit: usize) -> Result<usize, Invalid> {
    start
        .checked_add(len)
        .filter(|&n| n <= limit)
        .ok_or(Invalid)
}
pub(crate) fn align(n: usize, limit: usize) -> Result<usize, Invalid> {
    n.checked_add(3)
        .map(|n| n & !3)
        .filter(|&n| n <= limit)
        .ok_or(Invalid)
}
/// A missing, short or all-zero seed yields None. Duplicate properties/nodes or
/// malformed structure yield Invalid. Every recognized seed value is erased,
/// including invalid-length/duplicate values. The caller owns this mutable DTB
/// exclusively and must not have created another view of it yet.
pub fn take(blob: &mut [u8]) -> Result<Option<[u8; 32]>, Invalid> {
    if word(blob, 0)? != 0xd00dfeed || blob.len() < 40 {
        return Err(Invalid);
    }
    let total = word(blob, 4)? as usize;
    if total > blob.len() || total < 40 {
        return Err(Invalid);
    }
    let base = word(blob, 8)? as usize;
    let strings = word(blob, 12)? as usize;
    let finish = end(base, word(blob, 36)? as usize, total)?;
    let strings_end = end(strings, word(blob, 32)? as usize, total)?;
    if base < 40
        || strings < 40
        || base & 3 != 0
        || (base < strings_end && strings < finish)
        || word(blob, 20)? < 17
        || word(blob, 24)? > 17
    {
        return Err(Invalid);
    }
    let mut at = base;
    let mut depth = 0usize;
    let mut chosen = None;
    let mut chosen_count = 0;
    let mut seed_count = 0;
    let mut seed = None;
    let mut root = false;
    loop {
        let token = word(blob, at)?;
        at = end(at, 4, finish)?;
        match token {
            1 => {
                let len = blob
                    .get(at..finish)
                    .ok_or(Invalid)?
                    .iter()
                    .position(|&b| b == 0)
                    .ok_or(Invalid)?;
                let name_end = end(at, len, finish)?;
                if depth == 0 {
                    if root || len != 0 {
                        return Err(Invalid);
                    }
                    root = true;
                }
                if depth == 1 && &blob[at..name_end] == b"chosen" {
                    chosen = Some(2);
                    chosen_count += 1;
                }
                depth = depth.checked_add(1).filter(|&n| n <= 64).ok_or(Invalid)?;
                at = align(end(name_end, 1, finish)?, finish)?;
            }
            2 => {
                if depth == 0 {
                    return Err(Invalid);
                }
                if chosen == Some(depth) {
                    chosen = None
                }
                depth -= 1;
            }
            3 => {
                if depth == 0 {
                    return Err(Invalid);
                }
                let len = word(blob, at)? as usize;
                let name_offset = word(blob, end(at, 4, finish)?)? as usize;
                at = end(at, 8, finish)?;
                let data_end = end(at, len, finish)?;
                let name_start = end(strings, name_offset, strings_end)?;
                let name_len = blob
                    .get(name_start..strings_end)
                    .ok_or(Invalid)?
                    .iter()
                    .position(|&b| b == 0)
                    .ok_or(Invalid)?;
                let is_seed = chosen == Some(depth)
                    && &blob[name_start..name_start + name_len] == b"rng-seed";
                if is_seed {
                    seed_count += 1;
                    if len >= 32 {
                        let bytes: [u8; 32] = blob[at..at + 32].try_into().unwrap();
                        if bytes.iter().any(|&b| b != 0) {
                            seed = Some(bytes)
                        }
                    }
                    for byte in &mut blob[at..data_end] {
                        // Volatile stores prevent elimination of the secret erasure.
                        unsafe { core::ptr::write_volatile(byte, 0) }
                    }
                }
                at = align(data_end, finish)?;
            }
            4 => {}
            9 => {
                if !root || depth != 0 || chosen_count > 1 || seed_count > 1 {
                    return Err(Invalid);
                }
                return Ok(seed);
            }
            _ => return Err(Invalid),
        }
    }
}
#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::{vec, vec::Vec};
    fn u32be(out: &mut Vec<u8>, v: u32) {
        out.extend_from_slice(&v.to_be_bytes());
    }
    fn tree(values: &[&[u8]]) -> Vec<u8> {
        let mut s = Vec::new();
        u32be(&mut s, 1);
        s.extend_from_slice(&[0; 4]);
        u32be(&mut s, 1);
        s.extend_from_slice(b"chosen\0\0");
        for seed in values {
            u32be(&mut s, 3);
            u32be(&mut s, seed.len() as u32);
            u32be(&mut s, 0);
            s.extend_from_slice(seed);
            s.resize((s.len() + 3) & !3, 0);
        }
        for token in [2, 2, 9] {
            u32be(&mut s, token);
        }
        let strings = b"rng-seed\0";
        let mut b = vec![];
        for v in [
            0xd00dfeed,
            (56 + s.len() + strings.len()) as u32,
            56,
            (56 + s.len()) as u32,
            40,
            17,
            16,
            0,
            strings.len() as u32,
            s.len() as u32,
        ] {
            u32be(&mut b, v);
        }
        b.extend_from_slice(&[0; 16]);
        b.extend_from_slice(&s);
        b.extend_from_slice(strings);
        b
    }
    #[test]
    fn takes_valid_seed_and_erases_firmware_bytes() {
        let mut b = tree(&[&[0x5a; 32]]);
        let before = b.clone();
        assert_eq!(take(&mut b), Ok(Some([0x5a; 32])));
        assert!(b[88..120].iter().all(|&n| n == 0));
        assert_eq!(&b[..88], &before[..88]);
        assert_eq!(&b[120..], &before[120..]);
        assert_eq!(take(&mut b), Ok(None));
    }
    #[test]
    fn absent_short_zero_and_long_seed() {
        let mut b = tree(&[]);
        assert_eq!(take(&mut b), Ok(None));
        let mut b = tree(&[&[0; 32]]);
        assert_eq!(take(&mut b), Ok(None));
        let mut b = tree(&[&[0x5a; 16]]);
        assert_eq!(take(&mut b), Ok(None));
        assert!(b[88..104].iter().all(|&n| n == 0));
        let mut b = tree(&[&[0x5a; 64]]);
        assert_eq!(take(&mut b), Ok(Some([0x5a; 32])));
        assert!(b[88..152].iter().all(|&n| n == 0));
    }
    #[test]
    fn duplicate_seeds_are_erased_and_rejected() {
        let mut b = tree(&[&[0x5a; 32], &[0x6b; 32]]);
        assert_eq!(take(&mut b), Err(Invalid));
        assert!(!b.contains(&0x5a));
        assert!(!b.contains(&0x6b));
    }
    #[test]
    fn every_truncation_and_bad_ranges_reject() {
        let original = tree(&[&[0x5a; 32]]);
        for len in 0..original.len() {
            assert_eq!(take(&mut original[..len].to_vec()), Err(Invalid));
        }
        let mut b = original.clone();
        b[80..84].copy_from_slice(&u32::MAX.to_be_bytes());
        assert_eq!(take(&mut b), Err(Invalid));
        let mut b = original;
        b[12..16].copy_from_slice(&u32::MAX.to_be_bytes());
        assert_eq!(take(&mut b), Err(Invalid));
    }
}
