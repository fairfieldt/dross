//! One 4 KiB page in the LZ4 block format (lz4's `LZ4_compress_default` and `LZ4_decompress_safe` read and write the
//! same bytes), for the kernel's compressed memory (`kernel/src/memory/store.rs`).
//!
//! LZ4 because it needs nothing a 32-bit CPU without SSE lacks: byte and 32-bit word compares, a 4096-entry hash table
//! of 16-bit positions (8 KiB the caller owns, so that no kernel stack carries it), no entropy coding. A page fits the
//! format's 64 KiB window whole, so every position is a candidate.
//!
//! The compressor is lz4's fast greedy one: hash each 4-byte word, take the last position with the same hash if its
//! four bytes match, extend the match both ways, and skip ahead faster through data that finds none (every 64 misses
//! the step grows by one byte). The block keeps the format's end rules: the last 5 bytes are literals and no match
//! starts in the last 12.
//!
//! The decompressor checks every length and offset against both buffers: a corrupt block is an error, never a read or
//! write outside them, and it must fill the page exactly.
#![no_std]
#![forbid(unsafe_code)]

/// The page this compresses.
pub const PAGE: usize = 4096;
/// Entries in the compressor's hash table.
pub const TABLE: usize = 1 << HASH_LOG;
const HASH_LOG: u32 = 12;
/// No match starts in the last 12 bytes, and the last 5 are always literals (the LZ4 block format's end rules).
const MFLIMIT: usize = 12;
const LAST_LITERALS: usize = 5;
const MIN_MATCH: usize = 4;
/// Misses before the search step grows (lz4's skip trigger, at acceleration 1).
const SKIP_TRIGGER: u32 = 6;

/// The compressor's scratch: a position for each hash.
pub type Table = [u16; TABLE];

fn word(page: &[u8; PAGE], at: usize) -> u32 {
    u32::from_le_bytes([page[at], page[at + 1], page[at + 2], page[at + 3]])
}

fn hash(word: u32) -> usize {
    (word.wrapping_mul(2_654_435_761) >> (32 - HASH_LOG)) as usize
}

/// Whether every byte of `page` is zero.
pub fn is_zero(page: &[u8; PAGE]) -> bool {
    page.chunks_exact(8).all(|chunk| u64::from_ne_bytes(chunk.try_into().unwrap()) == 0)
}

/// Writes into `out` from `at`, refusing to pass its end.
struct Out<'a> {
    bytes: &'a mut [u8],
    at: usize,
}

impl Out<'_> {
    fn room(&self, n: usize) -> bool {
        self.bytes.len() - self.at >= n
    }
    fn byte(&mut self, b: u8) {
        self.bytes[self.at] = b;
        self.at += 1;
    }
    /// A length's bytes after its token nibble: runs of 255 and a last byte below it.
    fn length(&mut self, mut n: usize) {
        while n >= 255 {
            self.byte(255);
            n -= 255;
        }
        self.byte(n as u8);
    }
    /// One sequence: `literals`, then a match of `length` bytes `offset` back (none for the last sequence). False if
    /// `out` hasn't room for it.
    fn sequence(&mut self, literals: &[u8], last: Option<(usize, usize)>) -> bool {
        let lit = literals.len();
        let match_extra = last.map_or(0, |(_, length)| length - MIN_MATCH);
        let extension = |n: usize| if n >= 15 { (n - 15) / 255 + 1 } else { 0 };
        let size = 1 + extension(lit) + lit + if last.is_some() { 2 + extension(match_extra) } else { 0 };
        if !self.room(size) {
            return false;
        }
        let token = ((lit.min(15) as u8) << 4) | match_extra.min(15) as u8;
        self.byte(token);
        if lit >= 15 {
            self.length(lit - 15);
        }
        self.bytes[self.at..self.at + lit].copy_from_slice(literals);
        self.at += lit;
        if let Some((offset, _)) = last {
            self.byte(offset as u8);
            self.byte((offset >> 8) as u8);
            if match_extra >= 15 {
                self.length(match_extra - 15);
            }
        }
        true
    }
}

