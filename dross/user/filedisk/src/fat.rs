//! FAT32, read only: enough to find one file by path (long names included), map its cluster chain, and decide whether
//! Windows left the volume so that writing inside those clusters harms nothing else.
//!
//! Layouts follow Microsoft's FAT specification (fatgen103: the BPB, the FAT32 type decided by cluster count alone,
//! FAT[1]'s clean-shutdown and hard-error bits, long-name entries and their checksum) and Windows' fastfat driver for
//! the boot sector's own dirty bit (`CurrentHead`, offset 0x41, bit 0: `FAT_BOOT_SECTOR_DIRTY`), which dosfstools'
//! fsck reads too.
//!
//! The chain must hold exactly the clusters the file's size needs, each a data cluster, none twice, ending in an
//! end-of-chain mark; the FAT's copies must agree on it; and no entry of the whole FAT outside the chain may point into
//! it (a cross-link from another file's chain). A second directory entry that starts inside the chain is not looked
//! for: that would mean reading every directory of the volume.
use crate::{Disk, Map, Partition, Refusal, SECTOR, name, read_bytes, u16_at, u32_at};
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;

const MASK: u32 = 0x0fff_ffff;
const BAD: u32 = 0x0fff_fff7;
const END_OF_CHAIN: u32 = 0x0fff_fff8;
/// FAT[1]: set when the volume was unmounted cleanly, and when no disk error was met.
const CLEAN_SHUTDOWN: u32 = 0x0800_0000;
const NO_HARD_ERROR: u32 = 0x0400_0000;
const ATTR_LONG_NAME: u8 = 0x0f;
const ATTR_VOLUME_ID: u8 = 0x08;
const ATTR_DIRECTORY: u8 = 0x10;
/// A directory holds at most 65536 entries (2 MiB).
const MOST_DIRECTORY: u64 = 65536 * 32;
/// FAT bytes read at once, and kept for the next entries asked for.
const FAT_WINDOW: u64 = 64 * 1024;

#[derive(Debug)]
pub struct Fat {
    /// The partition's first byte and its bytes on the disk.
    pub start: u64,
    pub partition: core::ops::Range<u64>,
    pub cluster: u64,
    /// Where the FATs start (bytes from the partition's start), their count and each one's size in bytes.
    fat_at: u64,
    fats: u32,
    fat_bytes: u64,
    /// The FAT Windows reads: 0, unless mirroring is off.
    active: u32,
    mirrored: bool,
    /// Where cluster 2 starts, bytes from the partition's start; and how many data clusters there are.
    data_at: u64,
    pub clusters: u32,
    root: u32,
    boot_dirty: bool,
    /// The last FAT window read: its copy, its first byte in the FAT, its bytes.
    cache: RefCell<Option<(u32, u64, Vec<u8>)>>,
}

/// A directory entry: what the lookup found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub first_cluster: u32,
    pub size: u32,
    pub attributes: u8,
}

#[derive(Debug)]
pub struct Image {
    pub map: Map,
    /// The file's size in bytes (a copy's map runs on to its last sector's end).
    pub size: u64,
    pub fragments: usize,
}

fn corrupt(what: &'static str) -> Refusal {
    Refusal::Corrupt(what)
}

/// A short name's checksum, which its long-name entries carry.
fn checksum(short: &[u8]) -> u8 {
    short.iter().fold(0u8, |sum, &b| sum.rotate_right(1).wrapping_add(b))
}

/// A short name as `NAME.EXT`.
fn short_name(entry: &[u8]) -> Vec<u8> {
    let mut base = entry[..8].to_vec();
    if base[0] == 0x05 {
        base[0] = 0xe5;
    }
    let trim = |s: &[u8]| s.iter().rposition(|&b| b != b' ').map_or(0, |i| i + 1);
    let mut name = base[..trim(&base)].to_vec();
    let extension = &entry[8..11];
    if trim(extension) > 0 {
        name.push(b'.');
        name.extend_from_slice(&extension[..trim(extension)]);
    }
    name
}

/// The thirteen name characters a long-name entry holds, in order.
fn long_units(entry: &[u8]) -> impl Iterator<Item = u16> + '_ {
    (1..11).step_by(2).chain((14..26).step_by(2)).chain((28..32).step_by(2)).map(move |at| u16_at(entry, at))
}

