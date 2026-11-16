//! A read-only consistency walk of an ext4 filesystem, for a disk check that needs no host (fsd's `%check=1`). It
//! reads the device and nothing else: it never writes, and it runs before the filesystem is mounted.
//!
//! What it checks:
//! - the superblock (magic, sizes, features it understands) and every group descriptor (bitmaps and inode table
//!   inside the filesystem, free counts against the bitmaps);
//! - every in-use inode's blocks, through extent trees or the old block map, against the block bitmaps: a block in
//!   use but marked free, a block marked used that nothing uses, a block two owners claim, a block outside the
//!   filesystem;
//! - inodes against the inode bitmaps: one in use but marked free, or marked used and never referenced;
//! - the directory tree from the root: every entry's inode in range and in use, its file type, `.` and `..`, and each
//!   inode's link count against the entries naming it.
//! Checksums (metadata_csum) are not verified. Problems are counted all the same; the first few are kept in words.
#![no_std]
extern crate alloc;
#[cfg(test)]
extern crate std;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// The device, addressed in bytes from the filesystem's first byte.
pub trait Device {
    fn read(&mut self, at: u64, buf: &mut [u8]) -> Result<(), i64>;
}

/// What the walk found.
#[derive(Debug, Default)]
pub struct Report {
    pub block_size: u64,
    pub blocks: u64,
    pub groups: u64,
    pub inodes_used: u64,
    pub directories: u64,
    pub files: u64,
    /// Blocks the walk found in use, metadata included.
    pub blocks_used: u64,
    /// The superblock's own count of free blocks, and the bitmaps'.
    pub free_superblock: u64,
    pub free_bitmaps: u64,
    /// Every problem counted; `problems` holds the first `MAX_WORDS` in words.
    pub count: u64,
    pub problems: Vec<String>,
    /// The journal needs replaying (needs_recovery): the bitmaps may lag the journal, so mismatches are expected.
    pub needs_recovery: bool,
}

impl Report {
    fn problem(&mut self, text: String) {
        self.count += 1;
        if self.problems.len() < MAX_WORDS {
            self.problems.push(text);
        }
    }
    pub fn clean(&self) -> bool {
        self.count == 0
    }
}

const MAX_WORDS: usize = 24;
const MAGIC: u16 = 0xef53;
const EXTENT_MAGIC: u16 = 0xf30a;
const EXTENTS_FL: u32 = 0x80000;
const INLINE_DATA_FL: u32 = 0x1000_0000;
// incompat
const FILETYPE: u32 = 0x2;
const RECOVER: u32 = 0x4;
const META_BG: u32 = 0x10;
const EXTENTS: u32 = 0x40;
const BIT64: u32 = 0x80;
const FLEX_BG: u32 = 0x200;
/// The checksum seed lives in the superblock: nothing for this walk to read differently.
const CSUM_SEED: u32 = 0x2000;
const KNOWN_INCOMPAT: u32 = FILETYPE | RECOVER | EXTENTS | BIT64 | FLEX_BG | CSUM_SEED;
// ro_compat
const SPARSE_SUPER: u32 = 0x1;
const HUGE_FILE: u32 = 0x8;
const GDT_CSUM: u32 = 0x10;
const DIR_NLINK: u32 = 0x20;
const METADATA_CSUM: u32 = 0x400;
// group flags
const INODE_UNINIT: u16 = 0x1;
const BLOCK_UNINIT: u16 = 0x2;

const S_IFMT: u16 = 0o170000;
const S_IFDIR: u16 = 0o040000;
const S_IFREG: u16 = 0o100000;
const S_IFLNK: u16 = 0o120000;
const S_IFCHR: u16 = 0o020000;
const S_IFBLK: u16 = 0o060000;
const S_IFIFO: u16 = 0o010000;
const S_IFSOCK: u16 = 0o140000;

fn le16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}
fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

struct Group {
    block_bitmap: u64,
    inode_bitmap: u64,
    inode_table: u64,
    free_blocks: u64,
    free_inodes: u64,
    flags: u16,
    itable_unused: u64,
}

struct Inode {
    mode: u16,
    links: u16,
    size: u64,
    flags: u32,
    block: [u8; 60],
    file_acl: u64,
}