/// Compresses `page` into `out` as one LZ4 block and returns its length, or None if it doesn't fit in `out` (a page
/// that doesn't compress to `out.len()` isn't worth keeping compressed). `table` is scratch; its contents don't
/// matter going in.
pub fn compress(page: &[u8; PAGE], table: &mut Table, out: &mut [u8]) -> Option<usize> {
    table.fill(0);
    let mut out = Out { bytes: out, at: 0 };
    let match_limit = PAGE - LAST_LITERALS;
    let last_start = PAGE - MFLIMIT;
    let mut anchor = 0;
    table[hash(word(page, 0))] = 0;
    let mut ip = 1;
    'sequences: loop {
        // Find a match: a position whose word hashes alike and is alike.
        let mut misses = 1u32 << SKIP_TRIGGER;
        let mut found;
        loop {
            if ip > last_start {
                break 'sequences;
            }
            let here = word(page, ip);
            let h = hash(here);
            found = table[h] as usize;
            table[h] = ip as u16;
            if found < ip && word(page, found) == here {
                break;
            }
            ip += (misses >> SKIP_TRIGGER) as usize;
            misses += 1;
        }
        // Back over bytes before both that match too.
        while ip > anchor && found > 0 && page[ip - 1] == page[found - 1] {
            ip -= 1;
            found -= 1;
        }
        let mut length = MIN_MATCH;
        while ip + length < match_limit && page[ip + length] == page[found + length] {
            length += 1;
        }
        if !out.sequence(&page[anchor..ip], Some((ip - found, length))) {
            return None;
        }
        ip += length;
        anchor = ip;
        if ip > last_start {
            break;
        }
        // The position two back, as lz4 does, so that runs just matched can be found again.
        table[hash(word(page, ip - 2))] = (ip - 2) as u16;
    }
    out.sequence(&page[anchor..], None).then_some(out.at)
}

/// Why a block didn't decompress.
#[derive(Debug, PartialEq, Eq)]
pub enum Corrupt {
    /// It ends inside a sequence.
    Truncated,
    /// A match reaches back before the page's start.
    Offset,
    /// It makes more or less than a page.
    Length,
}