impl Fat {
    pub fn open<D: Disk>(disk: &mut D, partition: &Partition) -> Result<Fat, Refusal> {
        let start = partition.first * SECTOR as u64;
        let mut boot = [0u8; SECTOR];
        read_bytes(disk, start, &mut boot)?;
        let jump = boot[0] == 0xe9 || (boot[0] == 0xeb && boot[2] == 0x90);
        let sector = u16_at(&boot, 11) as u64;
        let per_cluster = boot[13] as u64;
        let (reserved, fats) = (u16_at(&boot, 14) as u64, boot[16] as u32);
        if !jump || boot[510..512] != [0x55, 0xaa] || !matches!(sector, 512 | 1024 | 2048 | 4096) || !per_cluster.is_power_of_two()
            || reserved == 0 || !(1..=2).contains(&fats)
        {
            return Err(Refusal::NotThisFilesystem);
        }
        // FAT32's: no fixed root directory, no 16-bit sizes, version 0.
        if u16_at(&boot, 17) != 0 || u16_at(&boot, 19) != 0 || u16_at(&boot, 22) != 0 || u16_at(&boot, 42) != 0 {
            return Err(Refusal::NotThisFilesystem);
        }
        if sector != SECTOR as u64 {
            return Err(Refusal::Unsupported("FAT sectors of other than 512 bytes"));
        }
        let cluster = sector * per_cluster;
        if cluster > 65536 {
            return Err(Refusal::Unsupported("FAT clusters of more than 64 KiB"));
        }
        let (total, fat_sectors) = (u32_at(&boot, 32) as u64, u32_at(&boot, 36) as u64);
        let data_sector = reserved + fats as u64 * fat_sectors;
        if fat_sectors == 0 || data_sector >= total {
            return Err(Refusal::NotThisFilesystem);
        }
        let clusters = (total - data_sector) / per_cluster;
        // The specification's rule: the cluster count alone makes a volume FAT32.
        if clusters < 65525 {
            return Err(Refusal::NotThisFilesystem);
        }
        if clusters > (MASK - 16) as u64 || fat_sectors * sector / 4 < clusters + 2 {
            return Err(corrupt("a FAT too small for the volume's clusters"));
        }
        if total > partition.sectors {
            return Err(Refusal::OutsidePartition("the FAT32 volume"));
        }
        let root = u32_at(&boot, 44);
        if root < 2 || root as u64 >= clusters + 2 {
            return Err(corrupt("the root folder's cluster is out of range"));
        }
        let flags = u16_at(&boot, 40);
        let (mirrored, active) = (flags & 0x80 == 0, if flags & 0x80 == 0 { 0 } else { (flags & 0x0f) as u32 });
        if active >= fats {
            return Err(corrupt("the active FAT is one the volume doesn't have"));
        }
        Ok(Fat {
            start,
            partition: partition.bytes(),
            cluster,
            fat_at: reserved * sector,
            fats,
            fat_bytes: fat_sectors * sector,
            active,
            mirrored,
            data_at: data_sector * sector,
            clusters: clusters as u32,
            root,
            boot_dirty: boot[0x41] & 0x01 != 0,
            cache: RefCell::new(None),
        })
    }

    fn in_range(&self, cluster: u32) -> bool {
        cluster >= 2 && (cluster as u64) < self.clusters as u64 + 2
    }

    /// Entries `first..first + out.len()` of FAT copy `copy`, through a window of the FAT kept between calls.
    fn entries<D: Disk>(&self, disk: &mut D, copy: u32, first: u32, out: &mut [u32]) -> Result<(), Refusal> {
        let (mut at, end) = (first as u64 * 4, (first as u64 + out.len() as u64) * 4);
        if end > self.fat_bytes {
            return Err(corrupt("a FAT entry past the FAT"));
        }
        let mut cache = self.cache.borrow_mut();
        let mut i = 0;
        while at < end {
            let held = matches!(&*cache, Some((c, start, bytes)) if *c == copy && *start <= at && at < start + bytes.len() as u64);
            if !held {
                let start = at / FAT_WINDOW * FAT_WINDOW;
                let mut bytes = vec![0u8; (self.fat_bytes - start).min(FAT_WINDOW) as usize];
                read_bytes(disk, self.start + self.fat_at + copy as u64 * self.fat_bytes + start, &mut bytes)?;
                *cache = Some((copy, start, bytes));
            }
            let Some((_, start, bytes)) = &*cache else { unreachable!() };
            while at < end && at < start + bytes.len() as u64 {
                out[i] = u32_at(bytes, (at - start) as usize);
                at += 4;
                i += 1;
            }
        }
        Ok(())
    }

    fn entry<D: Disk>(&self, disk: &mut D, cluster: u32) -> Result<u32, Refusal> {
        let mut one = [0u32];
        self.entries(disk, self.active, cluster, &mut one)?;
        Ok(one[0])
    }

