//! A file's bytes as ranges of the disk, and the translation of a block request through them.
//!
//! A `Map` is made once per run from what the filesystem says, and checked as it is made: the ranges cover the file
//! from its first byte to its last with nothing missing, each lies inside the partition, no two share a byte, and all
//! are whole sectors. `translate` splits a request into pieces that each lie inside one range, and `holds` is the
//! check the service makes again on every piece before it writes: a write the map doesn't hold is never sent.
use crate::{COPY_LIMIT, IMAGE_BLOCK, Refusal, SECTOR};
use alloc::vec::Vec;

/// `length` bytes of the file from byte `file`, at byte `disk` of the disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Extent {
    pub file: u64,
    pub disk: u64,
    pub length: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Map {
    /// In file order, covering [0, size) exactly.
    extents: Vec<Extent>,
    /// The same ranges in disk order, as (start, end), for `holds`.
    by_disk: Vec<(u64, u64)>,
    size: u64,
}

impl Map {
    /// The map of a file of `size` bytes kept in `pieces`, (disk byte, length) in file order, which may cover more than
    /// `size` (a last cluster not wholly used): the map stops at `size`. Every byte of every piece must lie in `inside`
    /// (the partition, as disk bytes).
    pub fn new<I: IntoIterator<Item = (u64, u64)>>(pieces: I, size: u64, inside: core::ops::Range<u64>) -> Result<Map, Refusal> {
        if size == 0 || !size.is_multiple_of(IMAGE_BLOCK) {
            return Err(Refusal::NotWholeBlocks { size });
        }
        Self::covering(pieces, size, inside)
    }

    /// The map of a file to copy (a `copyN`): any size from 1 to `COPY_LIMIT`, mapped to the end of its last sector (what
    /// follows the file there is the cluster's, and the copy stops at the file's size).
    pub fn copy<I: IntoIterator<Item = (u64, u64)>>(pieces: I, size: u64, inside: core::ops::Range<u64>) -> Result<Map, Refusal> {
        if size == 0 || size > COPY_LIMIT {
            return Err(Refusal::CopySize { size, limit: COPY_LIMIT });
        }
        Self::covering(pieces, size.next_multiple_of(SECTOR as u64), inside)
    }

    fn covering<I: IntoIterator<Item = (u64, u64)>>(pieces: I, size: u64, inside: core::ops::Range<u64>) -> Result<Map, Refusal> {
        let sector = SECTOR as u64;
        let mut extents: Vec<Extent> = Vec::new();
        let mut file = 0u64;
        for (disk, length) in pieces {
            if file >= size {
                break;
            }
            if length == 0 || !length.is_multiple_of(sector) || !disk.is_multiple_of(sector) {
                return Err(Refusal::Corrupt("a range of the file is not whole sectors"));
            }
            let end = disk.checked_add(length).ok_or(Refusal::OutsidePartition("the file"))?;
            if disk < inside.start || end > inside.end {
                return Err(Refusal::OutsidePartition("the file"));
            }
            let length = length.min(size - file);
            match extents.last_mut() {
                Some(last) if last.disk + last.length == disk => last.length += length,
                _ => extents.push(Extent { file, disk, length }),
            }
            file += length;
        }
        if file != size {
            return Err(Refusal::Corrupt("the file's ranges end before its size"));
        }
        let mut by_disk: Vec<(u64, u64)> = extents.iter().map(|e| (e.disk, e.disk + e.length)).collect();
        by_disk.sort_unstable();
        if by_disk.windows(2).any(|pair| pair[0].1 > pair[1].0) {
            return Err(Refusal::Overlap("each other (one cluster holds two parts of the file)"));
        }
        Ok(Map { extents, by_disk, size })
    }
    pub fn size(&self) -> u64 {
        self.size
    }
    pub fn extents(&self) -> &[Extent] {
        &self.extents
    }
    /// The pieces of the file's bytes [offset, offset + length), in order, as (disk byte, length): None unless the range
    /// is inside the file.
    pub fn translate(&self, offset: u64, length: u64) -> Option<Pieces<'_>> {
        let end = offset.checked_add(length)?;
        if end > self.size {
            return None;
        }
        // The extent holding `offset`: the last that starts at or before it.
        let index = self.extents.partition_point(|e| e.file <= offset).checked_sub(1)?;
        Some(Pieces { map: self, index, offset, end })
    }
    /// Whether every byte of the disk's [disk, disk + length) is the file's: the check before every write.
    pub fn holds(&self, disk: u64, length: u64) -> bool {
        let Some(end) = disk.checked_add(length) else { return false };
        let index = self.by_disk.partition_point(|&(start, _)| start <= disk);
        length > 0 && index > 0 && end <= self.by_disk[index - 1].1
    }
    /// Whether any byte of the disk is in both maps: two files served by one run must not share a cluster, or one
    /// client's writes would land in the other's file.
    pub fn overlaps(&self, other: &Map) -> bool {
        let (mut a, mut b) = (self.by_disk.iter().peekable(), other.by_disk.iter().peekable());
        while let (Some(&&(a_start, a_end)), Some(&&(b_start, b_end))) = (a.peek(), b.peek()) {
            if a_start < b_end && b_start < a_end {
                return true;
            }
            if a_end <= b_end { a.next(); } else { b.next(); }
        }
        false
    }
}

/// `Map::translate`'s pieces.
pub struct Pieces<'a> {
    map: &'a Map,
    index: usize,
    offset: u64,
    end: u64,
}

