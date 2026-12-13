//! Measurement branch only. Verify a uniquely marked disposable NTFS file before
//! publishing any desktop volume. Never write the guard pages or a volume itself.
use crate::{
    Map, SECTOR,
    io::{Lower, read_through, write_through},
};
use alloc::vec;
const PAGE: usize = 4096;
const CHUNK: usize = 128 * 1024;
const HEAD: &[u8] = b"VAIO-DMA-47ca5ad1-e2d5-4987-92d5-508fc353853a:head";
const TAIL: &[u8] = b"VAIO-DMA-47ca5ad1-e2d5-4987-92d5-508fc353853a:tail";
const BAD: i64 = -22;
pub trait Device: Lower {
    fn sync(&mut self) -> Result<(), i64>;
    fn clock(&self) -> u64;
}
fn guard(d: &mut impl Device, m: &Map) -> Result<(), i64> {
    for (at, s) in [(0, HEAD), (m.size() - PAGE as u64, TAIL)] {
        let mut buf = [0; PAGE];
        read_through(m, d, at / SECTOR as u64, &mut buf)?;
        if !buf.starts_with(s) || buf[s.len()..].iter().any(|&b| b != 0) {
            return Err(BAD);
        }
    }
    Ok(())
}
// Different data at every word, even for chunks split across extents.
fn fill(dst: &mut [u8], start: usize) {
    for (i, b) in dst.chunks_exact_mut(4).enumerate() {
        let w = (start / 4 + i) as u32;
        b.copy_from_slice(&(w.wrapping_mul(0x9e3779b1) ^ 0x8c3167fd).to_le_bytes());
    }
}
pub const SIZES: [usize; 2] = [32 << 20, 64 << 20];
pub fn check(d: &mut impl Device, m: &Map, sizes: [usize; 2]) -> Result<[(u64, u64); 2], i64> {
    if m.size() != (2 * PAGE + sizes[0] + sizes[1]) as u64
        || sizes.iter().any(|s| *s == 0 || s % CHUNK != 0)
    {
        return Err(BAD);
    }
    guard(d, m)?;
    let mut io = vec![0; CHUNK];
    let mut pattern = vec![0; CHUNK];
    let sector = |i: usize| ((PAGE + i) / SECTOR) as u64;
    // Blank on first boot. Subsequent starts only accept the entire previous result,
    // not an interrupted write, a changed guard, or an unrelated file of matching size.
    let mut blank = None;
    for off in (0..sizes[0] + sizes[1]).step_by(CHUNK) {
        read_through(m, d, sector(off), &mut io)?;
        let zero = io.iter().all(|b| *b == 0);
        if *blank.get_or_insert(zero) != zero {
            return Err(BAD);
        }
        if !zero {
            fill(&mut pattern, off);
            if io != pattern {
                return Err(BAD);
            }
        }
    }
    let mut times = [(0, 0); 2];
    let mut base = 0;
    for (n, size) in sizes.into_iter().enumerate() {
        let start = d.clock();
        for off in (base..base + size).step_by(CHUNK) {
            fill(&mut pattern, off);
            write_through(m, d, sector(off), &pattern)?;
        }
        d.sync()?;
        let written = d.clock();
        for off in (base..base + size).step_by(CHUNK) {
            read_through(m, d, sector(off), &mut io)?;
            fill(&mut pattern, off);
            if pattern != io {
                return Err(-5);
            }
        }
        times[n] = (written - start, d.clock() - written);
        guard(d, m)?;
        base += size;
    }
    Ok(times)
}
#[cfg(test)]
mod tests {
    use super::*;
    struct Ram {
        bytes: alloc::vec::Vec<u8>,
        writes: usize,
        bad: bool,
    }
    impl Device for Ram {
        fn sync(&mut self) -> Result<(), i64> {
            Ok(())
        }
        fn clock(&self) -> u64 {
            0
        }
    }
    impl Lower for Ram {
        fn read(&mut self, s: u64, d: &mut [u8]) -> Result<(), i64> {
            let a = s as usize * SECTOR;
            d.copy_from_slice(&self.bytes[a..a + d.len()]);
            Ok(())
        }
        fn write(&mut self, s: u64, d: &[u8]) -> Result<(), i64> {
            let a = s as usize * SECTOR;
            self.bytes[a..a + d.len()].copy_from_slice(d);
            self.writes += 1;
            if self.bad {
                self.bytes[a] ^= 1
            }
            Ok(())
        }
    }
    fn disk() -> (Ram, Map) {
        let mut bytes = vec![0; CHUNK * 2 + 6 * PAGE];
        let n = bytes.len();
        bytes[PAGE..PAGE + HEAD.len()].copy_from_slice(HEAD);
        bytes[n - 2 * PAGE..n - 2 * PAGE + TAIL.len()].copy_from_slice(TAIL);
        bytes[CHUNK..CHUNK + 2 * PAGE].fill(19);
        let m = Map::new(
            [
                (PAGE as u64, (CHUNK - PAGE) as u64),
                ((CHUNK + 2 * PAGE) as u64, (CHUNK + 3 * PAGE) as u64),
            ],
            (2 * CHUNK + 2 * PAGE) as u64,
            0..n as u64,
        )
        .unwrap();
        (
            Ram {
                bytes,
                writes: 0,
                bad: false,
            },
            m,
        )
    }
    #[test]
    fn split_and_restart() {
        let (mut d, m) = disk();
        let before = d.bytes.clone();
        for _ in 0..2 {
            check(&mut d, &m, [CHUNK; 2]).unwrap();
        }
        for (i, &x) in before.iter().enumerate() {
            if !(2 * PAGE..before.len() - 2 * PAGE).contains(&i)
                || (CHUNK..CHUNK + 2 * PAGE).contains(&i)
            {
                assert_eq!(x, d.bytes[i]);
            }
        }
    }
    #[test]
    fn refuse_content_and_mismatch() {
        for a in [PAGE, CHUNK * 2 + 4 * PAGE, CHUNK * 2 + 3 * PAGE] {
            let (mut d, m) = disk();
            d.bytes[a] ^= 1;
            assert!(check(&mut d, &m, [CHUNK; 2]).is_err());
            assert_eq!(d.writes, 0);
        }
        let (mut d, m) = disk();
        d.bad = true;
        assert!(check(&mut d, &m, [CHUNK; 2]).is_err());
        assert_eq!(d.writes, 2);
    }
}