    /// The chain from `first`, for reading a folder: every cluster in range, ending in an end-of-chain mark, at most
    /// `most` long.
    fn chain<D: Disk>(&self, disk: &mut D, first: u32, most: u64) -> Result<Vec<u32>, Refusal> {
        let mut chain = Vec::new();
        let mut cluster = first;
        loop {
            if !self.in_range(cluster) {
                return Err(Refusal::BadChain { cluster: chain.last().copied().unwrap_or(0), value: cluster });
            }
            chain.push(cluster);
            if chain.len() as u64 > most {
                return Err(corrupt("a folder longer than FAT allows, or a chain that loops"));
            }
            let next = self.entry(disk, cluster)? & MASK;
            if next >= END_OF_CHAIN {
                return Ok(chain);
            }
            cluster = next;
        }
    }

    fn cluster_at(&self, cluster: u32) -> u64 {
        self.start + self.data_at + (cluster as u64 - 2) * self.cluster
    }

    /// The entries of the folder starting at `first` named `want`, without case: by long name or by short name.
    fn search<D: Disk>(&self, disk: &mut D, first: u32, want: &str) -> Result<Vec<Entry>, Refusal> {
        let chain = self.chain(disk, first, MOST_DIRECTORY / self.cluster + 1)?;
        let mut hits: Vec<Entry> = Vec::new();
        let mut block = vec![0u8; self.cluster as usize];
        // The long name being gathered: its units (in reverse entry order), the next ordinal expected, its checksum.
        let mut long: Option<(Vec<Vec<u16>>, u8, u8)> = None;
        for cluster in chain {
            read_bytes(disk, self.cluster_at(cluster), &mut block)?;
            for entry in block.as_chunks::<32>().0 {
                match entry[0] {
                    0x00 => return Ok(hits),
                    0xe5 => {
                        long = None;
                        continue;
                    }
                    _ => {}
                }
                if entry[11] & 0x3f == ATTR_LONG_NAME {
                    let ordinal = entry[0] & 0x3f;
                    long = match long.take() {
                        _ if entry[0] & 0x40 != 0 && ordinal > 0 => Some((vec![long_units(entry).collect()], ordinal - 1, entry[13])),
                        Some((mut parts, next, sum)) if ordinal == next && ordinal > 0 && entry[13] == sum => {
                            parts.push(long_units(entry).collect());
                            Some((parts, next - 1, sum))
                        }
                        _ => None,
                    };
                    continue;
                }
                let gathered = long.take();
                if entry[11] & ATTR_VOLUME_ID != 0 {
                    continue;
                }
                let short = short_name(entry);
                if short == b"." || short == b".." {
                    continue;
                }
                let long_name: Option<Vec<u16>> = gathered.filter(|(_, next, sum)| *next == 0 && *sum == checksum(&entry[..11])).map(|(parts, ..)| {
                    parts.into_iter().rev().flatten().take_while(|&u| u != 0).collect()
                });
                let found = long_name.is_some_and(|units| name::matches_utf16(want, units)) || name::matches_bytes(want, &short);
                if found {
                    let first = (u16_at(entry, 20) as u32) << 16 | u16_at(entry, 26) as u32;
                    hits.push(Entry { first_cluster: first, size: u32_at(entry, 28), attributes: entry[11] });
                }
            }
        }
        Ok(hits)
    }

    /// The entry of the file at `path`, if there is one. Refuses a path through a file, or one that names a folder.
    pub fn lookup<D: Disk>(&self, disk: &mut D, path: &[&str]) -> Result<Option<Entry>, Refusal> {
        let mut dir = self.root;
        for (i, want) in path.iter().enumerate() {
            let entry = match self.search(disk, dir, want)?[..] {
                [] => return Ok(None),
                [one] => one,
                _ => return Err(Refusal::AmbiguousName),
            };
            let directory = entry.attributes & ATTR_DIRECTORY != 0;
            if i + 1 == path.len() {
                if directory {
                    return Err(Refusal::NotAFile);
                }
                return Ok(Some(entry));
            }
            if !directory {
                return Err(Refusal::NotADirectory);
            }
            dir = entry.first_cluster;
        }
        Ok(None)
    }

    /// Whether Windows left the volume clean: FAT[1]'s clean-shutdown and no-error bits, and the boot sector's dirty bit.
    pub fn check<D: Disk>(&self, disk: &mut D) -> Result<(), Refusal> {
        let state = self.entry(disk, 1)?;
        if state & CLEAN_SHUTDOWN == 0 || self.boot_dirty {
            return Err(Refusal::FatDirty);
        }
        if state & NO_HARD_ERROR == 0 {
            return Err(Refusal::FatErrors);
        }
        Ok(())
    }

    /// The file `entry` names, checked as an image filedisk may write inside, and its map.
    pub fn image<D: Disk>(&self, disk: &mut D, entry: &Entry) -> Result<Image, Refusal> {
        self.file_map(disk, entry, false)
    }

