//! A served request, through the map, to the disk below: the one path every read and write takes, in the service and
//! in the host tests alike.
//!
//! A request names the file's 512-byte sectors. It must lie wholly inside the file; it is split where the file is,
//! and each piece goes to the disk below as its own request. Before a write sends anything, every piece is checked
//! again with `Map::holds`, so a write that would reach one byte outside the file's clusters sends nothing at all.
use crate::{Map, SECTOR};
use dross_rt::protocol::block::EINVAL;

/// A write's piece outside the file: never expected (the map made it), and never sent.
pub const EOUTSIDE: i64 = -5;

/// The whole disk below, in 512-byte sectors, as the service reaches it through its block client.
pub trait Lower {
    fn read(&mut self, sector: u64, buf: &mut [u8]) -> Result<(), i64>;
    fn write(&mut self, sector: u64, buf: &[u8]) -> Result<(), i64>;
}

/// Each piece of the file's sectors [lba, lba + sectors), as (disk sector, offset into the request, bytes); EINVAL
/// unless the range is inside the file.
fn pieces(map: &Map, lba: u64, bytes: usize) -> Result<impl Iterator<Item = (u64, usize, usize)> + '_, i64> {
    let sector = SECTOR as u64;
    let offset = lba.checked_mul(sector).ok_or(EINVAL)?;
    if !(bytes as u64).is_multiple_of(sector) {
        return Err(EINVAL);
    }
    let mut at = 0usize;
    Ok(map.translate(offset, bytes as u64).ok_or(EINVAL)?.map(move |(disk, length)| {
        let piece = (disk / sector, at, length as usize);
        at += length as usize;
        piece
    }))
}

/// The file's sectors from `lba` into `buf` (whole sectors).
pub fn read_through<L: Lower>(map: &Map, lower: &mut L, lba: u64, buf: &mut [u8]) -> Result<(), i64> {
    for (sector, at, length) in pieces(map, lba, buf.len())? {
        lower.read(sector, &mut buf[at..at + length])?;
    }
    Ok(())
}

/// `buf` (whole sectors) to the file's sectors from `lba`: only ever inside the file's clusters.
pub fn write_through<L: Lower>(map: &Map, lower: &mut L, lba: u64, buf: &[u8]) -> Result<(), i64> {
    let sector = SECTOR as u64;
    if !pieces(map, lba, buf.len())?.all(|(disk, _, length)| map.holds(disk * sector, length as u64)) {
        return Err(EOUTSIDE);
    }
    for (disk, at, length) in pieces(map, lba, buf.len())? {
        lower.write(disk, &buf[at..at + length])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;

    struct Memory(Vec<u8>, Vec<(u64, usize)>);
    impl Lower for Memory {
        fn read(&mut self, sector: u64, buf: &mut [u8]) -> Result<(), i64> {
            let at = sector as usize * SECTOR;
            buf.copy_from_slice(&self.0[at..at + buf.len()]);
            Ok(())
        }
        fn write(&mut self, sector: u64, buf: &[u8]) -> Result<(), i64> {
            let at = sector as usize * SECTOR;
            self.0[at..at + buf.len()].copy_from_slice(buf);
            self.1.push((sector, buf.len()));
            Ok(())
        }
    }

    #[test]
    fn requests_split_where_the_file_does_and_stay_inside_it() {
        // File: 4 KiB at disk byte 8192, then 4 KiB at 40960.
        let map = Map::new([(8192, 4096), (40960, 4096)], 8192, 0..1 << 16).unwrap();
        let mut disk = Memory(vec![0; 1 << 16], Vec::new());
        write_through(&map, &mut disk, 6, &[7u8; 2048]).unwrap();
        assert_eq!(disk.1, [(22, 1024), (80, 1024)]);
        assert!(disk.0[..8192 + 3072].iter().all(|&b| b == 0) && disk.0[8192 + 3072..12288].iter().all(|&b| b == 7));
        assert!(disk.0[40960..40960 + 1024].iter().all(|&b| b == 7) && disk.0[40960 + 1024..].iter().all(|&b| b == 0));
        let mut back = [0u8; 2048];
        read_through(&map, &mut disk, 6, &mut back).unwrap();
        assert_eq!(back, [7u8; 2048]);
        // Past the end, partly past it, not whole sectors, or an lba that overflows: refused, nothing sent.
        disk.1.clear();
        for (lba, len) in [(16, 512), (15, 1024), (0, 100), (u64::MAX / 256, 512)] {
            assert_eq!(write_through(&map, &mut disk, lba, &vec![1; len]), Err(EINVAL));
            assert_eq!(read_through(&map, &mut disk, lba, &mut vec![1; len]), Err(EINVAL));
        }
        assert!(disk.1.is_empty());
        // An empty request is inside any file and sends nothing.
        write_through(&map, &mut disk, 3, &[]).unwrap();
        assert!(disk.1.is_empty());
    }
}