struct Fs<'a, D: Device> {
    dev: &'a mut D,
    block: u64,
    blocks: u64,
    first_data: u64,
    inodes_per_group: u64,
    inode_size: u64,
    groups: Vec<Group>,
    /// Blocks the walk found in use, one bit each.
    used: Vec<u64>,
    report: Report,
}

impl<D: Device> Fs<'_, D> {
    fn read_block(&mut self, n: u64) -> Option<Vec<u8>> {
        let mut buf = vec![0u8; self.block as usize];
        match self.dev.read(n * self.block, &mut buf) {
            Ok(()) => Some(buf),
            Err(e) => {
                self.report.problem(format!("read of block {n} failed ({e})"));
                None
            }
        }
    }
    /// Marks `n` used by `owner`, saying so if it is outside the filesystem or already claimed.
    fn claim(&mut self, n: u64, owner: &str) {
        if n >= self.blocks || n < self.first_data {
            self.report.problem(format!("{owner} claims block {n}, outside the filesystem"));
            return;
        }
        let (word, bit) = ((n / 64) as usize, n % 64);
        if self.used[word] & 1 << bit != 0 {
            self.report.problem(format!("block {n} claimed twice (again by {owner})"));
        }
        self.used[word] |= 1 << bit;
    }
    fn inode(&mut self, ino: u64) -> Option<Inode> {
        let group = ((ino - 1) / self.inodes_per_group) as usize;
        let index = (ino - 1) % self.inodes_per_group;
        let at = self.groups.get(group)?.inode_table * self.block + index * self.inode_size;
        let mut b = vec![0u8; self.inode_size.min(256) as usize];
        if let Err(e) = self.dev.read(at, &mut b) {
            self.report.problem(format!("read of inode {ino} failed ({e})"));
            return None;
        }
        let size = le32(&b, 4) as u64 | (le32(&b, 108) as u64) << 32;
        let mut block = [0u8; 60];
        block.copy_from_slice(&b[40..100]);
        Some(Inode { mode: le16(&b, 0), links: le16(&b, 26), size, flags: le32(&b, 32), block,
                     file_acl: le32(&b, 104) as u64 | (le16(&b, 118) as u64) << 32 })
    }
    /// Every block an inode uses, data and index alike, claimed; and its data blocks in logical order (for
    /// directories), as (logical, physical, count).
    fn blocks_of(&mut self, ino: u64, inode: &Inode, extents_out: &mut Vec<(u64, u64, u64)>) {
        let owner = format!("inode {ino}");
        if inode.file_acl != 0 {
            self.claim(inode.file_acl, &owner);
        }
        if inode.flags & INLINE_DATA_FL != 0 {
            return;
        }
        let kind = inode.mode & S_IFMT;
        // A fast symlink keeps its target in i_block.
        if kind == S_IFLNK && inode.size < 60 && inode.flags & EXTENTS_FL == 0 {
            return;
        }
        if matches!(kind, S_IFCHR | S_IFBLK | S_IFIFO | S_IFSOCK) {
            return;
        }
        if inode.flags & EXTENTS_FL != 0 {
            let node = inode.block.to_vec();
            self.extent_node(ino, &node, 0, extents_out, &owner);
        } else {
            for i in 0..12 {
                let n = le32(&inode.block, i * 4) as u64;
                if n != 0 {
                    self.claim(n, &owner);
                    extents_out.push((i as u64, n, 1));
                }
            }
            let per = self.block / 4;
            let mut logical = 12;
            for (slot, depth) in [(12usize, 1u32), (13, 2), (14, 3)] {
                let n = le32(&inode.block, slot * 4) as u64;
                let span = per.pow(depth);
                if n != 0 {
                    self.indirect(n, depth, logical, extents_out, &owner);
                }
                logical += span;
            }
        }
    }
    fn indirect(&mut self, n: u64, depth: u32, logical: u64, out: &mut Vec<(u64, u64, u64)>, owner: &str) {
        self.claim(n, owner);
        let Some(b) = self.read_block(n) else { return };
        let per = self.block / 4;
        for i in 0..per {
            let child = le32(&b, (i * 4) as usize) as u64;
            if child == 0 {
                continue;
            }
            if depth == 1 {
                self.claim(child, owner);
                out.push((logical + i, child, 1));
            } else {
                self.indirect(child, depth - 1, logical + i * per.pow(depth - 1), out, owner);
            }
        }
    }
    fn extent_node(&mut self, ino: u64, node: &[u8], level: u32, out: &mut Vec<(u64, u64, u64)>, owner: &str) {
        if le16(node, 0) != EXTENT_MAGIC {
            self.report.problem(format!("inode {ino}: extent node without its magic"));
            return;
        }
        let (entries, depth) = (le16(node, 2) as usize, le16(node, 6));
        if level > 5 || 12 + entries * 12 > node.len() {
            self.report.problem(format!("inode {ino}: extent node with {entries} entries at depth {depth}"));
            return;
        }
        for e in 0..entries {
            let at = 12 + e * 12;
            if depth == 0 {
                let logical = le32(node, at) as u64;
                let mut len = le16(node, at + 4) as u64;
                if len > 32768 {
                    // An uninitialised extent: allocated, reads as zeros.
                    len -= 32768;
                }
                let start = (le16(node, at + 6) as u64) << 32 | le32(node, at + 8) as u64;
                for n in start..start + len {
                    self.claim(n, owner);
                }
                out.push((logical, start, len));
            } else {
                let child = (le16(node, at + 8) as u64) << 32 | le32(node, at + 4) as u64;
                self.claim(child, owner);
                if let Some(b) = self.read_block(child) {
                    self.extent_node(ino, &b, level + 1, out, owner);
                }
            }
        }
    }
}