    /// As `image`, or with `copy` for a file only read and copied whole: then any size up to `COPY_LIMIT`.
    pub fn file_map<D: Disk>(&self, disk: &mut D, entry: &Entry, copy: bool) -> Result<Image, Refusal> {
        if entry.attributes & ATTR_DIRECTORY != 0 {
            return Err(Refusal::NotAFile);
        }
        let size = entry.size as u64;
        if copy && (size == 0 || size > crate::COPY_LIMIT) {
            return Err(Refusal::CopySize { size, limit: crate::COPY_LIMIT });
        }
        if !copy && (size == 0 || !size.is_multiple_of(crate::IMAGE_BLOCK)) {
            return Err(Refusal::NotWholeBlocks { size });
        }
        let needed = size.div_ceil(self.cluster);
        // The chain, walked no further than the size needs and one more.
        let mut chain: Vec<u32> = Vec::new();
        let mut cluster = entry.first_cluster;
        loop {
            if !self.in_range(cluster) {
                return Err(Refusal::BadChain { cluster: chain.last().copied().unwrap_or(0), value: cluster });
            }
            chain.push(cluster);
            if chain.len() as u64 > needed {
                return Err(Refusal::ChainLength { clusters: chain.len() as u64, needed });
            }
            let next = self.entry(disk, cluster)? & MASK;
            if next >= END_OF_CHAIN {
                break;
            }
            if next == BAD || next == 0 || !self.in_range(next) {
                return Err(Refusal::BadChain { cluster, value: next });
            }
            cluster = next;
        }
        if (chain.len() as u64) < needed {
            return Err(Refusal::ChainLength { clusters: chain.len() as u64, needed });
        }
        // Each cluster once, with the one before it in the chain (none for the first).
        let mut members: Vec<(u32, Option<u32>)> = chain.iter().enumerate().map(|(i, &c)| (c, i.checked_sub(1).map(|p| chain[p]))).collect();
        members.sort_unstable();
        if let Some(pair) = members.windows(2).find(|pair| pair[0].0 == pair[1].0) {
            return Err(Refusal::CrossLinked { cluster: pair[0].0 });
        }
        self.check_copies(disk, &chain)?;
        self.check_links(disk, &members)?;
        let pieces = chain.iter().map(|&c| (self.cluster_at(c), self.cluster));
        let volume = self.start + self.data_at..self.cluster_at(self.clusters + 2);
        let inside = volume.start.max(self.partition.start)..volume.end.min(self.partition.end);
        let fragments = 1 + chain.windows(2).filter(|pair| pair[1] != pair[0] + 1).count();
        let map = if copy { Map::copy(pieces, size, inside)? } else { Map::new(pieces, size, inside)? };
        Ok(Image { map, size, fragments })
    }

    /// With mirroring on, every copy of the FAT says the same of the chain.
    fn check_copies<D: Disk>(&self, disk: &mut D, chain: &[u32]) -> Result<(), Refusal> {
        if !self.mirrored {
            return Ok(());
        }
        for &cluster in chain {
            let mut first = [0u32];
            self.entries(disk, 0, cluster, &mut first)?;
            for copy in 1..self.fats {
                let mut other = [0u32];
                self.entries(disk, copy, cluster, &mut other)?;
                if other[0] & MASK != first[0] & MASK {
                    return Err(Refusal::FatCopiesDiffer { cluster });
                }
            }
        }
        Ok(())
    }

    /// No FAT entry points into the chain but the one before each cluster in it.
    fn check_links<D: Disk>(&self, disk: &mut D, members: &[(u32, Option<u32>)]) -> Result<(), Refusal> {
        let mut entries = vec![0u32; 16384];
        let end = self.clusters + 2;
        let mut first = 2u32;
        while first < end {
            let count = (end - first).min(entries.len() as u32);
            self.entries(disk, self.active, first, &mut entries[..count as usize])?;
            for (i, &value) in entries[..count as usize].iter().enumerate() {
                let (from, to) = (first + i as u32, value & MASK);
                if !self.in_range(to) {
                    continue;
                }
                if let Ok(at) = members.binary_search_by_key(&to, |m| m.0)
                    && members[at].1 != Some(from)
                {
                    return Err(Refusal::CrossLinked { cluster: to });
                }
            }
            first += count;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn short_names_and_their_checksum_are_the_specifications() {
        assert_eq!(short_name(b"DATA    IMG\x20"), b"DATA.IMG");
        assert_eq!(short_name(b"README     \x20"), b"README");
        assert_eq!(short_name(b"\x05BC     TXT\x20"), b"\xe5BC.TXT");
        // fatgen103's ChkSum over "README  TXT".
        let mut sum = 0u8;
        for &b in b"README  TXT" {
            sum = (if sum & 1 != 0 { 0x80u8 } else { 0 }).wrapping_add(sum >> 1).wrapping_add(b);
        }
        assert_eq!(checksum(b"README  TXT"), sum);
    }
}