impl Iterator for Pieces<'_> {
    type Item = (u64, u64);
    fn next(&mut self) -> Option<(u64, u64)> {
        if self.offset >= self.end {
            return None;
        }
        let extent = self.map.extents.get(self.index)?;
        let into = self.offset - extent.file;
        let length = (extent.length - into).min(self.end - self.offset);
        self.offset += length;
        self.index += 1;
        Some((extent.disk + into, length))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn neighbours_on_disk_join_and_the_map_stops_at_the_size() {
        let map = Map::new([(8192, 4096), (12288, 4096), (40960, 8192)], 12288, 0..1 << 20).unwrap();
        assert_eq!(map.extents(), [Extent { file: 0, disk: 8192, length: 8192 }, Extent { file: 8192, disk: 40960, length: 4096 }]);
        assert!(map.holds(8192, 8192) && map.holds(40960, 4096) && map.holds(9216, 512));
        assert!(!map.holds(40960 + 4096, 512), "past the size, in the last cluster");
        assert!(!map.holds(8192 - 512, 1024) && !map.holds(12288, 8192) && !map.holds(0, 512) && !map.holds(8192, 0));
        assert!(!map.holds(u64::MAX - 100, 512));
    }

    #[test]
    fn a_request_splits_where_the_file_does() {
        let map = Map::new([(1 << 20, 4096), (512 * 1024, 8192), (2 << 20, 4096)], 16384, 0..4 << 20).unwrap();
        let pieces: Vec<_> = map.translate(2048, 12288).unwrap().collect();
        assert_eq!(pieces, [((1 << 20) + 2048, 2048), (512 * 1024, 8192), (2 << 20, 2048)]);
        assert_eq!(map.translate(4096, 8192).unwrap().collect::<Vec<_>>(), [(512 * 1024, 8192)]);
        assert_eq!(map.translate(16384 - 512, 512).unwrap().collect::<Vec<_>>(), [((2 << 20) + 3584, 512)]);
        assert!(map.translate(16384 - 512, 1024).is_none() && map.translate(u64::MAX, 2).is_none());
        for (offset, length) in [(0, 16384), (512, 512), (4096, 4096), (3584, 1024)] {
            let pieces: Vec<_> = map.translate(offset, length).unwrap().collect();
            assert_eq!(pieces.iter().map(|p| p.1).sum::<u64>(), length);
            assert!(pieces.iter().all(|&(disk, length)| map.holds(disk, length)));
        }
    }

    #[test]
    fn two_files_overlap_only_if_a_byte_is_in_both() {
        let inside = 0..1 << 20;
        let data = Map::new([(8192, 4096), (40960, 8192)], 12288, inside.clone()).unwrap();
        let between = Map::new([(12288, 28672)], 28672, inside.clone()).unwrap();
        let after = Map::new([(49152, 4096), (4096, 4096)], 8192, inside.clone()).unwrap();
        assert!(!data.overlaps(&between) && !between.overlaps(&data), "touching ends share no byte");
        assert!(!data.overlaps(&after) && !after.overlaps(&data));
        assert!(data.overlaps(&data));
        let tail = Map::new([(45056, 4096)], 4096, inside.clone()).unwrap();
        assert!(data.overlaps(&tail) && tail.overlaps(&data), "inside the second piece");
        let across = Map::new([(36864, 8192)], 8192, inside.clone()).unwrap();
        assert!(data.overlaps(&across) && across.overlaps(&between), "across a boundary");
        let last_sector = Map::new([(0, 4096), (12288 - 512, 4096)], 8192, inside).unwrap();
        assert!(data.overlaps(&last_sector), "one sector in common");
    }

    #[test]
    fn what_cannot_be_a_file_is_refused() {
        let inside = 4096..1 << 20;
        assert_eq!(Map::new([(8192, 4096)], 4097, inside.clone()), Err(Refusal::NotWholeBlocks { size: 4097 }));
        assert_eq!(Map::new([(8192, 4096)], 0, inside.clone()), Err(Refusal::NotWholeBlocks { size: 0 }));
        let copy = Map::copy([(8192, 4096)], 1000, inside.clone()).unwrap();
        assert_eq!(copy.size(), 1024, "a copy is mapped to its last sector's end");
        assert_eq!(Map::copy([(8192, 4096)], 0, inside.clone()), Err(Refusal::CopySize { size: 0, limit: COPY_LIMIT }));
        assert_eq!(Map::copy([(8192, 4096)], 4097, inside.clone()), Err(Refusal::Corrupt("the file's ranges end before its size")));
        assert!(matches!(Map::new([(8192, 4096)], 8192, inside.clone()), Err(Refusal::Corrupt(_))), "short");
        assert!(matches!(Map::new([(0, 4096)], 4096, inside.clone()), Err(Refusal::OutsidePartition(_))));
        assert!(matches!(Map::new([((1 << 20) - 2048, 4096)], 4096, inside.clone()), Err(Refusal::OutsidePartition(_))));
        assert!(matches!(Map::new([(u64::MAX - 511, 4096)], 4096, inside.clone()), Err(Refusal::OutsidePartition(_))));
        assert!(matches!(Map::new([(8192, 4096), (10240, 4096)], 8192, inside.clone()), Err(Refusal::Overlap(_))));
        assert!(matches!(Map::new([(8192, 4096), (8192, 4096)], 8192, inside.clone()), Err(Refusal::Overlap(_))));
        assert!(matches!(Map::new([(8200, 4096)], 4096, inside.clone()), Err(Refusal::Corrupt(_))));
        assert!(matches!(Map::new(vec![(8192, 0), (8192, 4096)], 4096, inside), Err(Refusal::Corrupt(_))));
    }
}