/// The groups holding a superblock backup: 0, and with sparse_super 1 and the powers of 3, 5 and 7.
fn has_backup(group: u64, sparse: bool) -> bool {
    if group <= 1 || !sparse {
        return true;
    }
    for base in [3u64, 5, 7] {
        let mut p = base;
        while p < group {
            p *= base;
        }
        if p == group {
            return true;
        }
    }
    false
}

/// Walks the filesystem on `dev`. Never writes.
pub fn check<D: Device>(dev: &mut D) -> Report {
    let mut report = Report::default();
    let mut sb = [0u8; 1024];
    if let Err(e) = dev.read(1024, &mut sb) {
        report.problem(format!("superblock read failed ({e})"));
        return report;
    }
    if le16(&sb, 56) != MAGIC {
        report.problem(format!("no ext4 superblock (magic {:#06x})", le16(&sb, 56)));
        return report;
    }
    let incompat = le32(&sb, 96);
    let ro_compat = le32(&sb, 100);
    report.needs_recovery = incompat & RECOVER != 0;
    if incompat & !KNOWN_INCOMPAT != 0 || incompat & META_BG != 0 {
        report.problem(format!("incompatible features {:#x} not checked", incompat & !KNOWN_INCOMPAT | incompat & META_BG));
        return report;
    }
    let log = le32(&sb, 24);
    if log > 6 {
        report.problem(format!("block size 1024 << {log}"));
        return report;
    }
    let block = 1024u64 << log;
    let bit64 = incompat & BIT64 != 0;
    let blocks = le32(&sb, 4) as u64 | if bit64 { (le32(&sb, 0x150) as u64) << 32 } else { 0 };
    let free_sb = le32(&sb, 12) as u64 | if bit64 { (le32(&sb, 0x158) as u64) << 32 } else { 0 };
    let (inodes, first_data, per_group, inodes_per_group) =
        (le32(&sb, 0) as u64, le32(&sb, 20) as u64, le32(&sb, 32) as u64, le32(&sb, 40) as u64);
    let inode_size = if le32(&sb, 76) >= 1 { le16(&sb, 88) as u64 } else { 128 };
    let first_ino = if le32(&sb, 76) >= 1 { le32(&sb, 84) as u64 } else { 11 };
    let desc = if bit64 { (le16(&sb, 0xfe) as u64).max(32) } else { 32 };
    let reserved_gdt = le16(&sb, 0xce) as u64;
    let journal = le32(&sb, 0xe0) as u64;
    // The orphan file (compat orphan_file, e2fsprogs 1.47): an inode the superblock names, never a directory.
    let orphan_file = if le32(&sb, 92) & 0x1000 != 0 { le32(&sb, 0x280) as u64 } else { 0 };
    if per_group == 0 || inodes_per_group == 0 || inode_size < 128 || blocks <= first_data {
        report.problem(String::from("superblock sizes make no sense"));
        return report;
    }
    let groups = (blocks - first_data).div_ceil(per_group);
    report.block_size = block;
    report.blocks = blocks;
    report.groups = groups;
    report.free_superblock = free_sb;
    let unused_valid = ro_compat & (GDT_CSUM | METADATA_CSUM) != 0;
    let gdt_blocks = (groups * desc).div_ceil(block);
    let mut fs = Fs { dev, block, blocks, first_data, inodes_per_group, inode_size,
                      groups: Vec::new(), used: vec![0u64; blocks.div_ceil(64) as usize], report };
    // Group descriptors, read whole.
    let gdt_at = first_data + 1;
    let mut gdt = vec![0u8; (gdt_blocks * block) as usize];
    if let Err(e) = fs.dev.read(gdt_at * block, &mut gdt) {
        fs.report.problem(format!("group descriptor read failed ({e})"));
        return fs.report;
    }
    for g in 0..groups {
        let d = &gdt[(g * desc) as usize..((g + 1) * desc) as usize];
        let hi = |at: usize| if desc >= 64 { le32(d, at) as u64 } else { 0 };
        let hi16 = |at: usize| if desc >= 64 { le16(d, at) as u64 } else { 0 };
        let group = Group {
            block_bitmap: le32(d, 0) as u64 | hi(0x20) << 32,
            inode_bitmap: le32(d, 4) as u64 | hi(0x24) << 32,
            inode_table: le32(d, 8) as u64 | hi(0x28) << 32,
            free_blocks: le16(d, 0xc) as u64 | hi16(0x2c) << 16,
            free_inodes: le16(d, 0xe) as u64 | hi16(0x2e) << 16,
            flags: le16(d, 0x12),
            itable_unused: if unused_valid { le16(d, 0x1c) as u64 | hi16(0x32) << 16 } else { 0 },
        };
        let table_blocks = (inodes_per_group * inode_size).div_ceil(block);
        for (what, at, len) in [("block bitmap", group.block_bitmap, 1), ("inode bitmap", group.inode_bitmap, 1),
                                ("inode table", group.inode_table, table_blocks)] {
            if at < first_data || at + len > blocks {
                fs.report.problem(format!("group {g}: {what} at block {at}, outside the filesystem"));
                return fs.report;
            }
        }
        fs.groups.push(group);
    }
    // Metadata: superblock and descriptor copies (with their reserved growth), bitmaps and inode tables.
    for g in 0..groups {
        if has_backup(g, ro_compat & SPARSE_SUPER != 0) {
            let start = first_data + g * per_group;
            // The superblock's block, then the descriptors and their reserved growth.
            for n in start..start + 1 + gdt_blocks + reserved_gdt {
                fs.claim(n, &format!("group {g}'s superblock copy"));
            }
        }
        let (bb, ib, it) = (fs.groups[g as usize].block_bitmap, fs.groups[g as usize].inode_bitmap,
                            fs.groups[g as usize].inode_table);
        fs.claim(bb, "a block bitmap");
        fs.claim(ib, "an inode bitmap");
        for n in it..it + (inodes_per_group * inode_size).div_ceil(block) {
            fs.claim(n, "an inode table");
        }
    }
    // Inodes in use, by the bitmaps, and their blocks.
    let mut in_use: BTreeMap<u64, (u16, u16)> = BTreeMap::new();
    let mut directories: Vec<(u64, Vec<(u64, u64, u64)>)> = Vec::new();
    for g in 0..groups as usize {
        if fs.groups[g].flags & INODE_UNINIT != 0 {
            continue;
        }
        let Some(bitmap) = fs.read_block(fs.groups[g].inode_bitmap) else { continue };
        let last = inodes_per_group - fs.groups[g].itable_unused;
        let mut free = 0;
        for i in 0..inodes_per_group {
            let set = bitmap[(i / 8) as usize] & 1 << (i % 8) != 0;
            if !set {
                free += 1;
            }
            let ino = g as u64 * inodes_per_group + i + 1;
            if ino > inodes {
                break;
            }
            if i >= last {
                if set {
                    fs.report.problem(format!("inode {ino} marked used past the group's initialised table"));
                }
                continue;
            }
            if !set {
                continue;
            }
            let Some(inode) = fs.inode(ino) else { continue };
            if ino < first_ino && ino != 2 {
                // Reserved inodes: the journal's blocks, the resize inode's double indirect block.
                if ino == journal {
                    let mut out = Vec::new();
                    fs.blocks_of(ino, &inode, &mut out);
                } else if ino == 7 {
                    let dind = le32(&inode.block, 13 * 4) as u64;
                    if dind != 0 {
                        fs.claim(dind, "the resize inode");
                    }
                }
                continue;
            }
            if inode.mode == 0 || inode.links == 0 {
                fs.report.problem(format!("inode {ino} marked used but has mode {:o}, {} links", inode.mode, inode.links));
                continue;
            }
            in_use.insert(ino, (inode.mode, inode.links));
            let mut out = Vec::new();
            fs.blocks_of(ino, &inode, &mut out);
            if inode.mode & S_IFMT == S_IFDIR {
                fs.report.directories += 1;
                out.sort_by_key(|e| e.0);
                directories.push((ino, out));
            } else {
                fs.report.files += 1;
            }
        }
        if free != fs.groups[g].free_inodes {
            fs.report.problem(format!("group {g}: {} free inodes by its descriptor, {free} by its bitmap",
                fs.groups[g].free_inodes));
        }
    }
    fs.report.inodes_used = in_use.len() as u64;
    // Blocks against the bitmaps.
    let mut free_bitmaps = 0;
    for g in 0..groups as usize {
        let start = first_data + g as u64 * per_group;
        let end = (start + per_group).min(blocks);
        if fs.groups[g].flags & BLOCK_UNINIT != 0 {
            // No bitmap on disk: only metadata may be there, and that was counted above.
            free_bitmaps += fs.groups[g].free_blocks;
            continue;
        }
        let Some(bitmap) = fs.read_block(fs.groups[g].block_bitmap) else { continue };
        let mut free = 0;
        let (mut lost, mut leaked) = (0u64, 0u64);
        let mut first_lost = None;
        for n in start..end {
            let i = n - start;
            let marked = bitmap[(i / 8) as usize] & 1 << (i % 8) != 0;
            let found = fs.used[(n / 64) as usize] & 1 << (n % 64) != 0;
            if !marked {
                free += 1;
            }
            if found && !marked {
                lost += 1;
                first_lost.get_or_insert(n);
            } else if marked && !found {
                leaked += 1;
            }
        }
        free_bitmaps += free;
        if lost > 0 {
            fs.report.problem(format!("group {g}: {lost} blocks in use but marked free (first {})", first_lost.unwrap()));
        }
        if leaked > 0 {
            fs.report.problem(format!("group {g}: {leaked} blocks marked used that nothing uses"));
        }
        if free != fs.groups[g].free_blocks {
            fs.report.problem(format!("group {g}: {} free blocks by its descriptor, {free} by its bitmap",
                fs.groups[g].free_blocks));
        }
    }
    fs.report.free_bitmaps = free_bitmaps;
    fs.report.blocks_used = fs.used.iter().map(|w| w.count_ones() as u64).sum();
    if free_sb != free_bitmaps {
        fs.report.problem(format!("{free_sb} free blocks by the superblock, {free_bitmaps} by the descriptors and bitmaps"));
    }
    // The directory tree from the root.
    let mut refs: BTreeMap<u64, u64> = BTreeMap::new();
    let mut parent: BTreeMap<u64, u64> = BTreeMap::new();
    parent.insert(2, 2);
    // Each directory's path, for the words of a problem in it.
    let mut paths: BTreeMap<u64, String> = BTreeMap::new();
    paths.insert(2, String::from("/"));
    let mut queue = alloc::collections::VecDeque::from([2u64]);
    let mut seen = alloc::collections::BTreeSet::new();
    let dirs: BTreeMap<u64, Vec<(u64, u64, u64)>> = directories.into_iter().collect();
    if !in_use.contains_key(&2) {
        fs.report.problem(String::from("the root directory (inode 2) is not in use"));
    }
    while let Some(dir) = queue.pop_front() {
        if !seen.insert(dir) {
            fs.report.problem(format!("directory {dir} reached twice"));
            continue;
        }
        let Some(extents) = dirs.get(&dir) else { continue };
        let mut dot = false;
        let mut dotdot = false;
        for &(_, start, len) in extents {
            for n in start..start + len {
                let Some(b) = fs.read_block(n) else { continue };
                let mut at = 0usize;
                while at + 8 <= b.len() {
                    let ino = le32(&b, at) as u64;
                    let rec = le16(&b, at + 4) as usize;
                    let name_len = b[at + 6] as usize;
                    let kind = b[at + 7];
                    if rec < 8 || rec % 4 != 0 || at + rec > b.len() || 8 + name_len > rec {
                        let end = (at + 64).min(b.len());
                        let bytes: String = b[at..end].iter().map(|x| format!("{x:02x}")).collect();
                        fs.report.problem(format!("directory {dir} ({}): bad entry at block {n} offset {at} (rec_len {rec}, \
                            name_len {name_len}): {bytes}", paths.get(&dir).map_or("?", |p| p.as_str())));
                        break;
                    }
                    let name = &b[at + 8..at + 8 + name_len];
                    if ino != 0 && !(name_len == 0 && kind == 0xde) {
                        if ino > inodes {
                            fs.report.problem(format!("directory {dir}: entry names inode {ino}, past the last"));
                        } else if let Some(&(mode, _)) = in_use.get(&ino) {
                            *refs.entry(ino).or_insert(0) += 1;
                            let expected = match mode & S_IFMT {
                                S_IFREG => 1, S_IFDIR => 2, S_IFCHR => 3, S_IFBLK => 4, S_IFIFO => 5, S_IFSOCK => 6,
                                S_IFLNK => 7, _ => 0,
                            };
                            if incompat & FILETYPE != 0 && kind != expected {
                                fs.report.problem(format!("directory {dir}: entry for inode {ino} has type {kind}, inode is {expected}"));
                            }
                            if name == b"." {
                                dot = true;
                                if ino != dir {
                                    fs.report.problem(format!("directory {dir}: '.' names {ino}"));
                                }
                            } else if name == b".." {
                                dotdot = true;
                                if parent.get(&dir).is_some_and(|&p| p != ino) {
                                    fs.report.problem(format!("directory {dir}: '..' names {ino}, not its parent"));
                                }
                            } else if mode & S_IFMT == S_IFDIR {
                                parent.insert(ino, dir);
                                let base = paths.get(&dir).cloned().unwrap_or_default();
                                let name = core::str::from_utf8(name).unwrap_or("?");
                                paths.insert(ino, if base == "/" { format!("/{name}") } else { format!("{base}/{name}") });
                                queue.push_back(ino);
                            }
                        } else if ino >= first_ino || ino == 2 {
                            fs.report.problem(format!("directory {dir} ({}): entry {:?} names inode {ino}, which is marked free",
                                paths.get(&dir).map_or("?", |p| p.as_str()), core::str::from_utf8(name).unwrap_or("?")));
                        }
                    }
                    at += rec;
                }
            }
        }
        if !dot || !dotdot {
            fs.report.problem(format!("directory {dir} lacks '.' or '..'"));
        }
    }
    for (&ino, &(mode, links)) in &in_use {
        let found = refs.get(&ino).copied().unwrap_or(0);
        if ino == orphan_file {
            continue;
        }
        if found == 0 {
            fs.report.problem(format!("inode {ino} is in use but no directory names it"));
        } else if found != links as u64 && !(mode & S_IFMT == S_IFDIR && links == 1 && ro_compat & DIR_NLINK != 0) {
            fs.report.problem(format!("inode {ino}: {links} links, {found} entries name it"));
        }
    }
    let _ = HUGE_FILE;
    fs.report
}

#[cfg(test)]
mod tests;