/// Decompresses one block that `compress` made (or any LZ4 block of exactly one page) into `page`.
pub fn decompress(block: &[u8], page: &mut [u8; PAGE]) -> Result<(), Corrupt> {
    let mut ip = 0;
    let mut op = 0;
    let next = |ip: &mut usize| -> Result<u8, Corrupt> {
        let b = *block.get(*ip).ok_or(Corrupt::Truncated)?;
        *ip += 1;
        Ok(b)
    };
    let length = |ip: &mut usize, mut n: usize| -> Result<usize, Corrupt> {
        if n == 15 {
            loop {
                let b = next(ip)?;
                n += b as usize;
                if b != 255 {
                    break;
                }
                if n > PAGE {
                    return Err(Corrupt::Length);
                }
            }
        }
        Ok(n)
    };
    loop {
        let token = next(&mut ip)?;
        let lit = length(&mut ip, (token >> 4) as usize)?;
        if lit > PAGE - op {
            return Err(Corrupt::Length);
        }
        let literals = block.get(ip..ip + lit).ok_or(Corrupt::Truncated)?;
        page[op..op + lit].copy_from_slice(literals);
        ip += lit;
        op += lit;
        if ip == block.len() {
            break;
        }
        let offset = next(&mut ip)? as usize | (next(&mut ip)? as usize) << 8;
        if offset == 0 || offset > op {
            return Err(Corrupt::Offset);
        }
        let count = length(&mut ip, (token & 15) as usize)? + MIN_MATCH;
        if count > PAGE - op {
            return Err(Corrupt::Length);
        }
        let from = op - offset;
        if offset >= count {
            page.copy_within(from..from + count, op);
        } else {
            // Overlapping: each byte may be one just written.
            for i in 0..count {
                page[op + i] = page[from + i];
            }
        }
        op += count;
    }
    if op == PAGE { Ok(()) } else { Err(Corrupt::Length) }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    /// xorshift64*: test data without a dependency.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    fn roundtrip(page: &[u8; PAGE]) -> Option<usize> {
        let mut table = [0u16; TABLE];
        let mut out = [0u8; PAGE + PAGE / 255 + 16];
        let n = compress(page, &mut table, &mut out).expect("a page fits in its worst case");
        let mut back = [0xa5u8; PAGE];
        decompress(&out[..n], &mut back).expect("its own block decompresses");
        assert!(back[..] == page[..], "round trip differs");
        // The same with a bound just big enough, and one byte too small.
        let mut tight = [0u8; PAGE + PAGE / 255 + 16];
        assert_eq!(compress(page, &mut table, &mut tight[..n]), Some(n));
        assert_eq!(compress(page, &mut table, &mut tight[..n - 1]), None);
        Some(n)
    }

    /// Pages of every kind the kernel stores: zeroes, runs, counters, text, structs with pointers, noise, mixtures.
    fn pages() -> Vec<[u8; PAGE]> {
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        let mut all = Vec::new();
        all.push([0u8; PAGE]);
        all.push([0xffu8; PAGE]);
        for period in [1usize, 2, 3, 4, 5, 7, 8, 13, 64, 255, 256, 1000, 4095] {
            let mut p = [0u8; PAGE];
            for (i, b) in p.iter_mut().enumerate() {
                *b = (i % period) as u8 ^ 0x5a;
            }
            all.push(p);
        }
        // Little-endian counters, as an array of indices.
        let mut p = [0u8; PAGE];
        for (i, c) in p.chunks_exact_mut(4).enumerate() {
            c.copy_from_slice(&(i as u32 * 3).to_le_bytes());
        }
        all.push(p);
        // Text from a small vocabulary.
        let words: [&[u8]; 8] = [b"the ", b"memory ", b"page ", b"compressed ", b"kernel ", b"of ", b"a ", b"dross\n"];
        let mut p = [0u8; PAGE];
        let mut at = 0;
        while at < PAGE {
            let w = words[rng.below(8) as usize];
            let n = w.len().min(PAGE - at);
            p[at..at + n].copy_from_slice(&w[..n]);
            at += n;
        }
        all.push(p);
        // Heap-like: 32-byte records of a pointer, a length, a tag and zero padding.
        let mut p = [0u8; PAGE];
        for (i, r) in p.chunks_exact_mut(32).enumerate() {
            r[..4].copy_from_slice(&(0x0804_0000u32 + rng.below(4096) as u32 * 16).to_le_bytes());
            r[4..8].copy_from_slice(&(i as u32).to_le_bytes());
            r[8] = rng.below(4) as u8;
        }
        all.push(p);
        // Noise, and noise in part.
        for keep in [PAGE, 4000, 2048, 1024, 64, 1] {
            let mut p = [0u8; PAGE];
            for b in p[..keep].iter_mut() {
                *b = rng.next() as u8;
            }
            all.push(p);
        }
        // A match that runs into the end, and one whose start is near it.
        let mut p = [7u8; PAGE];
        p[PAGE - 20] = 1;
        all.push(p);
        let mut p = [0u8; PAGE];
        for b in p[..PAGE - 13].iter_mut() {
            *b = rng.next() as u8;
        }
        all.push(p);
        // Random mixtures of runs, copies from earlier in the page and noise.
        for _ in 0..3000 {
            let mut p = [0u8; PAGE];
            let mut at = 0;
            while at < PAGE {
                let n = (1 + rng.below(300) as usize).min(PAGE - at);
                match rng.below(4) {
                    0 => p[at..at + n].fill(rng.next() as u8),
                    1 if at > 0 => {
                        let from = rng.below(at as u64) as usize;
                        for i in 0..n {
                            p[at + i] = p[from + i];
                        }
                    }
                    _ => {
                        for b in p[at..at + n].iter_mut() {
                            *b = rng.next() as u8;
                        }
                    }
                }
                at += n;
            }
            all.push(p);
        }
        all
    }

    #[test]
    fn every_page_round_trips() {
        for page in pages() {
            roundtrip(&page);
        }
    }

    #[test]
    fn ratios() {
        let zero = roundtrip(&[0u8; PAGE]).unwrap();
        assert!(zero < 32, "a zero page took {zero} bytes");
        let mut rng = Rng(1);
        let mut noise = [0u8; PAGE];
        noise.iter_mut().for_each(|b| *b = rng.next() as u8);
        let mut table = [0u16; TABLE];
        let mut out = [0u8; 2048];
        assert_eq!(compress(&noise, &mut table, &mut out), None, "noise doesn't fit in half a page");
    }

    #[test]
    fn zero_check() {
        let mut p = [0u8; PAGE];
        assert!(is_zero(&p));
        p[PAGE - 1] = 1;
        assert!(!is_zero(&p));
        p[PAGE - 1] = 0;
        p[0] = 0x80;
        assert!(!is_zero(&p));
    }

    #[test]
    fn corrupt_blocks_are_errors() {
        let mut rng = Rng(42);
        let mut page = [0u8; PAGE];
        // Truncations and bit flips of real blocks.
        let mut table = [0u16; TABLE];
        for source in pages().iter().step_by(37) {
            let mut out = [0u8; PAGE + PAGE / 255 + 16];
            let n = compress(source, &mut table, &mut out).unwrap();
            for cut in [0, 1, n / 2, n - 1] {
                let _ = decompress(&out[..cut], &mut page);
            }
            for _ in 0..20 {
                let mut bad = out;
                bad[rng.below(n as u64) as usize] ^= 1 << rng.below(8);
                let _ = decompress(&bad[..n], &mut page);
            }
        }
        // Noise.
        for _ in 0..20000 {
            let n = rng.below(600) as usize;
            let mut block = [0u8; 600];
            block[..n].iter_mut().for_each(|b| *b = rng.next() as u8);
            let _ = decompress(&block[..n], &mut page);
        }
        // Specific failures.
        assert_eq!(decompress(&[], &mut page), Err(Corrupt::Truncated));
        assert_eq!(decompress(&[0x10, 1], &mut page), Err(Corrupt::Length));
        assert_eq!(decompress(&[0x10, 1, 2, 0], &mut page), Err(Corrupt::Offset));
        assert_eq!(decompress(&[0x10, 1, 0, 0], &mut page), Err(Corrupt::Offset));
        assert_eq!(decompress(&[0x00, 1, 0], &mut page), Err(Corrupt::Offset));
    }
}
