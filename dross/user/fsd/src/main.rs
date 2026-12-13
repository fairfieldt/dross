//! fsd serves ext4 through lwext4 in its own process. USB block reads, writes
//! and flushes go through an explicitly supplied channel. Mounts default to
//! read-only; `%writable=1` enables mutation on a supported journaled filesystem.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::vec::Vec;
use dross_abi::{storage_shutdown, vm};
use dross_rt::bootstrap::Bootstrap;
use dross_rt::service::Service;
use dross_rt::{Handle, println, sys};
mod cache;
mod lwext4;
mod native;
mod restart;
use dross_rt::protocol::vaio_sleep::{Gate, Op, Status as SleepStatus};
use alloc::ffi::CString;
use alloc::string::String;
use core::sync::atomic::{AtomicPtr, Ordering};
use lwext4::Stat;

// Its main thread reached at most 20 KiB of stack on vaio-vm: 256 KiB on 32-bit, where the 1 MiB every
// process had adds up (dross_rt::main!).
dross_rt::main!(main, stack = 256 << 10);

/// GPT's Linux filesystem data partition type, as stored on disk.
const LINUX_FS: [u8; 16] = [
    0xaf, 0x3d, 0xc6, 0x0f, 0x83, 0x84, 0x72, 0x47, 0x8e, 0x79, 0x3d, 0x69, 0xd8, 0x47, 0x7d, 0xe4,
];
/// Listing replies stay under a channel message.
const REPLY_MAX: usize = 60 * 1024;

/// The block device: reads land in its window, which doubles as a read-ahead cache of the last range read.
struct Disk {
    ch: Handle,
    window: &'static mut [u8],
    /// The window's memory, for a stop to hand to the next run: a provider sends it only once.
    window_handle: Handle,
    block_size: u64,
    blocks: u64,
    /// The cached range, in blocks.
    cached: Option<(u64, u64)>,
    /// The partition's first byte and its length.
    start: u64,
    len: u64,
    failed: bool,
    /// The provider answered ESTALE: the window and disk this holds belong to a run of it that has gone.
    stale: bool,
    /// The disk's part of the last GENERATION (its low half): a provider's new run with the same one serves the same
    /// disk, so what its last run lost is sent again (`recover`) instead of failing and mounting again.
    disk_generation: Option<u32>,
    /// The provider's GENERATION confirmed for the window this holds, asked right after the INFO that gave it. Without
    /// one nothing is written: a provider that can't say which run's window this is (one without the handshake, or a
    /// new run that refuses with ESTALE) would put the dead run's window's bytes, zeros, on the disk.
    window_generation: Option<u64>,
    /// The refusal above has been logged.
    unconfirmed_logged: bool,
    /// A flush the provider's dead run lost: `recover` sends it again.
    reflush: bool,
    recovering: bool,
    /// What fsd last read or wrote of the superblock: its UUID, last write time and state. `recover` compares the
    /// disk's with it, so a provider whose medium did not survive (a RAM disk crashed, a stick or card swapped) gets a
    /// new mount, not a write meant for another disk.
    superblock: Option<[u8; 22]>,
    /// The channel to the provider has gone (a broker connection dies with the provider's run).
    lost: bool,
    cache: cache::Cache,
    /// A flush is outstanding: the next command waits for it, and meanwhile fsd serves what needs no disk.
    flushing: bool,
    /// Flushes begun, and how many of them have finished well: everything written before flush N is on stable storage
    /// once `flushed >= N`.
    flushes: u64,
    flushed: u64,
    /// When the last flush ended and the last other command did (clock ns): reads get a turn between flushes.
    flush_ended: u64,
    commanded: u64,
}

/// What a refused mount needs to be explained, read only: the primary superblock and the first backups (4 KiB
/// blocks: at blocks 32768, 98304, 163840 and 229376), their key fields and their bytes, and the first group
/// descriptor block. Nothing is written.
fn dump_superblocks(disk: &mut Disk) {
    let le16 = |b: &[u8], at: usize| u16::from_le_bytes([b[at], b[at + 1]]);
    let le32 = |b: &[u8], at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
    let hex = |b: &[u8]| b.iter().map(|x| alloc::format!("{x:02x}")).collect::<alloc::string::String>();
    println!("dump: partition starts at byte {}, {} bytes long, device blocks of {}", disk.start, disk.len, disk.block_size);
    for (name, offset) in [("primary", 1024u64), ("backup 32768", 32768 * 4096), ("backup 98304", 98304 * 4096),
                           ("backup 163840", 163840 * 4096), ("backup 229376", 229376 * 4096)] {
        let mut sb = [0u8; 1024];
        match disk.start.checked_add(offset).map(|at| disk.read_disk(at, &mut sb)) {
            Some(Ok(())) => {}
            Some(Err(e)) => { println!("dump: {name} at +{offset}: read error {e}"); continue; }
            None => { println!("dump: {name} at +{offset}: past the device"); continue; }
        }
        println!("dump: {name} at +{offset}: magic {:#06x} uuid {} state {:#x} errors {:#x} log_block {} blocks {} \
            free {} inodes {} mounts {} block_group {} compat {:#x} incompat {:#x} ro_compat {:#x} last_orphan {} \
            journal_inode {} zero_bytes {}", le16(&sb, 56), hex(&sb[104..120]), le16(&sb, 58), le16(&sb, 60),
            le32(&sb, 24), le32(&sb, 4), le32(&sb, 12), le32(&sb, 0), le16(&sb, 52), le16(&sb, 90), le32(&sb, 92),
            le32(&sb, 96), le32(&sb, 100), le32(&sb, 232), le32(&sb, 224), sb.iter().filter(|&&x| x == 0).count());
        for (row, chunk) in sb.chunks(64).enumerate() {
            println!("dump: {name} {:04x}: {}", row * 64, hex(chunk));
        }
    }
    let mut gd = [0u8; 256];
    match disk.start.checked_add(4096).map(|at| disk.read_disk(at, &mut gd)) {
        Some(Ok(())) => for (row, chunk) in gd.chunks(64).enumerate() { println!("dump: group descriptors {:04x}: {}", row * 64, hex(chunk)); },
        _ => println!("dump: group descriptors: read error"),
    }
}

impl Disk {
    /// INFO: the block size and count, and the provider's window, mapped, if it sent one: a provider sends its window
    /// only to a client that doesn't hold it yet, so none means the one already held is still its window. The USB
    /// driver may still be looking for the disk (no device: -19), so this asks again for 10 s.
    fn info(ch: Handle) -> Result<(u64, u64, Option<(Handle, &'static mut [u8])>), i64> {
        let mut reply = [0u8; 20];
        let mut hs = [Handle(0); 1];
        let mut tries = 0;
        Self::strays(ch);
        let (n, nh, status) = loop {
            sys::channel_write(ch, &[0], &[]).map_err(|_| -5)?;
            let mut read = sys::channel_read(ch, &mut reply, &mut hs, dross_rt::FOREVER).map_err(|_| -5)?;
            // ESTALE may be a late answer to a request of a provider run that has gone (see `strays`), with INFO's
            // answer right behind it, or INFO's own answer from a provider that refuses until it is reset. The
            // first if another message follows within 100 ms.
            while read == (8, 0) && i64::from_le_bytes(reply[..8].try_into().unwrap()) == ESTALE {
                let mut next = [0u8; 20];
                match sys::channel_read(ch, &mut next, &mut hs, sys::after_ms(100)) {
                    Ok(more) => { reply = next; read = more; }
                    Err(_) => break,
                }
            }
            let (n, nh) = read;
            let status = i64::from_le_bytes(reply[..8].try_into().unwrap());
            tries += 1;
            if status != -19 || tries == 50 {
                break (n, nh, status);
            }
            let _ = sys::notify_wait(sys::notify_create().map_err(|_| -5)?, sys::after_ms(200));
        };
        if status < 0 || n < 20 || nh > 1 {
            return Err(if status < 0 { status } else { -5 });
        }
        let block_size = u32::from_le_bytes(reply[8..12].try_into().unwrap()) as u64;
        let blocks = u64::from_le_bytes(reply[12..20].try_into().unwrap());
        if nh == 0 {
            return Ok((block_size, blocks, None));
        }
        Ok((block_size, blocks, Some(Self::map_window(hs[0])?)))
    }
    fn map_window(memory: Handle) -> Result<(Handle, &'static mut [u8]), i64> {
        let size = sys::mem_size(memory).map_err(|_| -5)?;
        let at = sys::vm_map(memory, 0, size, 0, vm::READ | vm::WRITE).map_err(|_| -12)?;
        // SAFETY: a mapping of the device's window, unmapped only by `refresh`, which drops every use of it first.
        Ok((memory, unsafe { core::slice::from_raw_parts_mut(at as *mut u8, size as usize) }))
    }
    /// The disk on `ch`. `kept`: the window a stopped run handed on, used unless the provider sends one.
    fn open(ch: Handle, kept: Option<Handle>) -> Result<Disk, i64> {
        let (block_size, blocks, window) = Self::info(ch)?;
        let (window_handle, window) = match (window, kept) {
            (Some(window), kept) => {
                if let Some(kept) = kept {
                    let _ = sys::close(kept);
                }
                window
            }
            (None, Some(kept)) => Self::map_window(kept)?,
            (None, None) => return Err(-5),
        };
        Ok(Disk {
            ch,
            window,
            window_handle,
            block_size,
            blocks,
            cached: None,
            start: 0,
            len: block_size.checked_mul(blocks).ok_or(-22)?,
            failed: false,
            stale: false,
            disk_generation: None,
            window_generation: None,
            unconfirmed_logged: false,
            reflush: false,
            recovering: false,
            superblock: None,
            lost: false,
            cache: cache::Cache::new(),
            flushing: false,
            flushes: 0,
            flushed: 0,
            flush_ended: 0,
            commanded: 0,
        })
    }
    /// A new run of the provider (its generation changed, or it answered ESTALE): ask it for its window again and use
    /// only what it says, dropping everything read before (DRIVER-RESTART.md, "Clients reconnect"). A provider that
    /// handed its window over to the new run sends none, and the window held stays; one that couldn't sends a new
    /// one, which replaces it, so nothing is ever written from the old run's. The disk must be the same size.
    fn refresh(&mut self) -> Result<(), i64> {
        let _ = self.settle();
        if !self.resync() {
            println!("refresh: the disk's provider did not answer RESET; asking for its window as before");
        }
        let (block_size, blocks, window) = Self::info(self.ch)?;
        if (block_size, blocks) != (self.block_size, self.blocks) {
            if let Some((handle, window)) = window {
                let _ = sys::vm_unmap(window.as_ptr() as u64, window.len() as u64);
                let _ = sys::close(handle);
            }
            return Err(-19);
        }
        println!("refresh: {}", if window.is_some() { "the provider's new window" } else { "the window held is still the provider's" });
        if let Some((handle, window)) = window {
            let old = core::mem::replace(&mut self.window, window);
            let _ = sys::vm_unmap(old.as_ptr() as u64, old.len() as u64);
            let _ = sys::close(core::mem::replace(&mut self.window_handle, handle));
        }
        self.cached = None;
        self.cache = cache::Cache::new();
        self.stale = false;
        self.window_generation = self.generation();
        Ok(())
    }
    /// Bytes from the disk (not the partition) at `at`.
    fn read_disk(&mut self, mut at: u64, mut dst: &mut [u8]) -> Result<(), i64> {
        let per_window = self.window.len() as u64 / self.block_size;
        while !dst.is_empty() {
            let lba = at / self.block_size;
            let hit = self
                .cached
                .filter(|&(first, count)| lba >= first && lba < first + count);
            let (first, count) = match hit {
                Some(c) => c,
                None => {
                    let count = per_window.min(self.blocks.saturating_sub(lba));
                    if count == 0 {
                        return Err(-22);
                    }
                    let mut req = [0u8; 13];
                    req[0] = 1;
                    req[1..9].copy_from_slice(&lba.to_le_bytes());
                    req[9..13].copy_from_slice(&(count as u32).to_le_bytes());
                    self.cached = None;
                    self.settle().map_err(|e| -e)?;
                    sys::channel_write(self.ch, &req, &[]).map_err(|_| -5)?;
                    let status = self.status(dross_rt::FOREVER).map_err(|_| -5)?;
                    if status < 0 {
                        self.stale |= status == ESTALE;
                        return Err(status);
                    }
                    self.cached = Some((lba, count));
                    (lba, count)
                }
            };
            let off = (at - first * self.block_size) as usize;
            let n = dst.len().min((count * self.block_size) as usize - off);
            dst[..n].copy_from_slice(&self.window[off..off + n]);
            dst = &mut dst[n..];
            at += n as u64;
        }
        Ok(())
    }

    /// Picks the partition: number `want` (from 1), else the first Linux filesystem; the whole disk without GPT.
    /// `%label=NAME`: the one partition of Linux filesystem type whose ext4 volume name is NAME (the whole disk if it
    /// has no GPT). None or more than one is refused. `want` and `want_guid`, if given, must match it too. Every
    /// candidate is logged, and why the one taken was taken.
    fn by_label(&mut self, label: &str, want: Option<u64>, want_guid: Option<&str>) -> Result<(), i64> {
        let named = |disk: &mut Disk, start: u64| -> Option<(alloc::string::String, [u8; 16])> {
            let mut sb = [0u8; 1024];
            disk.read_disk(start.checked_add(1024)?, &mut sb).ok()?;
            if sb[56..58] != [0x53, 0xef] {
                return None;
            }
            let name = &sb[120..136];
            let end = name.iter().position(|&b| b == 0).unwrap_or(16);
            Some((alloc::string::String::from_utf8_lossy(&name[..end]).into_owned(), sb[104..120].try_into().unwrap()))
        };
        let hex = |b: &[u8]| b.iter().map(|x| alloc::format!("{x:02x}")).collect::<alloc::string::String>();
        let mut header = alloc::vec![0u8; 92];
        self.read_disk(self.block_size, &mut header)?;
        if &header[..8] != b"EFI PART" {
            return match named(self, 0) {
                Some((name, uuid)) if name == label && want.is_none() => {
                    println!("disk: no GPT; the whole disk is ext4 '{name}' {}: taken by %label", hex(&uuid));
                    Ok(())
                }
                found => {
                    println!("disk: no GPT, and the whole disk is {}: not %label={label}",
                        found.map_or(alloc::string::String::from("not ext4"), |(name, _)| alloc::format!("ext4 '{name}'")));
                    Err(-2)
                }
            };
        }
        let entries = u64::from_le_bytes(header[72..80].try_into().unwrap());
        let count = u32::from_le_bytes(header[80..84].try_into().unwrap()) as u64;
        let size = u32::from_le_bytes(header[84..88].try_into().unwrap()) as u64;
        if !(128..=4096).contains(&size) || !size.is_multiple_of(128) {
            return Err(-22);
        }
        let entries_at = entries.checked_mul(self.block_size).ok_or(-22)?;
        let mut e = alloc::vec![0u8; size as usize];
        let mut chosen = alloc::vec::Vec::new();
        for i in 0..count.min(128) {
            self.read_disk(entries_at.checked_add(i * size).ok_or(-22)?, &mut e)?;
            if e[..16].iter().all(|&b| b == 0) {
                continue;
            }
            let (first, last) = (u64::from_le_bytes(e[32..40].try_into().unwrap()), u64::from_le_bytes(e[40..48].try_into().unwrap()));
            let unique = guid_text(&e[16..32]);
            if e[..16] != LINUX_FS || first > last || last >= self.blocks {
                println!("disk: partition {} (type {}, GUID {unique}): not a Linux filesystem partition", i + 1, guid_text(&e[..16]));
                continue;
            }
            let start = first.checked_mul(self.block_size).ok_or(-22)?;
            let found = named(self, start);
            let wanted = found.as_ref().is_some_and(|(name, _)| name == label)
                && want.is_none_or(|n| n == i + 1)
                && want_guid.is_none_or(|guid| guid.eq_ignore_ascii_case(&unique));
            println!("disk: partition {} (GUID {unique}, {} MiB): {}{}", i + 1, (last - first + 1) * self.block_size >> 20,
                found.as_ref().map_or(alloc::string::String::from("not ext4"), |(name, uuid)| alloc::format!("ext4 '{name}' {}", hex(uuid))),
                if wanted { ", matches" } else { "" });
            if wanted {
                chosen.push((i + 1, start, (last - first + 1).checked_mul(self.block_size).ok_or(-22)?));
            }
        }
        match chosen[..] {
            [(n, start, len)] => {
                self.start = start;
                self.len = len;
                println!("disk: partition {n} taken: the one Linux filesystem partition labelled {label}{}{}",
                    want.map_or(alloc::string::String::new(), |n| alloc::format!(", partition {n} as pinned")),
                    want_guid.map_or(alloc::string::String::new(), |g| alloc::format!(", GUID {g} as pinned")));
                Ok(())
            }
            [] => {
                println!("disk: no Linux filesystem partition labelled {label} (with the pins given): refused");
                Err(-2)
            }
            _ => {
                println!("disk: {} partitions labelled {label}: refused, as which is meant can't be told", chosen.len());
                Err(-17)
            }
        }
    }
    /// `want_guid` (the entry's unique GUID, as GPT tools print it) must match the chosen entry, if given.
    fn partition(&mut self, want: Option<u64>, want_guid: Option<&str>) -> Result<(), i64> {
        let mut header = alloc::vec![0u8; 92];
        self.read_disk(self.block_size, &mut header)?;
        if &header[..8] != b"EFI PART" {
            return match want {
                Some(n) => self.mbr_partition(n, want_guid),
                None => {
                    println!("no GPT: the filesystem is the whole disk");
                    Ok(())
                }
            };
        }
        let entries = u64::from_le_bytes(header[72..80].try_into().unwrap());
        let count = u32::from_le_bytes(header[80..84].try_into().unwrap()) as u64;
        let size = u32::from_le_bytes(header[84..88].try_into().unwrap()) as u64;
        if !(128..=4096).contains(&size) || !size.is_multiple_of(128) {
            return Err(-22);
        }
        let entries_at = entries.checked_mul(self.block_size).ok_or(-22)?;
        let mut e = alloc::vec![0u8; size as usize];
        for i in 0..count.min(128) {
            self.read_disk(entries_at.checked_add(i * size).ok_or(-22)?, &mut e)?;
            if e[..16].iter().all(|&b| b == 0) {
                continue;
            }
            let chosen = match want {
                Some(n) => n == i + 1,
                None => e[..16] == LINUX_FS,
            };
            if chosen {
                let first = u64::from_le_bytes(e[32..40].try_into().unwrap());
                let last = u64::from_le_bytes(e[40..48].try_into().unwrap());
                if first > last || last >= self.blocks {
                    return Err(-22);
                }
                self.start = first.checked_mul(self.block_size).ok_or(-22)?;
                self.len = (last - first + 1).checked_mul(self.block_size).ok_or(-22)?;
                let (kind, unique) = (guid_text(&e[..16]), guid_text(&e[16..32]));
                println!("partition {}: {} MiB, type {kind}, GUID {unique}", i + 1, self.len >> 20);
                if want_guid.is_some_and(|want| !want.eq_ignore_ascii_case(&unique)) {
                    println!("partition {}: not the partition %partition-guid names", i + 1);
                    return Err(-2);
                }
                return Ok(());
            }
        }
        Err(-2)
    }
    /// `%partition=N` on a disk with no GPT: primary entry N (1-4) of its MBR, as a PC's disk has it (i586/disk.py's
    /// data volume is entry 2). An empty or extended entry is refused, and so is a `%partition-guid`, which an MBR
    /// has no field for.
    fn mbr_partition(&mut self, n: u64, want_guid: Option<&str>) -> Result<(), i64> {
        let mut mbr = [0u8; 512];
        self.read_disk(0, &mut mbr)?;
        if mbr[510..] != [0x55, 0xaa] || !(1..=4).contains(&n) || want_guid.is_some() {
            println!("partition {n}: no GPT, and no MBR entry {n} to take{}",
                if want_guid.is_some() { " with a GUID (an MBR has none)" } else { "" });
            return Err(-2);
        }
        let e = &mbr[446 + 16 * (n as usize - 1)..][..16];
        let kind = e[4];
        let first = u32::from_le_bytes(e[8..12].try_into().unwrap()) as u64;
        let count = u32::from_le_bytes(e[12..16].try_into().unwrap()) as u64;
        if kind == 0 || matches!(kind, 0x05 | 0x0f | 0x85) || count == 0 || first + count > self.blocks {
            println!("partition {n}: MBR entry of type {kind:#04x}, sectors {first}+{count}: not a volume on this disk");
            return Err(-22);
        }
        self.start = first.checked_mul(self.block_size).ok_or(-22)?;
        self.len = count.checked_mul(self.block_size).ok_or(-22)?;
        println!("partition {n}: {} MiB, MBR type {kind:#04x}, no GPT", self.len >> 20);
        Ok(())
    }
}

static DISK: AtomicPtr<Disk> = AtomicPtr::new(core::ptr::null_mut());
/// A provider's answer to a request made with the window or disk of a run of it that has gone.
const ESTALE: i64 = -116;

/// An ext4 superblock's UUID, last write time and state: what tells one filesystem, and one moment of it, from another.
fn superblock_fields(sb: &[u8]) -> [u8; 22] {
    let mut fields = [0u8; 22];
    fields[..16].copy_from_slice(&sb[104..120]);
    fields[16..20].copy_from_slice(&sb[48..52]);
    fields[20..].copy_from_slice(&sb[58..60]);
    fields
}
impl Disk {
    /// How many times this disk has come up, for a server that can lose it and get it back.
    fn generation(&mut self) -> Option<u64> {
        let _ = self.settle();
        let gone = |e: dross_rt::Error| dross_rt::reconnect::lost(e);
        if let Err(error) = sys::channel_write(self.ch, &[4], &[]) {
            self.lost |= gone(error);
            return None;
        }
        let mut reply = [0u8; 32];
        let mut handles = [Handle(0); 1];
        let (n, _) = loop {
            match sys::channel_read(self.ch, &mut reply, &mut handles, dross_rt::FOREVER) {
                Ok((16, 0)) => break (16, 0),
                // A status: the answer of a provider without GENERATION (EINVAL), or ESTALE, the answer of a run that
                // refuses until INFO or a late one from a run that has gone. Either way there is no count; an answer
                // that comes after it is a stray (`strays`).
                Ok((8, 0)) => {
                    self.stale |= i64::from_le_bytes(reply[..8].try_into().unwrap()) == ESTALE;
                    return None;
                }
                // A late answer to an INFO (see `strays`).
                Ok((_, nh)) => for &handle in &handles[..nh] { let _ = sys::close(handle); },
                Err(error) => {
                    self.lost |= gone(error);
                    return None;
                }
            }
        };
        let generation = (n == 16 && i64::from_le_bytes(reply[..8].try_into().unwrap()) == 0)
            .then(|| u64::from_le_bytes(reply[8..16].try_into().unwrap()));
        if let Some(generation) = generation {
            self.disk_generation = Some(generation as u32);
        }
        generation
    }
    /// After an ESTALE from a provider's new run (DRIVER-RESTART.md, "Clients reconnect"): resync, take its window,
    /// and if it serves the same disk (GENERATION's disk part unchanged), send again the flush its dead run lost; the
    /// caller sends again the request that failed. Nothing reaches the file system, which needs no new mount: a lost
    /// write is written, not reported. False if the disk changed or the provider did not answer: the disk stays stale
    /// and the main loop mounts again, as before.
    fn recover(&mut self) -> bool {
        if self.recovering {
            return false;
        }
        self.recovering = true;
        let before = self.disk_generation;
        let mut same = self.refresh().is_ok() && {
            let now = self.generation().map(|g| g as u32);
            before.is_some() && now == before
        };
        // GENERATION's disk part restarts in a run with nothing handed over, so it can't say the medium survived: the
        // superblock must still be the one this mount knows.
        if same {
            let mut sb = [0u8; 1024];
            let held = self.superblock;
            same = self.read_disk(self.start + 1024, &mut sb).is_ok() && held == Some(superblock_fields(&sb));
            if !same {
                println!("the disk's provider restarted with a different disk (its superblock is not this mount's)");
            }
        }
        if same && core::mem::take(&mut self.reflush) {
            match self.command(3, 0, 0) {
                Ok(()) => self.flushed = self.flushes,
                Err(e) => {
                    unsafe { lwext4::oscar_flush_failed(e as i32) };
                    same = false;
                }
            }
        }
        self.recovering = false;
        if same {
            println!("the disk's provider restarted: the same disk, and what its last run lost is sent again");
        } else {
            self.stale = true;
        }
        same
    }
    /// Starts a flush. It covers every write finished before it, and the device takes nothing else until it is done.
    fn flush_begin(&mut self) -> Result<(), i64> {
        match self.settle() {
            Err(e) if e == -ESTALE && self.recover() => {}
            other => other?,
        }
        sys::channel_write(self.ch, &[3], &[]).map_err(|_| 5)?;
        self.flushing = true;
        self.flushes += 1;
        Ok(())
    }
    /// Waits for the outstanding flush, if there is one. A failure is latched by the file system, as a flush that was
    /// waited for is.
    /// Then takes any strays (`strays`): a disk found stale fails with ESTALE, and the caller's error path asks the
    /// provider's new run for its window (`refresh`).
    fn settle(&mut self) -> Result<(), i64> {
        let flushed = if self.flushing {
            let read = self.status(dross_rt::FOREVER);
            self.flushing = false;
            self.flush_done(read.ok())
        } else {
            Ok(())
        };
        self.stale |= Self::strays(self.ch);
        if self.stale && flushed.is_ok() { return Err(-ESTALE); }
        flushed
    }
    /// Puts this client and the provider's run back in step (dross_rt::protocol::block, RESET): after a provider
    /// crash, answers to requests the dead run took, the new run's unasked ESTALE and answers to requests it found
    /// queued can arrive in any order with what comes next, and one taken for another's would map a wrong window
    /// or none. The provider answers everything before RESET, then RESET with this nonce, and sends its window with
    /// the next INFO; everything up to that answer is dropped. False if no answer came within 5 s (a provider
    /// without RESET).
    fn resync(&mut self) -> bool {
        use dross_rt::protocol::block::{is_reset_reply, reset_request};
        self.flushing = false;
        let nonce = sys::clock() ^ 0x9e37_79b9_7f4a_7c15;
        if sys::channel_write(self.ch, &reset_request(nonce), &[]).is_err() {
            return false;
        }
        let deadline = sys::after_ms(5_000);
        let mut reply = [0u8; 32];
        let mut handles = [Handle(0); 1];
        while let Ok((n, nh)) = sys::channel_read(self.ch, &mut reply, &mut handles, deadline) {
            for &handle in &handles[..nh] { let _ = sys::close(handle); }
            if is_reset_reply(&reply[..n], nonce) {
                return true;
            }
        }
        false
    }
    /// The provider's answer to the request outstanding: an 8-byte status. Anything else is an answer from a provider
    /// run that has gone, to an INFO or GENERATION asked again (see `strays`): dropped. A longer message must never
    /// be left waiting, or every later status read would fail on it for good.
    fn status(&mut self, deadline: u64) -> Result<i64, dross_rt::Error> {
        let mut reply = [0u8; 32];
        let mut handles = [Handle(0); 1];
        let mut waited = 0;
        loop {
            // A forever wait in slices, so a provider that never answers shows in the log.
            let slice = if deadline == dross_rt::FOREVER { sys::after_ms(5_000) } else { deadline };
            let (n, nh) = match sys::channel_read(self.ch, &mut reply, &mut handles, slice) {
                Err(dross_rt::Error::TimedOut) if deadline == dross_rt::FOREVER => {
                    waited += 5;
                    println!("waiting {waited} s for the disk's provider to answer");
                    continue;
                }
                result => result?,
            };
            for &handle in &handles[..nh] { let _ = sys::close(handle); }
            if n == 8 && nh == 0 {
                return Ok(i64::from_le_bytes(reply[..8].try_into().unwrap()));
            }
            println!("a stray answer of {n} bytes from the disk's provider: dropped");
        }
    }
    /// Messages waiting when no request is outstanding are strays: a provider run that started after a crash
    /// (`service` lines, DRIVER-RESTART.md) sends ESTALE unasked, because its last run may have taken a request and
    /// never answered it, and the client would wait for good; it also answers ESTALE to any request the last run left
    /// queued. All of them are taken here; true if one was ESTALE.
    fn strays(ch: Handle) -> bool {
        let mut stale = false;
        let mut reply = [0u8; 32];
        let mut handles = [Handle(0); 1];
        while let Ok((n, nh)) = sys::channel_read(ch, &mut reply, &mut handles, 0) {
            for &handle in &handles[..nh] { let _ = sys::close(handle); }
            stale |= n == 8 && i64::from_le_bytes(reply[..8].try_into().unwrap()) == ESTALE;
        }
        stale
    }
    /// The outstanding flush, if it has finished. True if it just did.
    fn poll_flush(&mut self) -> bool {
        if !self.flushing {
            return false;
        }
        let read = self.status(0);
        if matches!(read, Err(dross_rt::Error::TimedOut | dross_rt::Error::ShouldWait)) {
            return false;
        }
        self.flushing = false;
        let _ = self.flush_done(read.ok());
        true
    }
    fn flush_done(&mut self, status: Option<i64>) -> Result<(), i64> {
        self.flush_ended = sys::clock();
        let status = status.unwrap_or(-5);
        // Lost with the provider's run: `recover` sends it again; the file system isn't told.
        if status == ESTALE {
            self.stale = true;
            self.reflush = true;
            return Err(-ESTALE);
        }
        self.stale |= status == ESTALE;
        if status < 0 {
            println!("fsd: block flush failed ({status})");
            unsafe { lwext4::oscar_flush_failed(-status as i32) };
            return Err(-status);
        }
        self.flushed = self.flushes;
        Ok(())
    }
    fn command(&mut self, op: u8, lba: u64, count: u32) -> Result<(), i64> {
        self.settle()?;
        if op == 2 && !self.confirmed() {
            return Err(30);
        }
        self.commanded = sys::clock();
        let mut request = alloc::vec![op];
        if op != 3 {
            request.extend_from_slice(&lba.to_le_bytes());
            request.extend_from_slice(&count.to_le_bytes());
        }
        sys::channel_write(self.ch, &request, &[]).map_err(|_| 5)?;
        let e = self.status(dross_rt::FOREVER).map_err(|_| 5)?;
        self.stale |= e == ESTALE;
        if e == ESTALE {
            self.window_generation = None;
        }
        if e < 0 { Err(-e) } else { Ok(()) }
    }
    /// Whether the window held is confirmed as the provider's current one (`window_generation`), asking GENERATION once
    /// if it isn't yet. A write needs it.
    fn confirmed(&mut self) -> bool {
        if self.stale {
            self.window_generation = None;
        }
        if self.window_generation.is_none() && !self.stale {
            self.window_generation = self.generation();
        }
        if self.window_generation.is_none() && !self.unconfirmed_logged {
            self.unconfirmed_logged = true;
            println!("the disk's provider has not confirmed its window (no GENERATION): writing nothing until it does");
        }
        self.window_generation.is_some()
    }
    fn blocks(
        &mut self,
        write: bool,
        lba: u64,
        count: u32,
        buf: *mut u8,
        len: usize,
    ) -> Result<(), i64> {
        let size = self.block_size;
        let end = lba
            .checked_add(count as u64)
            .and_then(|v| v.checked_mul(size))
            .ok_or(22)?;
        if end > self.len || len != (count as u64 * size) as usize {
            return Err(22);
        }
        if write && self.failed {
            return Err(5);
        }
        self.cached = None;
        let block = lba + self.start / size;
        let result = if !write && self.read_cached(block, buf, len).is_ok() { Ok(()) } else { self.uncached(write, block, buf, len) };
        // The superblock (bytes 1024-2047 of the filesystem) as the disk now holds it.
        let first = lba * size;
        if result.is_ok() && first <= 1024 && end >= 2048 {
            // SAFETY: lwext4's buffer of `len` bytes covers the superblock.
            let sb = unsafe { core::slice::from_raw_parts(buf.add((1024 - first) as usize), 1024) };
            self.superblock = Some(superblock_fields(sb));
        }
        result
    }
    /// A read through the cache, in whole chunks. An error may be from a part nobody asked for.
    fn read_cached(&mut self, mut block: u64, buf: *mut u8, len: usize) -> Result<(), i64> {
        let size = self.block_size;
        let per_chunk = cache::CHUNK / size;
        if per_chunk == 0 {
            return Err(22);
        }
        let per_window = self.window.len() as u64 / cache::CHUNK;
        let mut at = 0;
        while at < len {
            let chunk = block / per_chunk;
            let skip = (block % per_chunk * size) as usize;
            if let Some(memory) = self.cache.get(chunk) {
                let n = (len - at).min(cache::CHUNK as usize - skip);
                // SAFETY: a whole chunk, and the read callback supplies an exclusive output buffer.
                unsafe { core::ptr::copy_nonoverlapping(memory.add(skip), buf.add(at), n) };
                at += n;
                block += n as u64 / size;
                continue;
            }
            let wanted = (len - at + skip).div_ceil(cache::CHUNK as usize) as u64;
            let mut chunks = 1;
            while chunks < wanted.min(per_window) && !self.cache.holds(chunk + chunks) {
                chunks += 1;
            }
            let count = chunks * per_chunk;
            if (chunk + chunks).checked_mul(per_chunk).is_none_or(|end| end > self.blocks) {
                return Err(22);
            }
            match self.command(1, chunk * per_chunk, count as u32) {
                Err(e) if e == -ESTALE && self.recover() => self.command(1, chunk * per_chunk, count as u32)?,
                other => other?,
            }
            let window = self.window.as_ptr();
            for i in 0..chunks {
                // SAFETY: `chunks` chunks fit in the window, which was just read into.
                self.cache.put(chunk + i, unsafe { window.add((i * cache::CHUNK) as usize) });
            }
            let n = (len - at).min((chunks * cache::CHUNK) as usize - skip);
            // SAFETY: within the window, and as above.
            unsafe { core::ptr::copy_nonoverlapping(window.add(skip), buf.add(at), n) };
            at += n;
            block += n as u64 / size;
        }
        Ok(())
    }
    fn uncached(&mut self, write: bool, mut block: u64, buf: *mut u8, len: usize) -> Result<(), i64> {
        let size = self.block_size;
        let mut at = 0;
        while at < len {
            let n = (len - at).min(self.window.len());
            let count = (n / size as usize) as u32;
            // Once more after a provider restart (`recover`): its new window gets the bytes again.
            let mut again = false;
            let result = loop {
                if write {
                    // The window doesn't change under a command.
                    match self.settle() {
                        Err(e) if e == -ESTALE && !again && self.recover() => { again = true; continue; }
                        other => other?,
                    }
                    // SAFETY: lwext4 supplies a readable buffer of `len` bytes.
                    // Do not create a mutable slice for write-source memory.
                    unsafe { core::ptr::copy_nonoverlapping(buf.add(at), self.window.as_mut_ptr(), n) };
                }
                match self.command(if write { 2 } else { 1 }, block, count) {
                    Err(e) if e == -ESTALE && !again && self.recover() => again = true,
                    result => break result,
                }
            };
            if write {
                self.cache_wrote(block, n, result.is_ok());
            }
            if let Err(e) = result {
                if write {
                    self.failed = true
                }
                return Err(e);
            }
            if !write {
                // SAFETY: the read callback supplies an exclusive output buffer.
                unsafe { core::ptr::copy_nonoverlapping(self.window.as_ptr(), buf.add(at), n) };
            }
            at += n;
            block += count as u64;
        }
        Ok(())
    }
    /// The window's first `n` bytes were written at `block`, or may have been.
    fn cache_wrote(&mut self, block: u64, n: usize, written: bool) {
        let size = self.block_size;
        let per_chunk = cache::CHUNK / size;
        if per_chunk == 0 {
            return;
        }
        let mut done = 0;
        while done < n {
            let at = block + done as u64 / size;
            let offset = (at % per_chunk * size) as usize;
            let part = (n - done).min(cache::CHUNK as usize - offset);
            if written {
                // SAFETY: `done + part` is within the window.
                self.cache.wrote(at / per_chunk, offset, unsafe { self.window.as_ptr().add(done) }, part);
            } else {
                self.cache.forget(at / per_chunk);
            }
            done += part;
        }
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn fsd_blocks(write: i32, at: u64, count: u32, buf: *mut u8) -> i32 {
    let disk = DISK.load(Ordering::Relaxed);
    if disk.is_null() {
        return 19;
    }
    let d = unsafe { &mut *disk };
    let Some(len) = (count as usize).checked_mul(d.block_size as usize) else {
        return 22;
    };
    d.blocks(write != 0, at, count, buf, len).err().unwrap_or(0) as i32
}
/// How much a writable mount queues (c/adapter.c), pinned for the mount's life: a 32nd of the machine's memory, as a
/// power of two from 2 MiB to 32 MiB, or to 8 MiB on a 32-bit machine, which has at most 512 MiB. From 1 GiB up that is
/// 32 MiB, as before. The 112 MB VAIO's is 2 MiB: at 8 MiB the queue with its run buffer and tables pinned 9.7 MiB of
/// fsd's 18.9, of which a desktop session touched about 1 MiB (results/vaio-c1msx-slim-20261212).
#[unsafe(no_mangle)]
extern "C" fn fsd_queue_bytes() -> usize {
    queue_bytes(sys::memory_total(), cfg!(target_pointer_width = "32"))
}
fn queue_bytes(memory: u64, small: bool) -> usize {
    let most: u64 = if small { 8 << 20 } else { 32 << 20 };
    let share = (memory / 32).clamp(2 << 20, most);
    1 << (63 - share.leading_zeros())
}
/// How much lwext4's cache of metadata blocks keeps (c/adapter.c, ext4_port_cache_blocks): a 64th of the machine's
/// memory, up to the build's CACHE_BLOCKS (32 MiB, or 4 MiB on 32-bit), which machines from 2 GiB (256 MiB) up keep as
/// before. The 112 MB VAIO's is 1.75 MiB, 448 blocks: a desktop session with two apps opened and closed used 180.
#[unsafe(no_mangle)]
extern "C" fn fsd_cache_bytes() -> usize {
    usize::try_from(sys::memory_total() / 64).unwrap_or(usize::MAX)
}
/// The memory the adapter queues writes in: more than this process's heap should hold, and only writable mounts use it.
#[unsafe(no_mangle)]
unsafe extern "C" fn fsd_queue_memory(bytes: usize) -> *mut core::ffi::c_void {
    let bytes = (bytes as u64 + 4095) & !4095;
    let Ok(memory) = sys::mem_create(bytes, 0) else { return core::ptr::null_mut() };
    match sys::vm_map(memory, 0, bytes, 0, vm::READ | vm::WRITE) {
        Ok(at) => at as *mut core::ffi::c_void,
        Err(_) => core::ptr::null_mut(),
    }
}
/// When the machine booted, in seconds of Unix time, from `%epoch`.
static EPOCH: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
#[unsafe(no_mangle)]
extern "C" fn fsd_now_ns() -> u64 {
    match EPOCH.load(Ordering::Relaxed) {
        0 => 0,
        epoch => epoch * 1_000_000_000 + sys::clock(),
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn fsd_flush_begin() -> i32 {
    let disk = DISK.load(Ordering::Relaxed);
    if disk.is_null() {
        return 19;
    }
    unsafe { &mut *disk }.flush_begin().err().unwrap_or(0) as i32
}
#[unsafe(no_mangle)]
unsafe extern "C" fn fsd_flush_wait() -> i32 {
    let disk = DISK.load(Ordering::Relaxed);
    if disk.is_null() {
        return 19;
    }
    let disk = unsafe { &mut *disk };
    match disk.settle() {
        Err(e) if e == -ESTALE && disk.recover() => 0,
        result => result.err().unwrap_or(0) as i32,
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn fsd_integrity(file: *const core::ffi::c_char, line: u32) {
    let file = unsafe { core::ffi::CStr::from_ptr(file) }
        .to_str()
        .unwrap_or("unknown");
    println!("metadata checksum failed at {}:{}", file, line);
}
/// A filesystem UUID in its text form, as the superblock stores it.
/// A GPT GUID as tools print it: the first three fields little-endian.
fn guid_text(b: &[u8]) -> alloc::string::String {
    alloc::format!("{:02X}{:02X}{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
        b[3], b[2], b[1], b[0], b[5], b[4], b[7], b[6], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15])
}

fn parse_uuid(text: &str) -> Option<[u8; 16]> {
    let digits: Vec<u8> = text.bytes().filter(|b| *b != b'-').collect();
    if digits.len() != 32 {
        return None;
    }
    let mut uuid = [0u8; 16];
    for (i, pair) in digits.as_chunks::<2>().0.iter().enumerate() {
        let digit = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
        uuid[i] = digit(pair[0])? << 4 | digit(pair[1])?;
    }
    Some(uuid)
}

fn check(code: i32) -> Result<(), i64> {
    let code = if code == 0 {
        unsafe { lwext4::oscar_error() }
    } else {
        code
    };
    if code == 0 {
        Ok(())
    } else {
        Err(-(code as i64))
    }
}
fn path(bytes: &[u8]) -> Result<CString, i64> {
    let s = core::str::from_utf8(bytes).map_err(|_| -22)?;
    if !s.starts_with('/') || s.split('/').any(|v| v == "..") || bytes.len() > 4096 {
        return Err(-22);
    }
    CString::new(bytes).map_err(|_| -22)
}
/// A path from the Linux side: as `path`, and a private store (Wi-Fi's networks, Bluetooth's pairings, settingsd's
/// settings) isn't there, so a Linux program, root's shell among them, can't read or change it.
fn unix_path(bytes: &[u8]) -> Result<CString, i64> {
    let p = path(bytes)?;
    if native::private(p.to_str().map_err(|_| -22)?) {
        return Err(-2);
    }
    Ok(p)
}
/// The mode at a path, for what is there rather than what it links to.
/// `%link=NEW:OLD,...`: a disk laid out before every platform had one layout (desktop/APPS.md) gets a link at each
/// shared name, at the disk's root, to the folder it has. Nothing moves, so an older image that reads the old folders
/// still finds them. Every link is checked first: NEW a single name at the root, OLD a folder (not a link). NEW already
/// a link, or already a folder, needs nothing; so does OLD absent. Anything else and nothing changes, and the log says
/// so; each link made is logged too.
fn link_layout(links: &str, readonly: bool) {
    const S_IFMT: u32 = 0o170000;
    const S_IFDIR: u32 = 0o040000;
    const S_IFLNK: u32 = 0o120000;
    const ENOENT: i64 = -2;
    let mut due = Vec::new();
    let mut kept = Vec::new();
    let mut problems = 0;
    for pair in links.split(',').filter(|pair| !pair.is_empty()) {
        let Some((Ok(new), Ok(old), name, target)) = pair
            .split_once(':')
            .map(|(name, target)| (path(name.as_bytes()), path(target.as_bytes()), name, target))
        else {
            println!("layout: {pair} is not NEW:OLD with absolute paths");
            problems += 1;
            continue;
        };
        if name.len() < 2 || name[1..].contains('/') {
            println!("layout: {name} is not a name at the disk's root");
            problems += 1;
            continue;
        }
        if let Some((folder, _)) = target.rsplit_once('/').filter(|(folder, _)| !folder.is_empty()) {
            kept.push(folder);
        }
        match (stat_mode(&new), stat_mode(&old)) {
            (Ok(mode), _) if mode & S_IFMT == S_IFLNK || mode & S_IFMT == S_IFDIR => {}
            (Ok(mode), _) => {
                println!("layout: {name} is there and is neither a folder nor a link (mode {mode:o})");
                problems += 1;
            }
            (Err(ENOENT), Err(ENOENT)) => {}
            (Err(ENOENT), Ok(mode)) if mode & S_IFMT == S_IFDIR => due.push((name, target, new)),
            (Err(ENOENT), Ok(mode)) => {
                println!("layout: {target} is not a folder (mode {mode:o})");
                problems += 1;
            }
            (Err(ENOENT), Err(e)) | (Err(e), _) => {
                println!("layout: {name} or {target}: error {e}");
                problems += 1;
            }
        }
    }
    kept.sort_unstable();
    kept.dedup();
    let kept = kept.join(", ");
    if problems > 0 {
        println!("layout: {problems} unexpected; nothing changed, files left in place under {kept}");
        return;
    }
    if !due.is_empty() && readonly {
        println!("layout: {} links to make, but the disk is read-only; files left in place under {kept}", due.len());
        return;
    }
    for (name, target, new) in due {
        // Relative, so the link also leads there from the Linux side, where the disk is at /disk.
        let Ok(relative) = CString::new(&target[1..]) else { return };
        let _ = unsafe { lwext4::oscar_end_run() };
        match check(unsafe { lwext4::oscar_symlink(new.as_ptr(), relative.as_ptr()) }) {
            Ok(()) => println!("layout: {name} now leads to {target}"),
            Err(e) => {
                println!("layout: linking {name} to {target} failed (error {e}); files left in place under {kept}");
                return;
            }
        }
    }
}

/// A root given by a link at the disk's root (`%link`) is served from the folder the link leads to; any other root as
/// given. The folder must be a folder, not another link.
fn resolved_root(root: &str) -> String {
    const S_IFMT: u32 = 0o170000;
    const S_IFLNK: u32 = 0o120000;
    let Ok(name) = path(root.as_bytes()) else { return String::from(root) };
    if !stat_mode(&name).is_ok_and(|mode| mode & S_IFMT == S_IFLNK) {
        return String::from(root);
    }
    let mut buffer = [0u8; 512];
    let mut done = 0usize;
    if check(unsafe { lwext4::oscar_readlink(name.as_ptr(), buffer.as_mut_ptr().cast(), buffer.len(), &mut done) }).is_err() {
        return String::from(root);
    }
    let Ok(target) = core::str::from_utf8(&buffer[..done.min(buffer.len())]) else { return String::from(root) };
    let folder = root.rsplit_once('/').map_or("", |(folder, _)| folder);
    let full = if target.starts_with('/') { String::from(target) } else { alloc::format!("{folder}/{target}") };
    println!("layout: {root} is served from {full}");
    full
}

fn stat_mode(p: &CString) -> Result<u32, i64> {
    Ok(stat(p)?.mode)
}
fn stat(p: &CString) -> Result<Stat, i64> {
    let mut s = Stat::default();
    check(unsafe { lwext4::oscar_stat(p.as_ptr(), &mut s) })?;
    Ok(s)
}
fn list(p: &CString, cookie: u64, unix: bool) -> Result<Vec<u8>, i64> {
    check(unsafe { lwext4::oscar_dir_open(p.as_ptr()) })?;
    let result = (|| {
        let mut out = 0i64.to_le_bytes().to_vec();
        out.extend_from_slice(&0u64.to_le_bytes());
        // The cookie is where the last entry returned ended, in the directory. Removing an entry moves no other, as a
        // count of them would.
        let mut last = cookie;
        loop {
            let next = unsafe { lwext4::oscar_dir_next() };
            if next.is_null() {
                break;
            }
            let e = unsafe { &*next };
            let name = &e.name[..e.name_length as usize];
            let end = unsafe { lwext4::oscar_dir_tell() };
            if name == b"." || name == b".." || end <= cookie {
                continue;
            }
            let full = CString::new(alloc::format!(
                "{}/{}",
                p.to_str().map_err(|_| -22)?.trim_end_matches('/'),
                core::str::from_utf8(name).map_err(|_| -22)?
            ))
            .map_err(|_| -22)?;
            if unix && native::private(full.to_str().map_err(|_| -22)?) {
                last = end;
                continue;
            }
            let mut s = lwext4::Info::default();
            check(unsafe { lwext4::oscar_inode_info(e.inode, &mut s) })?;
            let mut target = Vec::new();
            if s.mode & 0o170000 == 0o120000 {
                target.resize(4096, 0);
                let mut n = 0;
                check(unsafe {
                    lwext4::oscar_readlink(
                        full.as_ptr(),
                        target.as_mut_ptr().cast(),
                        target.len(),
                        &mut n,
                    )
                })?;
                target.truncate(n);
            }
            if out.len() + 40 + name.len() + target.len() > REPLY_MAX {
                out[8..16].copy_from_slice(&last.to_le_bytes());
                break;
            }
            out.extend_from_slice(&s.mode.to_le_bytes());
            out.extend_from_slice(&s.uid.to_le_bytes());
            out.extend_from_slice(&s.gid.to_le_bytes());
            out.extend_from_slice(&s.size.to_le_bytes());
            out.extend_from_slice(&s.mtime.to_le_bytes());
            out.extend_from_slice(&(e.inode as u64).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&(target.len() as u16).to_le_bytes());
            out.extend_from_slice(name);
            out.extend_from_slice(&target);
            last = end;
        }
        Ok(out)
    })();
    let closed = check(unsafe { lwext4::oscar_dir_close() });
    result.and_then(|v| closed.map(|_| v))
}
fn file_info(fd: i32) -> Result<lwext4::Info, i64> {
    let mut info = lwext4::Info::default();
    check(unsafe { lwext4::oscar_fd_info(fd, &mut info) })?;
    Ok(info)
}
fn encode_info(info: lwext4::Info, out: &mut Vec<u8>) {
    for v in [info.inode, info.size, info.atime, info.mtime, info.ctime] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for v in [info.mode, info.uid, info.gid, info.links] {
        out.extend_from_slice(&v.to_le_bytes());
    }
}
/// A file on its way into a memory object.
struct Snapshot {
    fd: i32,
    size: u64,
    off: u64,
    /// The object and where it is mapped here, once the first step has made them.
    memory: Option<(Handle, u64, u64)>,
}
impl Snapshot {
    fn new(fd: i32) -> Result<Snapshot, i64> {
        Ok(Snapshot { fd, size: file_info(fd)?.size, off: 0, memory: None })
    }
    /// The memory object for a file of `size` bytes, mapped here.
    fn allocate(size: u64) -> Result<(Handle, u64, u64), i64> {
        let bytes = (size.checked_add(4095).ok_or(-27)? & !4095).max(4096);
        let mem = sys::mem_create(bytes, 0).map_err(|_| -12)?;
        match sys::vm_map(mem, 0, bytes, 0, vm::READ | vm::WRITE) {
            Ok(at) => Ok((mem, at, bytes)),
            Err(_) => {
                let _ = sys::close(mem);
                Err(-12)
            }
        }
    }
    /// Reads the next megabyte; true when the whole file has been read.
    fn step(&mut self) -> Result<bool, i64> {
        let at = match self.memory {
            Some((_, at, _)) => at,
            None => {
                let memory = Self::allocate(self.size)?;
                self.memory = Some(memory);
                memory.1
            }
        };
        if self.off == self.size {
            return Ok(true);
        }
        let n = (self.size - self.off).min(1 << 20) as usize;
        let mut done = 0;
        check(unsafe { lwext4::oscar_fd_read(self.fd, self.off, (at + self.off) as *mut _, n, &mut done) })?;
        if done != n {
            return Err(-5);
        }
        self.off += n as u64;
        Ok(self.off == self.size)
    }
    /// The reply carrying the object.
    fn finish(mut self) -> Result<(Vec<u8>, Handle), i64> {
        let (mem, at, bytes) = self.memory.take().ok_or(-5)?;
        if let Err(e) = sys::vm_unmap(at, bytes).map_err(|_| -5) {
            let _ = sys::close(mem);
            return Err(e);
        }
        let mut out = 0i64.to_le_bytes().to_vec();
        out.extend_from_slice(&self.size.to_le_bytes());
        Ok((out, mem))
    }
}
impl Drop for Snapshot {
    fn drop(&mut self) {
        if let Some((mem, at, bytes)) = self.memory.take() {
            let _ = sys::vm_unmap(at, bytes);
            let _ = sys::close(mem);
        }
    }
}
fn snapshot_file(fd: i32) -> Result<(Vec<u8>, Handle), i64> {
    let mut snapshot = Snapshot::new(fd)?;
    while !snapshot.step()? {}
    snapshot.finish()
}
/// A thread making a large file's memory object: the kernel takes half a second to zero 5 GiB, and the main thread
/// has requests to serve meanwhile. `done` hands `result` over.
struct Allocating {
    size: u64,
    wake: Handle,
    thread: Handle,
    done: core::sync::atomic::AtomicBool,
    result: core::cell::UnsafeCell<Result<(Handle, u64, u64), i64>>,
}
extern "C" fn allocating(allocation: *const Allocating) -> ! {
    // SAFETY: the main thread keeps this alive until `done`, and leaves `result` alone until then.
    let a = unsafe { &*allocation };
    unsafe { *a.result.get() = Snapshot::allocate(a.size) };
    a.done.store(true, Ordering::Release);
    let _ = sys::notify_signal(a.wake, 1);
    sys::thread_exit()
}
/// A SNAPSHOT_ON request in progress: it gets a turn between other requests, whose reply goes on its own channel.
struct Background {
    ch: Handle,
    snapshot: Snapshot,
    allocating: Option<Box<Allocating>>,
}
#[derive(PartialEq)]
enum Turn {
    /// Nothing to do until the notification `wake`.
    Waiting,
    Reading,
    Over,
}
impl Background {
    fn start(ch: Handle, p: &CString, wake: Handle) -> Result<Background, i64> {
        let mut fd = 0;
        check(unsafe { lwext4::oscar_open(p.as_ptr(), 0, &mut fd) })?;
        let snapshot = match Snapshot::new(fd) {
            Ok(snapshot) => snapshot,
            Err(e) => {
                let _ = unsafe { lwext4::oscar_close(fd) };
                return Err(e);
            }
        };
        let mut a = Box::new(Allocating { size: snapshot.size, wake, thread: Handle(0), done: false.into(), result: Err(-5).into() });
        // Without a thread, the first step allocates.
        let allocating = match sys::thread_start(allocating as *const () as u64, &*a as *const Allocating as u64, u64::MAX, 64 << 10) {
            Ok(thread) => { a.thread = thread; Some(a) }
            Err(_) => None,
        };
        Ok(Background { ch, snapshot, allocating })
    }
    fn turn(&mut self) -> Turn {
        if let Some(a) = &self.allocating {
            if !a.done.load(Ordering::Acquire) {
                return Turn::Waiting;
            }
            let _ = sys::close(a.thread);
            // SAFETY: `done`: the thread has finished with it.
            let result = core::mem::replace(unsafe { &mut *a.result.get() }, Err(-5));
            self.allocating = None;
            match result {
                Ok(memory) => self.snapshot.memory = Some(memory),
                Err(e) => {
                    let _ = sys::channel_write(self.ch, &e.to_le_bytes(), &[]);
                    return Turn::Over;
                }
            }
        }
        // The kernel closes its end when the thread waiting for this reply is killed.
        if matches!(sys::channel_read(self.ch, &mut [], &mut [], 0), Err(e) if !matches!(e, dross_rt::Error::TimedOut | dross_rt::Error::ShouldWait)) {
            return Turn::Over;
        }
        match self.snapshot.step() {
            Ok(false) => Turn::Reading,
            Ok(true) => {
                let empty = Snapshot { fd: self.snapshot.fd, size: 0, off: 0, memory: None };
                match core::mem::replace(&mut self.snapshot, empty).finish() {
                    Ok((out, mem)) => {
                        if sys::channel_write(self.ch, &out, &[mem]).is_err() {
                            let _ = sys::close(mem);
                        }
                    }
                    Err(e) => { let _ = sys::channel_write(self.ch, &e.to_le_bytes(), &[]); }
                }
                Turn::Over
            }
            Err(e) => {
                let _ = sys::channel_write(self.ch, &e.to_le_bytes(), &[]);
                Turn::Over
            }
        }
    }
    fn close(mut self) -> i64 {
        // Only at exit: a thread still allocating keeps using this.
        core::mem::forget(self.allocating.take());
        let result = check(unsafe { lwext4::oscar_close(self.snapshot.fd) }).err().unwrap_or(0);
        let _ = sys::close(self.ch);
        result
    }
}
fn snapshot(p: &CString) -> Result<(Vec<u8>, Handle), i64> {
    let mut fd = 0;
    check(unsafe { lwext4::oscar_open(p.as_ptr(), 0, &mut fd) })?;
    let result = snapshot_file(fd);
    let closed = check(unsafe { lwext4::oscar_close(fd) });
    match (result, closed) {
        (Ok((_, h)), Err(e)) => {
            let _ = sys::close(h);
            Err(e)
        }
        (Ok(v), Ok(())) => Ok(v),
        (Err(e), _) => Err(e),
    }
}
/// A file's memory, one object per inode, while anything maps it or may soon. It starts empty: a program touching it
/// faults, the kernel asks here, and the cluster is read from the file between other requests. What has been loaded
/// equals the file (past its end, zero), so nothing that maps it ever needs to be told the file changed: writes go to
/// both. What programs store in it reaches the file on sync, every 5 s and at the last unmap.
struct Mapped {
    inode: u64,
    /// Names its parts to the kernel.
    uid: u64,
    /// fsd's own description of the file, which keeps it open.
    fd: i32,
    parts: Vec<Part>,
    capacity: u64,
    size: u64,
    /// Waiting for its memory: their channels.
    waiting: Vec<Handle>,
    /// How many channels hold it (`Client::mapped`).
    holders: usize,
    /// Mappings may write. Hashes of what's loaded, as the file has it, are what shows a store, without page tables.
    writes: bool,
    /// Loaded chunks yet to hash, after a first writable mapping: part, chunk. Those waiting wait for this too.
    hashing: Option<(usize, usize)>,
    /// A program reading along: where it last asked, and what to read ahead of it.
    last_asked: u64,
    ahead: (u64, u64),
}
struct Part {
    memory: Handle,
    at: u64,
    start: u64,
    bytes: u64,
    /// A bit per cluster, counted from the part's start, as the kernel counts them.
    ready: Vec<u64>,
    /// Per chunk, when mappings may write.
    hashes: Vec<u64>,
}
const CLUSTER: u64 = dross_abi::PAGER_CLUSTER;
const CHUNK: u64 = 64 << 10;
/// Growing by more than the need leaves room for the next growth, so a file growing a bit at a time stays a few parts.
const GROW_MIN: u64 = 1 << 20;
const GROW_MAX: u64 = 64 << 20;
/// How far ahead of a program reading along to read. What is read ahead stays until the file's last unmap, so a 32-bit
/// machine, which may have 112 MB in all (the Sony VAIO C1MSX), reads less of it.
#[cfg(target_pointer_width = "64")]
const READ_AHEAD: u64 = 32 << 20;
#[cfg(target_pointer_width = "32")]
const READ_AHEAD: u64 = 2 << 20;
fn chunk_hash(at: *const u8, bytes: usize) -> u64 {
    let mut h = 0x9e37_79b9_7f4a_7c15u64 ^ bytes as u64;
    let mut i = 0;
    while i + 8 <= bytes {
        // SAFETY: inside a mapping of this process. Programs may be changing it: any value will do, a change shows next time.
        let w = unsafe { at.add(i).cast::<u64>().read_volatile() };
        h = (h ^ w).wrapping_mul(0xff51_afd7_ed55_8ccd);
        h ^= h >> 32;
        i += 8;
    }
    while i < bytes {
        h = (h ^ unsafe { at.add(i).read_volatile() } as u64).wrapping_mul(0xff51_afd7_ed55_8ccd);
        i += 1;
    }
    h
}
impl Part {
    fn clusters(&self) -> u64 { self.bytes.div_ceil(CLUSTER) }
    fn is_ready(&self, cluster: u64) -> bool { self.ready[(cluster / 64) as usize] & 1 << (cluster % 64) != 0 }
    fn chunks(&self) -> usize { self.bytes.div_ceil(CHUNK) as usize }
    fn chunk_ready(&self, chunk: usize) -> bool { self.is_ready(chunk as u64 * CHUNK / CLUSTER) }
    fn hash_chunk(&mut self, chunk: usize) {
        let off = chunk as u64 * CHUNK;
        self.hashes[chunk] = chunk_hash((self.at + off) as *const u8, CHUNK.min(self.bytes - off) as usize);
    }
}
impl Mapped {
    fn part_of(&self, off: u64) -> Option<usize> {
        self.parts.iter().position(|p| off >= p.start && off < p.start + p.bytes)
    }
    /// Where loaded bytes at `off` are here, and how many follow in one loaded piece. None: not loaded.
    fn loaded(&self, off: u64, len: u64) -> Option<(*mut u8, u64)> {
        let part = &self.parts[self.part_of(off)?];
        let inner = off - part.start;
        if !part.is_ready(inner / CLUSTER) { return None; }
        let cluster_end = (inner / CLUSTER + 1) * CLUSTER;
        Some(((part.at + inner) as *mut u8, len.min(cluster_end.min(part.bytes) - inner)))
    }
    fn add_part(&mut self, bytes: u64, pager: Handle) -> Result<(), i64> {
        let id = self.uid << 16 | self.parts.len() as u64;
        self.parts.try_reserve(1).map_err(|_| -12)?;
        let memory = sys::mem_create_paged(bytes, pager, id).map_err(|_| -12)?;
        let at = match sys::vm_map(memory, 0, bytes, 0, vm::READ | vm::WRITE) {
            Ok(at) => at,
            Err(_) => {
                let _ = sys::close(memory);
                return Err(-12);
            }
        };
        let mut part = Part { memory, at, start: self.capacity, bytes, ready: Vec::new(), hashes: Vec::new() };
        let words = part.clusters().div_ceil(64) as usize;
        part.ready.try_reserve_exact(words).map_err(|_| -12)?;
        part.ready.resize(words, 0);
        if self.writes {
            part.hashes.try_reserve_exact(part.chunks()).map_err(|_| -12)?;
            part.hashes.resize(part.chunks(), 0);
        }
        self.parts.push(part);
        self.capacity += bytes;
        Ok(())
    }
    /// Reads a cluster into memory, unless it is there already.
    fn load(&mut self, index: usize, cluster: u64, scratch: &mut [u8]) -> Result<(), i64> {
        let size = self.size;
        let fd = self.fd;
        let writes = self.writes;
        let part = self.parts.get_mut(index).ok_or(-22)?;
        if cluster >= part.clusters() { return Err(-22); }
        if part.is_ready(cluster) { return Ok(()); }
        let inner = cluster * CLUSTER;
        let n = CLUSTER.min(part.bytes - inner) as usize;
        let off = part.start + inner;
        let want = (n as u64).min(size.saturating_sub(off)) as usize;
        let mut done = 0;
        if want != 0 {
            check(unsafe { lwext4::oscar_fd_read(fd, off, scratch.as_mut_ptr().cast(), want, &mut done) })?;
            if done != want { return Err(-5); }
        }
        scratch[want..n].fill(0);
        // Before anyone can store in it: a store hashed as the file's would never reach the file.
        if writes {
            for chunk in (inner / CHUNK) as usize..((inner + n as u64).div_ceil(CHUNK)) as usize {
                let from = chunk as u64 * CHUNK - inner;
                part.hashes[chunk] = chunk_hash(scratch[from as usize..].as_ptr(), CHUNK.min(n as u64 - from) as usize);
            }
        }
        sys::mem_supply(part.memory, inner, &scratch[..n]).map_err(|_| -12)?;
        part.ready[(cluster / 64) as usize] |= 1 << (cluster % 64);
        Ok(())
    }
    /// The next of what's left to do before those waiting can have it: true when that's nothing.
    fn step_hashing(&mut self) -> bool {
        let Some((mut index, mut chunk)) = self.hashing else { return true };
        let mut budget = 256;
        while index < self.parts.len() {
            let part = &mut self.parts[index];
            while chunk < part.chunks() {
                if part.chunk_ready(chunk) {
                    part.hash_chunk(chunk);
                    budget -= 1;
                }
                chunk += 1;
                if budget == 0 {
                    self.hashing = Some((index, chunk));
                    return false;
                }
            }
            index += 1;
            chunk = 0;
        }
        self.hashing = None;
        true
    }
    /// A program asked for this cluster: reads on ahead if it is reading along.
    fn asked(&mut self, off: u64) {
        let along = off == 0 || off == self.last_asked + CLUSTER || (off >= self.ahead.0.saturating_sub(READ_AHEAD) && off <= self.ahead.1);
        self.last_asked = off;
        if along {
            self.ahead = ((off + CLUSTER).max(self.ahead.0), (off + READ_AHEAD).min(self.capacity).min(self.size.next_multiple_of(CLUSTER)));
        }
    }
    /// A cluster of read-ahead; false when there is none to do.
    fn step_ahead(&mut self, scratch: &mut [u8]) -> bool {
        while self.ahead.0 < self.ahead.1 {
            let off = self.ahead.0;
            let Some(index) = self.part_of(off) else { self.ahead.0 = self.ahead.1; return false };
            let cluster = (off - self.parts[index].start) / CLUSTER;
            self.ahead.0 = self.parts[index].start + (cluster + 1) * CLUSTER;
            if !self.parts[index].is_ready(cluster) {
                // A failure here is for a program to meet, if it ever gets here.
                return self.load(index, cluster, scratch).is_ok();
            }
        }
        false
    }
    /// A write to the file: the same bytes here, where loaded.
    fn wrote(&mut self, off: u64, data: *const u8, len: u64) {
        self.size = self.size.max(off + len);
        let mut at = off;
        let end = off + len;
        while at < end {
            let Some(index) = self.part_of(at) else { return };
            let part = &self.parts[index];
            let inner = at - part.start;
            let n = (end - at).min((inner / CLUSTER + 1) * CLUSTER - inner).min(part.bytes - inner);
            if part.is_ready(inner / CLUSTER) {
                // SAFETY: `data` has `len` bytes, the part is mapped here.
                unsafe { core::ptr::copy_nonoverlapping(data.add((at - off) as usize), (part.at + inner) as *mut u8, n as usize) };
                self.rehash(index, inner, n);
            }
            at += n;
        }
    }
    /// Those bytes changed here and in the file. A program may be storing beside them, so their chunks can't be called
    /// clean: the next write-back sends them once more.
    fn rehash(&mut self, index: usize, inner: u64, n: u64) {
        let part = &mut self.parts[index];
        if part.hashes.is_empty() { return; }
        for chunk in (inner / CHUNK) as usize..(inner + n).div_ceil(CHUNK) as usize {
            part.hashes[chunk] = !chunk_hash((part.at + chunk as u64 * CHUNK) as *const u8, CHUNK.min(part.bytes - chunk as u64 * CHUNK) as usize);
        }
    }
    /// The file shrank or grew without a write. What's beyond the new end reads as zero.
    fn resized(&mut self, size: u64) {
        let mut at = size;
        let end = self.size;
        while at < end {
            let Some(index) = self.part_of(at) else { break };
            let part = &self.parts[index];
            let inner = at - part.start;
            let n = (end - at).min((inner / CLUSTER + 1) * CLUSTER - inner).min(part.bytes - inner);
            if part.is_ready(inner / CLUSTER) {
                // SAFETY: a part mapped here.
                unsafe { core::ptr::write_bytes((part.at + inner) as *mut u8, 0, n as usize) };
                self.rehash(index, inner, n);
            }
            at += n;
        }
        self.size = size;
    }
    /// Sends what programs stored to the file. The chunks that changed, so a mapped gigabyte with one store costs a chunk.
    fn write_back(&mut self) -> Result<(), i64> {
        if !self.writes {
            return Ok(());
        }
        let (fd, size) = (self.fd, self.size);
        for part in &mut self.parts {
            for chunk in 0..part.chunks().min(part.hashes.len()) {
                let off = chunk as u64 * CHUNK;
                if part.start + off >= size { break; }
                if !part.chunk_ready(chunk) { continue; }
                let n = CHUNK.min(part.bytes - off);
                let h = chunk_hash((part.at + off) as *const u8, n as usize);
                if h == part.hashes[chunk] { continue; }
                let n = n.min(size - (part.start + off));
                let (mut done, mut last) = (0, 0);
                check(unsafe { lwext4::oscar_fd_write(fd, part.start + off, (part.at + off) as *const _, n as usize, &mut done, &mut last) })?;
                part.hashes[chunk] = h;
            }
        }
        Ok(())
    }
    /// Nothing uses it: what programs stored goes to the file, and the memory goes.
    fn release(mut self) -> i64 {
        let result = self.write_back().err().unwrap_or(0);
        for part in &self.parts {
            let _ = sys::vm_unmap(part.at, part.bytes);
            let _ = sys::close(part.memory);
        }
        for ch in &self.waiting {
            let _ = sys::close(*ch);
        }
        let closed = check(unsafe { lwext4::oscar_close(self.fd) }).err().unwrap_or(0);
        if result != 0 { result } else { closed }
    }
}
const COMMIT_MS: u64 = 5000;
/// After a flush, programs reading the disk keep it while their requests come within READ_GAP_MS of each other, for
/// up to READ_TURN_MS, before the next stage or commit takes it.
const READ_TURN_MS: u64 = 250;
const READ_GAP_MS: u64 = 10;
const CHECKPOINT_MS: u64 = 30_000;
/// What programs stored in files' memory, to the file system.
fn write_back(mapped: &mut [Mapped]) -> Result<(), i64> {
    let mut result = Ok(());
    for m in mapped.iter_mut() {
        if let Err(e) = m.write_back() { result = Err(e); }
    }
    result
}
/// What reaches the disk at a sync: everything programs stored, then the file system's own queue.
fn sync_all(mapped: &mut [Mapped]) -> Result<(), i64> {
    let result = write_back(mapped);
    check(unsafe { lwext4::oscar_sync() })?;
    result
}
/// The disk's flush state, read now. lwext4 reaches the disk through `DISK` from inside the adapter's calls, so no
/// reference to it may be held across one: a value read through a reference taken before could be stale (a sync was
/// once answered a flush early that way).
fn flush_state() -> (bool, u64, u64) {
    let disk = DISK.load(Ordering::Relaxed);
    // SAFETY: set before the loop starts, and this thread is the disk's one user; no reference outlives the read.
    unsafe { ((*disk).flushing, (*disk).flushes, (*disk).flushed) }
}
/// Starts a sync without waiting for the disk: it is done once the disk's `flushed` reaches the number returned.
fn sync_begin(mapped: &mut [Mapped]) -> Result<u64, i64> {
    let result = write_back(mapped);
    check(unsafe { lwext4::oscar_sync_begin() })?;
    result?;
    // In flight, its commit blocks go out when it lands, and the flush after them is the next one begun.
    Ok(flush_state().1 + (unsafe { lwext4::oscar_flight() } != 0) as u64)
}
/// A sync's reply, held until the disk has what it covers. `need` is the flush it waits for; None waits until nothing
/// is in flight or flushing and then starts a commit, which every sync waiting then shares.
struct Parked {
    ch: Handle,
    need: Option<u64>,
    /// A channel of its own (SYNC_ON), closed once answered; otherwise the client's.
    owned: bool,
}
impl Parked {
    fn answer(self, status: i64) {
        let _ = sys::channel_write(self.ch, &status.to_le_bytes(), &[]);
        if self.owned {
            let _ = sys::close(self.ch);
        }
    }
}
/// Starts the commit that the syncs waiting for an idle disk share.
fn start_parked(parked: &mut Vec<Parked>, mapped: &mut [Mapped]) {
    if parked.iter().any(|p| p.need.is_none()) && !busy() {
        let started = sync_begin(mapped);
        let mut i = 0;
        while i < parked.len() {
            if parked[i].need.is_some() {
                i += 1;
                continue;
            }
            match started {
                Ok(need) => {
                    parked[i].need = Some(need);
                    i += 1;
                }
                Err(e) => parked.swap_remove(i).answer(e),
            }
        }
    }
}
/// Answers the syncs whose flushes are done, or all of them with the file system's error.
fn answer_parked(parked: &mut Vec<Parked>) {
    let error = unsafe { lwext4::oscar_error() };
    let flushed = flush_state().2;
    let mut i = 0;
    while i < parked.len() {
        let status = match parked[i].need {
            _ if error != 0 => -(error as i64),
            Some(need) if flushed >= need => 0,
            _ => {
                i += 1;
                continue;
            }
        };
        parked.swap_remove(i).answer(status);
    }
}
/// Whether the disk is flushing, or something waits for a flush to write more. Writing now would wait for the flush, so
/// commits and checkpoints of fsd's own choosing start once it is done (the flush's reply wakes the loop).
fn busy() -> bool {
    flush_state().0 || unsafe { lwext4::oscar_flight() } != 0
}
/// A sync from Unix, on a file's channel (op 7), the mount's (op 9) or one of its own (SYNC_ON, op 21): held while the
/// disk flushes, and answered by answer_parked. Meanwhile this serves other requests.
fn park_sync(ch: Handle, owned: bool, parked: &mut Vec<Parked>, mapped: &mut [Mapped]) -> Result<(), i64> {
    parked.try_reserve(1).map_err(|_| -12)?;
    let need = if busy() { None } else { Some(sync_begin(mapped)?) };
    parked.push(Parked { ch, need, owned });
    Ok(())
}
/// A request for a file's memory, on the file's channel. `ch` gets the answer, and is held open until nothing uses it.
fn map_file(mapped: &mut Vec<Mapped>, fd: i32, ch: Handle, write: bool, need: u64, pager: Handle, next_uid: &mut u64) -> Result<(), i64> {
    let info = file_info(fd)?;
    let wanted = need.max(info.size).max(1).checked_add(4095).ok_or(-27)? & !4095;
    let index = match mapped.iter().position(|m| m.inode == info.inode) {
        Some(index) => index,
        None => {
            let mut own = 0;
            check(unsafe { lwext4::oscar_dup(fd, &mut own) })?;
            mapped.try_reserve(1).map_err(|_| -12)?;
            *next_uid += 1;
            mapped.push(Mapped { inode: info.inode, uid: *next_uid, fd: own, parts: Vec::new(), capacity: 0, size: info.size, waiting: Vec::new(), holders: 0, writes: false, hashing: None, last_asked: 0, ahead: (0, 0) });
            mapped.len() - 1
        }
    };
    let m = &mut mapped[index];
    m.size = info.size;
    if write && !m.writes {
        m.writes = true;
        for part in &mut m.parts {
            part.hashes.try_reserve_exact(part.chunks()).map_err(|_| -12)?;
            part.hashes.resize(part.chunks(), 0);
        }
        m.hashing = Some((0, 0));
    }
    if m.capacity < wanted {
        let grow = if m.capacity == 0 { wanted } else { (wanted - m.capacity).max(m.capacity.clamp(GROW_MIN, GROW_MAX)) };
        m.add_part(grow.checked_add(4095).ok_or(-27)? & !4095, pager)?;
    }
    m.waiting.try_reserve(1).map_err(|_| -12)?;
    m.waiting.push(ch);
    Ok(())
}
/// One turn for a file's memory, for those waiting to have it. True if something was done.
fn map_turn(m: &mut Mapped, clients: &mut Vec<Client>, ready: Handle) -> Result<bool, i64> {
    // Those who stopped waiting (a killed thread's reply channel closes).
    let mut i = 0;
    while i < m.waiting.len() {
        match sys::channel_read(m.waiting[i], &mut [], &mut [], 0) {
            Err(dross_rt::Error::TimedOut | dross_rt::Error::ShouldWait) => i += 1,
            _ => { let _ = sys::close(m.waiting.swap_remove(i)); }
        }
    }
    if m.waiting.is_empty() {
        return Ok(true);
    }
    if !m.step_hashing() {
        return Ok(true);
    }
    for ch in core::mem::take(&mut m.waiting) {
        let count = m.parts.len() as u32;
        let mut sent = true;
        for part in &m.parts {
            let mut out = 0i64.to_le_bytes().to_vec();
            out.extend_from_slice(&count.to_le_bytes());
            let handle = sys::dup(part.memory, dross_abi::rights::ALL).map_err(|_| -12)?;
            if sys::channel_write(ch, &out, &[handle]).is_err() {
                let _ = sys::close(handle);
                sent = false;
                break;
            }
        }
        if !sent || clients.try_reserve(1).is_err() {
            let _ = sys::close(ch);
            continue;
        }
        let mut own = 0;
        if unsafe { lwext4::oscar_dup(m.fd, &mut own) } != 0 {
            let _ = sys::close(ch);
            continue;
        }
        let bit = client_bit(clients);
        if sys::channel_bind(ch, ready, bit).is_err() {
            let _ = unsafe { lwext4::oscar_close(own) };
            let _ = sys::close(ch);
            continue;
        }
        m.holders += 1;
        clients.push(Client { ch, fd: own, mapped: Some(m.inode), bit, flags: 2 });
    }
    Ok(true)
}
/// One holder of a file's channel, an open description or a file's memory.
struct Client {
    ch: Handle,
    fd: i32,
    /// The inode whose memory it holds.
    mapped: Option<u64>,
    /// What it signals on the main notification.
    bit: u64,
    /// How it was opened (0 read, 1 write, 2 both), for the next run to open it again after a stop.
    flags: u32,
}
/// Clients share the bits above the first, which is for everything looked at on every pass. Looking at all of them for
/// each request took about 85 system calls per request on a compile (results/selfhost-perf/hello8a), most of this server's time.
pub(crate) fn client_bit(clients: &[Client]) -> u64 {
    2 << (clients.len() % 63)
}
/// As much of the file at `off` as fits in `out`: fewer bytes only at its end.
fn file_read(fd: i32, off: u64, out: &mut [u8], mapped: &mut [Mapped]) -> Result<usize, i64> {
    let len = out.len();
    let mut n = 0;
    // While it has memory, the file is what's there, including what programs just stored. Mixed with what
    // isn't loaded yet, this must not come up short: that would read as the end of the file.
    let inode = if mapped.is_empty() { None } else { Some(file_info(fd)?.inode) };
    match mapped.iter().find(|m| Some(m.inode) == inode) {
        Some(m) => {
            let total = (len as u64).min(m.size.saturating_sub(off));
            while (n as u64) < total {
                let at = off + n as u64;
                match m.loaded(at, total - n as u64) {
                    Some((from, part)) => {
                        // SAFETY: loaded memory mapped here, and room in `out`.
                        unsafe { core::ptr::copy_nonoverlapping(from, out[n..].as_mut_ptr(), part as usize) };
                        n += part as usize;
                    }
                    None => {
                        let stop = ((at / CHUNK + 1) * CHUNK).min(off + total);
                        let mut done = 0;
                        check(unsafe { lwext4::oscar_fd_read(fd, at, out[n..].as_mut_ptr().cast(), (stop - at) as usize, &mut done) })?;
                        n += done;
                        if done == 0 { break; }
                    }
                }
            }
        }
        None => check(unsafe { lwext4::oscar_fd_read(fd, off, out.as_mut_ptr().cast(), len, &mut n) })?,
    }
    Ok(n)
}
fn handle_file(req: &[u8], fd: i32, mapped: &mut [Mapped]) -> Result<(Vec<u8>, Option<Handle>), i64> {
    let u32at = |at: usize| -> Result<u32, i64> {
        Ok(u32::from_le_bytes(
            req.get(at..at + 4).ok_or(-22)?.try_into().unwrap(),
        ))
    };
    let u64at = |at: usize| -> Result<u64, i64> {
        Ok(u64::from_le_bytes(
            req.get(at..at + 8).ok_or(-22)?.try_into().unwrap(),
        ))
    };
    let mut out = 0i64.to_le_bytes().to_vec();
    match u32at(0)? {
        1 => {
            let len = (u32at(12)? as usize).min(60 * 1024);
            out.resize(8 + len, 0);
            let n = file_read(fd, u64at(4)?, &mut out[8..], mapped)?;
            out.truncate(8 + n);
        }
        2 => {
            let data = req.get(12..).ok_or(-22)?;
            let (mut n, mut end) = (0, 0);
            check(unsafe {
                lwext4::oscar_fd_write(
                    fd,
                    u64at(4)?,
                    data.as_ptr().cast(),
                    data.len(),
                    &mut n,
                    &mut end,
                )
            })?;
            if !mapped.is_empty() {
                let inode = file_info(fd)?.inode;
                if let Some(m) = mapped.iter_mut().find(|m| m.inode == inode) {
                    m.wrote(end - n as u64, data.as_ptr(), n as u64);
                }
            }
            out.extend_from_slice(&end.to_le_bytes());
            out.extend_from_slice(&(n as u64).to_le_bytes());
        }
        3 => encode_info(file_info(fd)?, &mut out),
        4 => {
            check(unsafe { lwext4::oscar_fd_truncate(fd, u64at(4)?) })?;
            if !mapped.is_empty() {
                let info = file_info(fd)?;
                if let Some(m) = mapped.iter_mut().find(|m| m.inode == info.inode) {
                    m.resized(info.size);
                }
            }
        }
        5 => check(unsafe { lwext4::oscar_fd_setattr(fd, u32at(4)?, u32at(8)?, u32at(12)?) })?,
        6 => check(unsafe { lwext4::oscar_fd_times(fd, u32at(4)?, u64at(8)?, u64at(16)?) })?,
        7 => sync_all(mapped)?,
        _ => return Err(-22),
    }
    Ok((out, None))
}
fn handle(req: &[u8], readonly: bool, mapped: &mut [Mapped]) -> Result<(Vec<u8>, Option<Handle>), i64> {
    handle_as(req, readonly, mapped, false)
}
/// A request on the filesystem channel; `unix` for one from the Linux side (unixd), which never sees a private store.
fn handle_as(req: &[u8], readonly: bool, mapped: &mut [Mapped], unix: bool) -> Result<(Vec<u8>, Option<Handle>), i64> {
    let path = |bytes: &[u8]| if unix { unix_path(bytes) } else { path(bytes) };
    let u32at = |at: usize| -> Result<u32, i64> {
        Ok(u32::from_le_bytes(
            req.get(at..at + 4).ok_or(-22)?.try_into().unwrap(),
        ))
    };
    let u64at = |at: usize| -> Result<u64, i64> {
        Ok(u64::from_le_bytes(
            req.get(at..at + 8).ok_or(-22)?.try_into().unwrap(),
        ))
    };
    let op = u32at(0)?;
    if readonly && matches!(op, 3..=8 | 12 | 13 | 16) {
        return Err(-30);
    }
    let mut out = 0i64.to_le_bytes().to_vec();
    match op {
        1 => {
            let p = path(req.get(12..).ok_or(-22)?)?;
            return Ok((list(&p, u64at(4)?, unix)?, None));
        }
        2 => {
            let p = path(req.get(4..).ok_or(-22)?)?;
            let (out, h) = snapshot(&p)?;
            return Ok((out, Some(h)));
        }
        3 => {
            let p = path(req.get(16..).ok_or(-22)?)?;
            check(unsafe { lwext4::oscar_create(p.as_ptr(), u32at(4)?, u32at(8)?, u32at(12)?) })?;
        }
        4 => {
            let p = path(req.get(12..).ok_or(-22)?)?;
            check(unsafe { lwext4::oscar_truncate(p.as_ptr(), u64at(4)?) })?;
            if !mapped.is_empty() {
                let mut info = lwext4::Info::default();
                check(unsafe { lwext4::oscar_info(p.as_ptr(), &mut info) })?;
                if let Some(m) = mapped.iter_mut().find(|m| m.inode == info.inode) {
                    m.resized(info.size);
                }
            }
        }
        5 => {
            let length = u32at(12)? as usize;
            let (p, data) = req.get(16..).and_then(|rest| rest.split_at_checked(length)).ok_or(-22)?;
            let p = path(p)?;
            let mut n = 0;
            let offset = if u64at(4)? == u64::MAX {
                stat(&p)?.size
            } else {
                u64at(4)?
            };
            check(unsafe {
                lwext4::oscar_write(p.as_ptr(), offset, data.as_ptr().cast(), data.len(), &mut n)
            })?;
            out.extend_from_slice(&(offset + n as u64).to_le_bytes());
            out.extend_from_slice(&(n as u64).to_le_bytes());
        }
        6 => {
            let p = path(req.get(8..).ok_or(-22)?)?;
            check(unsafe { lwext4::oscar_remove(p.as_ptr(), u32at(4)? as i32) })?;
        }
        7 => {
            let length = u32at(8)? as usize;
            let (a, b) = req.get(12..).and_then(|rest| rest.split_at_checked(length)).ok_or(-22)?;
            let (a, b) = (path(a)?, path(b)?);
            check(unsafe { lwext4::oscar_rename(a.as_ptr(), b.as_ptr(), u32at(4)? as i32) })?;
        }
        8 => {
            let length = u32at(4)? as usize;
            let (p, target) = req.get(8..).and_then(|rest| rest.split_at_checked(length)).ok_or(-22)?;
            let p = path(p)?;
            let target = CString::new(target).map_err(|_| -22)?;
            check(unsafe { lwext4::oscar_symlink(p.as_ptr(), target.as_ptr()) })?;
        }
        9 => sync_all(mapped)?,
        18 => {
            let mut stats = [0u64; 5];
            check(unsafe { lwext4::oscar_statfs(stats.as_mut_ptr()) })?;
            for v in stats {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        10 => {
            let p = path(req.get(16..).ok_or(-22)?)?;
            let len = (u32at(12)? as usize).min(60 * 1024);
            out.resize(8 + len, 0);
            let mut n = 0;
            check(unsafe {
                lwext4::oscar_read(
                    p.as_ptr(),
                    u64at(4)?,
                    out[8..].as_mut_ptr().cast(),
                    len,
                    &mut n,
                )
            })
            // A read the disk failed reaches a program as an error: say so (a provider's crash must not cause one).
            .inspect_err(|e| println!("read of {} at {} failed: {e}", p.to_string_lossy(), u64at(4).unwrap_or(0)))?;
            out.truncate(8 + n);
        }
        11 => {
            out.push(!readonly as u8);
        }
        12 => {
            let p = path(req.get(16..).ok_or(-22)?)?;
            check(unsafe { lwext4::oscar_setattr(p.as_ptr(), u32at(4)?, u32at(8)?, u32at(12)?) })?;
        }
        13 => {
            let p = path(req.get(24..).ok_or(-22)?)?;
            let mut fd = 0;
            check(unsafe { lwext4::oscar_open(p.as_ptr(), 0, &mut fd) })?;
            let e = check(unsafe { lwext4::oscar_fd_times(fd, u32at(4)?, u64at(8)?, u64at(16)?) });
            let closed = check(unsafe { lwext4::oscar_close(fd) });
            e.and(closed)?;
        }
        15 => {
            let p = path(req.get(4..).ok_or(-22)?)?;
            let mut info = lwext4::Info::default();
            check(unsafe { lwext4::oscar_info(p.as_ptr(), &mut info) })?;
            encode_info(info, &mut out);
        }
        16 => {
            let length = u32at(4)? as usize;
            let (a, b) = req.get(8..).and_then(|rest| rest.split_at_checked(length)).ok_or(-22)?;
            let (a, b) = (path(a)?, path(b)?);
            check(unsafe { lwext4::oscar_link(a.as_ptr(), b.as_ptr()) })?;
        }
        _ => return Err(-22),
    }
    Ok((out, None))
}
fn close_client(client: Client, mapped: &mut [Mapped]) -> i64 {
    if let Some(m) = client.mapped.and_then(|inode| mapped.iter_mut().find(|m| m.inode == inode)) {
        m.holders -= 1;
    }
    let result = check(unsafe { lwext4::oscar_close(client.fd) }).err().unwrap_or(0);
    let _ = sys::close(client.ch);
    result
}
/// How long a stop waits for what was read to be finished (a large read's turns, maps being answered, syncs) before
/// handing on what it has. The graph gives fsd's line longer than this (`%stop-ms`) for the unmount after it.
const STOP_DRAIN_MS: u64 = 8_000;

/// What a run holds when init stops it.
struct Running {
    clients: Vec<Client>,
    mapped: Vec<Mapped>,
    background: Vec<Background>,
    parked: Vec<Parked>,
    native: Option<native::Objects>,
    pager: (Handle, Handle),
    page: Handle,
    next_uid: u64,
}

/// init asked this run to stop: what was read has been answered (or the drain ran out of time). Programs' stores in
/// mapped files are written back, the disk is unmounted clean, and the open files and mapped memory of Unix programs
/// go to the next run, which opens them again by inode. A file deleted while open can't: it is closed (and freed),
/// and its holder's next request finds the channel gone (ESTALE). Native programs' capabilities close; they connect
/// again through the broker.
fn stop(run: &Service, disk: &mut Disk, owned_block: bool, readonly: bool, state: Running) -> i32 {
    let Running { clients, mut mapped, background, parked, native, pager, page, next_uid } = state;
    if !parked.is_empty() {
        let status = sync_all(&mut mapped).err().unwrap_or(0);
        for p in parked {
            p.answer(status);
        }
    }
    for b in background {
        let _ = b.close();
    }
    if let Some(native) = native {
        let _ = native.close(&mut mapped);
    }
    // Stores so far reach the file; what programs store after this, the next run finds by its hashes.
    if let Err(e) = write_back(&mut mapped) {
        println!("fsd: stopping: writing back mapped files: {e}");
    }
    let mut kept = restart::Kept::default();
    for client in clients {
        let named = file_info(client.fd).ok().filter(|info| info.links > 0 && info.mode & 0o170000 == 0o100000);
        let memory = client.mapped.is_none_or(|inode| mapped.iter().any(|m| m.inode == inode && m.waiting.is_empty()));
        match named {
            Some(info) if memory && kept.clients.try_reserve(1).is_ok() => {
                // It has a name: closing reaps nothing.
                let _ = unsafe { lwext4::oscar_close(client.fd) };
                kept.clients.push(restart::KeptClient { ch: client.ch, inode: info.inode, flags: client.flags, mapped: client.mapped });
            }
            _ => {
                let _ = close_client(client, &mut mapped);
            }
        }
    }
    for m in mapped {
        if m.holders == 0 || !m.waiting.is_empty() || kept.mapped.try_reserve(1).is_err() {
            let code = m.release();
            if code != 0 {
                println!("fsd: stopping: releasing a mapped file: {code}");
            }
            continue;
        }
        let mut parts = Vec::new();
        for part in m.parts {
            let _ = sys::vm_unmap(part.at, part.bytes);
            parts.push(restart::KeptPart { memory: part.memory, start: part.start, bytes: part.bytes, ready: part.ready, hashes: part.hashes });
        }
        let _ = unsafe { lwext4::oscar_close(m.fd) };
        kept.mapped.push(restart::KeptMapped { inode: m.inode, uid: m.uid, size: m.size, capacity: m.capacity, writes: m.writes, parts });
    }
    let unmounted = if readonly { 0 } else { check(unsafe { lwext4::oscar_unmount() }).err().unwrap_or(0) };
    // The last flush is answered here, not on the next run's first request.
    let settled = disk.settle().err().unwrap_or(0);
    if unmounted != 0 || settled != 0 {
        println!("fsd: stopping: the unmount failed ({unmounted}, flush {settled}); the next run mounts what the disk has");
    } else {
        println!("fsd: stopping: unmounted clean");
    }
    kept.window = Some(disk.window_handle);
    kept.block = owned_block.then_some(disk.ch);
    kept.page = Some(page);
    if kept.mapped.is_empty() {
        let _ = sys::close(pager.0);
        let _ = sys::close(pager.1);
    } else {
        kept.pager = Some(pager);
    }
    kept.next_uid = next_uid;
    let (files, maps) = (kept.clients.len(), kept.mapped.len());
    match kept.hand_over(run) {
        Ok(()) => {
            println!("fsd: stopped: {files} open files and {maps} mapped files handed to the next run");
            core::mem::forget(kept);
        }
        Err(e) => println!("fsd: stopped without a handoff ({e:?}): the open files close"),
    }
    0
}

/// Takes over what a stopped run handed on: each open file opened again by its inode, each mapped file's memory mapped
/// here again, as the run before left them. What can't be (the file is gone) is closed, and its holder finds out.
fn adopt(k: &mut restart::Kept, clients: &mut Vec<Client>, mapped: &mut Vec<Mapped>, ready: Handle, next_uid: &mut u64) {
    *next_uid = (*next_uid).max(k.next_uid);
    let (mut files, mut lost) = (0, 0);
    for km in core::mem::take(&mut k.mapped) {
        let mut fd = 0;
        let opened = check(unsafe { lwext4::oscar_open_inode(km.inode as u32, 2, &mut fd) });
        let mut parts = Vec::new();
        let mut whole = opened.is_ok() && mapped.try_reserve(1).is_ok();
        for kp in km.parts {
            let at = if whole { sys::vm_map(kp.memory, 0, kp.bytes, 0, vm::READ | vm::WRITE).ok() } else { None };
            match at {
                Some(at) => parts.push(Part { memory: kp.memory, at, start: kp.start, bytes: kp.bytes, ready: kp.ready, hashes: kp.hashes }),
                None => {
                    whole = false;
                    let _ = sys::close(kp.memory);
                }
            }
        }
        if !whole {
            for part in parts {
                let _ = sys::vm_unmap(part.at, part.bytes);
                let _ = sys::close(part.memory);
            }
            if opened.is_ok() {
                let _ = unsafe { lwext4::oscar_close(fd) };
            }
            lost += 1;
            continue;
        }
        *next_uid = (*next_uid).max(km.uid);
        mapped.push(Mapped { inode: km.inode, uid: km.uid, fd, parts, capacity: km.capacity, size: km.size, waiting: Vec::new(), holders: 0,
            writes: km.writes, hashing: None, last_asked: 0, ahead: (0, 0) });
    }
    for kc in core::mem::take(&mut k.clients) {
        let memory = kc.mapped.map(|inode| mapped.iter().position(|m| m.inode == inode));
        let mut fd = 0;
        let opened = memory != Some(None) && clients.try_reserve(1).is_ok()
            && check(unsafe { lwext4::oscar_open_inode(kc.inode as u32, if kc.mapped.is_some() { 2 } else { kc.flags as i32 }, &mut fd) }).is_ok();
        let bit = client_bit(clients);
        if !opened || sys::channel_bind(kc.ch, ready, bit).is_err() {
            if opened {
                let _ = unsafe { lwext4::oscar_close(fd) };
            }
            let _ = sys::close(kc.ch);
            lost += 1;
            continue;
        }
        if let Some(Some(index)) = memory {
            mapped[index].holders += 1;
        }
        clients.push(Client { ch: kc.ch, fd, mapped: kc.mapped, bit, flags: kc.flags });
        files += 1;
    }
    println!("fsd: took over {files} open files and {} mapped files from the run before{}", mapped.len(),
        if lost != 0 { alloc::format!("; {lost} could not be, and were closed") } else { String::new() });
}

/// The block device through the broker: `disk-view` is a view whose rules name `%block-service`. The provider gives
/// every connection a fresh channel, so an fsd started again finds the disk again. It may still be registering when
/// this starts, so the connection is tried for a few seconds. The view is kept: when the provider restarts, the
/// channel dies with its run, and fsd connects again through it (DRIVER-RESTART.md, "Clients reconnect").
/// `kept`: the connection a stopped run of fsd handed on, used rather than a new one.
fn connect_block(b: &Bootstrap, kept: Option<Handle>) -> Option<(Handle, dross_rt::reconnect::Provider)> {
    use dross_rt::deadline::Duration;
    use dross_rt::owned::OwnedHandle;
    use dross_rt::protocol::{directory, schema};
    use dross_rt::reconnect::{Policy, Provider};
    let (view, name) = (b.handle("disk-view")?, b.value("block-service")?);
    // Resumed: an fsd restarted as a service uses the view an earlier run did.
    // SAFETY: the bootstrap handed this process the handle; nothing else owns it.
    let view = directory::Client::resumed(unsafe { OwnedHandle::from_raw(view) });
    let policy = Policy { total: Duration::from_secs(10), ..Policy::default() };
    let mut provider = Provider::new(view, name, schema::PROTOCOL_BLOCK, directory::ENDPOINT_RIGHTS, policy);
    if let Some(kept) = kept {
        println!("disk: {name}: the connection the run before handed on");
        return Some((kept, provider));
    }
    match provider.connect() {
        Ok(reached) => {
            println!("disk: connected to {name}");
            Some((reached.endpoint.into_raw(), provider))
        }
        Err(e) => {
            println!("disk: {name}: {e:?}");
            None
        }
    }
}
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("bootstrap");
    let mut run = Service::from(&b);
    let kept = run.handoff().and_then(restart::Kept::take);
    let mut told = false;
    match serve(&b, &run, kept, &mut told) {
        Ok(code) => code,
        // As an init service, the mount channel outlives this run: answer it rather than leave programs waiting.
        Err(()) => match (run.supervised(), b.handle("service")) {
            (true, Some(service)) => restart::serve_failed(service, &run, run.start() > 1 && !told),
            _ => 1,
        },
    }
}

/// RESET on an init-wired block channel an earlier run used: the answers owed to that run are read and dropped, until
/// the provider's answer to this one. Ok with how many were dropped; Err says why the disk can't be used.
fn reset_block(block: Handle, run: &Service) -> Result<u32, &'static str> {
    use dross_rt::protocol::block::{is_reset_reply, reset_request};
    let nonce = sys::clock() ^ run.generation(0);
    sys::channel_write(block, &reset_request(nonce), &[]).map_err(|_| "its provider's channel has gone")?;
    // The provider answers what is queued first, each in its usual time: a large write's turn is well under this.
    let deadline = sys::after_ms(15_000);
    let mut dropped = 0;
    loop {
        let mut reply = [0u8; 32];
        let mut handles = [Handle(0); 4];
        match sys::channel_read(block, &mut reply, &mut handles, deadline) {
            Ok((n, nh)) => {
                // A window sent to the dead run's INFO goes with its answer.
                for &h in &handles[..nh] {
                    let _ = sys::close(h);
                }
                if is_reset_reply(&reply[..n], nonce) {
                    return Ok(dropped);
                }
                dropped += 1;
            }
            Err(dross_rt::Error::TimedOut) => return Err("its provider didn't answer RESET (a build without it?)"),
            Err(_) => return Err("its provider's channel has gone"),
        }
    }
}

/// The private endpoint is given by init. The transferred reply capability
/// binds the report to this attempt even if init has stopped waiting.
fn shutdown_request(control: Handle) -> Option<Handle> {
    let mut request = [0; storage_shutdown::REQUEST_BYTES];
    let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
    let (n, count) = sys::channel_read(control, &mut request, &mut handles, 0).ok()?;
    if count == 1 && storage_shutdown::deadline(&request[..n]).is_some_and(|deadline| sys::clock() < deadline) {
        return Some(handles[0]);
    }
    for &handle in &handles[..count] {
        let _ = sys::close(handle);
    }
    None
}

/// Serves the disk until the machine's end (UNMOUNT) or init's stop. Err: this run can't serve it.
fn serve(b: &Bootstrap, run: &Service, mut kept: Option<restart::Kept>, told: &mut bool) -> Result<i32, ()> {
    // A run after the first: the one before it may have died with work half done.
    let resumed = run.start() > 1;
    let wired = b.handle("block");
    let owned_block = wired.is_none();
    let (block, mut provider) = match wired {
        // init gives every run its own handle on one channel. A run before this one that ended without handing on
        // the window may have left requests queued or answers unread, and a provider sends its window only once.
        // RESET (dross_rt::protocol::block): the provider answers all of that first, then this run's RESET, and
        // sends the window again with the next INFO. A provider that doesn't know RESET leaves the disk alone.
        Some(block) if resumed && kept.as_ref().is_none_or(|k| k.window.is_none()) => match reset_block(block, run) {
            Ok(dropped) => {
                println!("disk: the run before this one ended without a handoff; its provider settled {dropped} answer(s) owed to it and starts this run afresh");
                (Some(block), None)
            }
            Err(why) => {
                println!("disk: the run before this one ended without a handoff, and {why}: the disk is left alone until the machine restarts");
                return Err(());
            }
        },
        Some(block) => (Some(block), None),
        // The broker gives every connection a channel of its own: the run before's went with it, unless it handed
        // this one on.
        None => connect_block(b, kept.as_mut().and_then(|k| k.block.take()))
            .map_or((None, None), |(block, provider)| (Some(block), Some(provider))),
    };
    // At least one way in: the kernel's mount, `service`, or `files` or the broker's `services` for native programs.
    let (Some(block), service, files) = (block, b.handle("service"), b.handle("files")) else {
        return Err(());
    };
    let shutdown = b.handle("shutdown");
    if service.is_some() && shutdown.is_some() {
        println!("fsd: choose one shutdown route for this filesystem");
        return Err(());
    }
    if service.is_none() && files.is_none() && b.handle("services").is_none() {
        return Err(());
    }
    let mut disk = match Disk::open(block, kept.as_mut().and_then(|k| k.window.take())) {
        Ok(d) => d,
        Err(e) => {
            println!("disk: {e}");
            return Err(());
        }
    };
    let chosen = match b.value("label") {
        Some(label) => disk.by_label(label, b.value_u64("partition"), b.value("partition-guid")),
        None => disk.partition(b.value_u64("partition"), b.value("partition-guid")),
    };
    if let Err(e) = chosen {
        println!("partition: {e}");
        return Err(());
    }
    if disk.start % disk.block_size as u64 != 0 || disk.len % disk.block_size as u64 != 0 {
        return Err(());
    }
    // `%format=1` makes a new filesystem on a writable device that has none, with the expected `%uuid`; a device
    // with any filesystem on it is refused by oscar_format itself. `%replace=UUID` formats over the one ext4
    // filesystem with that UUID (in the primary superblock, or the first backup if the primary is damaged), and over
    // nothing else: for a data disk its owner has given up, said in the log before anything is written.
    let replace = b.value("replace").and_then(parse_uuid);
    if b.value("format") == Some("1") {
        let mut superblock = [0u8; 1024];
        if disk.start.checked_add(1024).is_none_or(|at| disk.read_disk(at, &mut superblock).is_err()) {
            return Err(());
        }
        let ext4 = |sb: &[u8]| sb[56..58] == [0x53, 0xef];
        let hex = |b: &[u8]| b.iter().map(|x| alloc::format!("{x:02x}")).collect::<alloc::string::String>();
        // Already the filesystem this would make: a later boot of the same image formats nothing.
        // `%replace` naming the very UUID `%uuid` names asks for that filesystem to be made again (a repair: the
        // files are copied off first and put back after). Otherwise a device already holding it is left alone.
        let again = replace.is_some_and(|r| b.value("uuid").and_then(parse_uuid) == Some(r));
        let made = !again && b.value("uuid").and_then(parse_uuid).is_some_and(|uuid| ext4(&superblock) && superblock[104..120] == uuid);
        if made {
            println!("format: the device already holds the filesystem %uuid names; nothing to format");
        } else if let Some(replace) = replace {
            // 4 KiB blocks: group 1's backup at block 32768.
            let mut backup = [0u8; 1024];
            let backup_at = disk.start + 32768 * 4096 + 0;
            let backup_ok = backup_at + 1024 <= disk.start + disk.len && disk.read_disk(backup_at, &mut backup).is_ok();
            let primary = ext4(&superblock).then(|| superblock[104..120].to_vec());
            let second = (backup_ok && ext4(&backup)).then(|| backup[104..120].to_vec());
            println!("format: %replace={}: primary superblock {}, backup at block 32768 {}", hex(&replace),
                primary.as_ref().map_or(alloc::format!("not ext4 (magic {:#06x})", u16::from_le_bytes([superblock[56], superblock[57]])),
                    |uuid| alloc::format!("ext4 {}", hex(uuid))),
                second.as_ref().map_or(alloc::string::String::from("not ext4"), |uuid| alloc::format!("ext4 {}", hex(uuid))));
            if primary.as_deref().or(second.as_deref()) != Some(&replace[..]) {
                println!("format: that is not the filesystem %replace names; not formatting");
                return Err(());
            }
        }
        if made {
        } else if ext4(&superblock) && replace.is_none() {
            println!("format: the device already holds ext4; not formatting");
        } else {
            // What the device holds before anything is written, for the log: oscar_format refuses these same
            // signatures, so a write only ever follows a line saying there were none.
            let mut head = [0u8; 4096];
            if disk.read_disk(disk.start, &mut head).is_err() {
                return Err(());
            }
            let found = if &head[32..36] == b"NXSB" || &head[32..36] == b"APSB" {
                "an APFS signature"
            } else if head[1024] == b'H' && (head[1025] == b'+' || head[1025] == b'X') {
                "an HFS+ signature"
            } else {
                "no ext4, APFS or HFS+ signature"
            };
            println!("format: device of {} blocks of {} bytes; its first 4 KiB hold {found} ({} of 4096 bytes nonzero)",
                disk.len / disk.block_size as u64, disk.block_size, head.iter().filter(|&&byte| byte != 0).count());
            let Some(uuid) = b.value("uuid").and_then(parse_uuid) else {
                println!("format: needs %uuid");
                return Err(());
            };
            if b.value("writable") != Some("1") {
                println!("format: needs %writable=1");
                return Err(());
            }
            // DROSSDATA, so `%label=DROSSDATA` finds a data disk fsd made; the internal system disk names its own.
            let mut label = alloc::vec::Vec::from(b.value("format-label").unwrap_or("DROSSDATA").as_bytes());
            label.truncate(15);
            label.push(0);
            let (block_size, blocks) = (disk.block_size, disk.len / disk.block_size as u64);
            DISK.store(&mut disk as *mut Disk, Ordering::Relaxed);
            let result = check(unsafe {
                lwext4::oscar_format(block_size as u32, blocks, label.as_ptr().cast(), uuid.as_ptr(), replace.is_some() as i32)
            });
            DISK.store(core::ptr::null_mut(), Ordering::Relaxed);
            match result {
                Ok(()) => println!("format: new ext4 filesystem '{}' {} on {} blocks{}",
                    alloc::string::String::from_utf8_lossy(&label[..label.len() - 1]), hex(&uuid), blocks,
                    if replace.is_some() { ", replacing the one %replace named" } else { "" }),
                Err(e) => {
                    println!("format: {e}");
                    return Err(());
                }
            }
        }
    }
    if let Some(expected) = b.value("uuid") {
        let Some(uuid) = parse_uuid(expected) else {
            return Err(());
        };
        let mut superblock = [0u8; 1024];
        if disk
            .start
            .checked_add(1024)
            .is_none_or(|at| disk.read_disk(at, &mut superblock).is_err())
            || superblock[104..120] != uuid
        {
            println!("filesystem UUID mismatch");
            dump_superblocks(&mut disk);
            return Err(());
        }
    }
    // `%check=1`: a read-only walk of the whole filesystem before it is mounted (ext4-check): superblock, group
    // descriptors, bitmaps against what the inodes use, and the directory tree. It writes nothing and only reports;
    // the mount goes on as it would without it.
    if b.value("check") == Some("1") {
        struct Partition<'a>(&'a mut Disk);
        impl ext4_check::Device for Partition<'_> {
            fn read(&mut self, at: u64, buf: &mut [u8]) -> Result<(), i64> {
                if at.checked_add(buf.len() as u64).is_none_or(|end| end > self.0.len) {
                    return Err(-22);
                }
                let start = self.0.start;
                self.0.read_disk(start + at, buf)
            }
        }
        let started = sys::clock();
        let report = ext4_check::check(&mut Partition(&mut disk));
        println!("check: {} in {} ms: {} groups, {} blocks of {}, {} used, {} inodes ({} directories, {} files){}",
            if report.clean() { "clean" } else { "PROBLEMS" }, (sys::clock() - started) / 1_000_000, report.groups,
            report.blocks, report.block_size, report.blocks_used, report.inodes_used, report.directories, report.files,
            if report.needs_recovery { "; the journal needs replaying, so the bitmaps may lag it" } else { "" });
        for problem in &report.problems {
            println!("check: {problem}");
        }
        if report.count as usize > report.problems.len() {
            println!("check: and {} more", report.count as usize - report.problems.len());
        }
    }
    // What a refused mount needs to be explained: needs_recovery is incompat bit 2; a valid, unmounted state is 1.
    let mut superblock = [0u8; 1024];
    if disk.start.checked_add(1024).is_some_and(|at| disk.read_disk(at, &mut superblock).is_ok()) {
        let word = |at: usize| u32::from_le_bytes(superblock[at..at + 4].try_into().unwrap());
        println!("ext4: state {:#x} errors {:#x} incompat {:#x} ro_compat {:#x} compat {:#x} last_orphan {} mounts {}",
            u16::from_le_bytes([superblock[58], superblock[59]]), u16::from_le_bytes([superblock[60], superblock[61]]),
            word(96), word(100), word(92), word(232), u16::from_le_bytes([superblock[52], superblock[53]]));
    }
    let block_size = disk.block_size;
    let blocks = disk.len / block_size as u64;
    // Read-only remains the default. Writable mounts must be requested explicitly.
    let readonly = b.value("writable") != Some("1");
    let mut generation = disk.generation();
    let mut refresh_refused = false;
    let disk = Box::into_raw(Box::new(disk));
    DISK.store(disk, Ordering::Relaxed);
    if let Err(e) =
        check(unsafe { lwext4::oscar_mount(block_size as u32, blocks, readonly as i32) })
    {
        println!("ext4 mount: {e}");
        return Err(());
    }
    println!("ext4 ready");
    EPOCH.store(b.value_u64("epoch").unwrap_or(0), Ordering::Relaxed);
    let ready = match sys::notify_create() {
        Ok(h) => h,
        Err(_) => return Err(()),
    };
    // init's stop shares the bit everything looked at on every pass has.
    if run.stop_channel().is_some_and(|stop| sys::channel_bind(stop, ready, 1).is_err()) {
        return Err(());
    }
    if service.is_some_and(|service| sys::channel_bind(service, ready, 1).is_err()) {
        return Err(());
    }
    if shutdown.is_some_and(|control| sys::channel_bind(control, ready, 1).is_err()) {
        return Err(());
    }
    // A flush's reply wakes the loop, which lands the commit waiting for it and answers the syncs it covers.
    if sys::channel_bind(block, ready, 1).is_err() {
        return Err(());
    }
    if let Some(links) = b.value("link") {
        link_layout(links, readonly);
    }
    let root = |name: &str| b.value(name).map(resolved_root);
    let (files_root, programs_root, source_root) = (root("files-root"), root("programs-root"), root("source-root"));
    // Private stores, each its owner's alone: Wi-Fi's saved networks, Bluetooth's paired devices and settingsd's settings.
    let private: Vec<(&'static str, String)> =
        [("wifi", "wifi-root"), ("bluetooth", "bluetooth-root"), ("settings", "settings-root")].into_iter().filter_map(|(service, value)| Some((service, root(value)?))).collect();
    let private: Vec<(&'static str, &str)> = private.iter().map(|(service, path)| (*service, path.as_str())).collect();
    let mut native = match native::start(files, b.handle("services"), files_root.as_deref().unwrap_or("/"), b.value("files-channel-root"), programs_root.as_deref(), source_root.as_deref(), !readonly, &private, b.value("private-only") == Some("1"), ready, resumed) {
        Ok(native) => native,
        Err(e) => {
            println!("{e}");
            return Err(());
        }
    };
    // For `root` in init.conf: the root can move here. Its services are registered by now.
    if let Some(ready) = b.handle("ready") {
        let _ = sys::channel_write(ready, b"ready", &[]);
    }
    let mut legacy_unmount = false;
    let mut native_reply = None;
    // The count unixd maps: the run before's page goes on counting. A new page in a later run starts above any count a
    // run before it could have reached, so unixd never sees a number it has seen before.
    let native_changes = match kept.as_mut().and_then(|k| k.page.take()) {
        Some(page) => page,
        None => {
            let Ok(page) = sys::mem_create(4096, 0) else { return Err(()) };
            page
        }
    };
    match sys::vm_map(native_changes, 0, 4096, 0, vm::READ | vm::WRITE) {
        Ok(at) => {
            native::NATIVE_CHANGES.store(at as *mut _, Ordering::Relaxed);
            // SAFETY: the page just mapped, of a u64 at its start.
            let count = unsafe { &*(at as *const core::sync::atomic::AtomicU64) };
            if resumed && count.load(Ordering::Relaxed) == 0 {
                count.store(run.generation(0), Ordering::Release);
            }
        }
        Err(_) => return Err(()),
    }
    // Faults on files' memory arrive here, and clusters are read through this. Memory a stopped run handed on asks on
    // the channel it was made with.
    let Some((pager_kernel, pager_requests)) = kept.as_mut().and_then(|k| k.pager.take()).or_else(|| sys::channel_create().ok()) else {
        return Err(());
    };
    if sys::channel_bind(pager_requests, ready, 1).is_err() {
        return Err(());
    }
    let mut pager_request = [0u8; 16];
    let mut next_uid = 0;
    let mut scratch = alloc::vec![0u8; CLUSTER as usize];
    let mut clients: Vec<Client> = Vec::new();
    let mut background: Vec<Background> = Vec::new();
    let mut mapped: Vec<Mapped> = Vec::new();
    let mut next = 0;
    let mut next_map = 0;
    let mut req = alloc::vec![0u8;dross_abi::MSG_BYTES];
    let mut commit_at = sys::after_ms(COMMIT_MS);
    let mut checkpoint_at = sys::after_ms(CHECKPOINT_MS);
    // Everything is looked at once first: a handed-on file's channel may hold requests from the gap between runs.
    let mut pending = u64::MAX;
    let mut parked: Vec<Parked> = Vec::new();
    let adopted = kept.is_some();
    if let Some(k) = kept.as_mut() {
        adopt(k, &mut clients, &mut mapped, ready, &mut next_uid);
    }
    // Whatever wasn't taken over is closed: its holders see the channel go.
    drop(kept);
    // Before any answer on the mount channel: a request the run before read may never be answered.
    if let (true, false, Some(service)) = (resumed, adopted, service) {
        restart::reset(service, run);
        *told = true;
    }
    let owner = b.handle("s3-owner");
    if owner.is_some_and(|ch| sys::channel_bind(ch, ready, 1).is_err()) { return Err(()); }
    let mut gate = Gate::default();
    let mut parked_super = [0u8; 1024];
    let mut stopping: Option<u64> = None;
    loop {
        let mut progress = false;
        // First, so that a signal taken here was sent before anything below looks: one sent later stays for the wait.
        let signalled = core::mem::take(&mut pending) | sys::notify_wait(ready, 0).unwrap_or(0);
        if let Some(ch) = owner {
            let was_parked = gate.parked();
            if let Err(e) = gate.poll(ch, |r| {
                use SleepStatus::*;
                // All disk access, including pager faults and periodic writeback, is
                // on this thread. Refuse outstanding work and writable mappings (an
                // external writer could otherwise dirty one after our barrier).
                let ready = stopping.is_none() && background.is_empty() && parked.is_empty()
                    && mapped.iter().all(|m| m.waiting.is_empty() && !m.writes)
                    && !busy() && unsafe { lwext4::oscar_error() == 0
                        && !(*disk).failed && !(*disk).stale && !(*disk).lost && (*disk).window_generation.is_some() };
                match r.op {
                    Op::Check | Op::Park if !ready => {
                        // Identify which part of the barrier refused, without
                        // flushing, faulting pages in, or changing state on CHECK.
                        let writes = mapped.iter().filter(|m| m.writes).count();
                        let pending = mapped.iter().filter(|m| !m.waiting.is_empty()).count();
                        let (error, failed, stale, lost, known) = unsafe {
                            (lwext4::oscar_error(), (*disk).failed, (*disk).stale,
                                (*disk).lost, (*disk).window_generation.is_some())
                        };
                        println!("fsd: S3 {:?} refused: stopping={} background={} sync={} pending={pending} writable={writes} flushing={} error={error} failed={failed} stale={stale} lost={lost} generation={known}",
                            r.op, stopping.is_some(), background.len(), parked.len(), busy());
                        Refused
                    }
                    Op::Check => Done,
                    op => {
                        if op == Op::Park && (sync_all(&mut mapped).is_err()
                            || unsafe { lwext4::oscar_checkpoint() != 0 || lwext4::oscar_dirty() != 0 }) {
                            return Uncertain;
                        }
                        // Read through the block channel, not the pre-sleep read cache,
                        // while holding no disk reference across an adapter callback.
                        let d = unsafe { &mut *disk };
                        let held = d.window_generation;
                        if d.settle().is_err() || held.is_none() || d.generation() != held || d.stale { return Uncertain; }
                        d.cached = None;
                        let mut actual = [0u8; 1024];
                        if d.read_disk(d.start + 1024, &mut actual).is_err() || actual[56..58] != [0x53, 0xef] { return Uncertain; }
                        if op == Op::Park { parked_super = actual; }
                        if actual == parked_super { Done } else { Uncertain }
                    }
                }
            }) { println!("fsd: S3 control: {e:?}"); }
            if gate.parked() {
                let _ = sys::notify_wait(ready, dross_rt::FOREVER);
                continue;
            }
            if was_parked {
                // Notifications for clients during the park may have been consumed.
                pending = u64::MAX;
                continue;
            }
        }
        if stopping.is_none()
            && let Some(reply) = shutdown.and_then(shutdown_request)
        {
            native_reply = Some(reply);
            break;
        }
        // init's stop: no more requests are read, those read are finished, and the files go to the next run.
        if stopping.is_none() && signalled & 1 != 0 && run.stop_requested() {
            println!("fsd: stopping for init: finishing what was asked");
            stopping = Some(sys::after_ms(STOP_DRAIN_MS));
        }
        if let Some(until) = stopping {
            let drained = background.is_empty() && parked.is_empty() && mapped.iter().all(|m| m.waiting.is_empty());
            if drained || sys::clock() >= until {
                break;
            }
        }
        // SAFETY: as in fsd_blocks, this thread is the disk's one user; the borrow ends with the call.
        unsafe { (*disk).poll_flush() };
        if !parked.is_empty() {
            let before = parked.len();
            answer_parked(&mut parked);
            progress |= parked.len() != before;
        }
        let _ = unsafe { lwext4::oscar_maintain() };
        // A megabyte of one large read at a time, then whatever else has come in.
        if !background.is_empty() {
            for _ in 0..background.len() {
                next = if next + 1 < background.len() { next + 1 } else { 0 };
                let turn = background[next].turn();
                if turn == Turn::Over {
                    background.swap_remove(next).close();
                }
                if turn != Turn::Waiting {
                    progress = true;
                    break;
                }
            }
        }
        // A program waits for a page: first in line, a cluster per pass, with other requests between.
        match sys::channel_read(pager_requests, &mut pager_request, &mut [], 0) {
            Ok((16, _)) => {
                progress = true;
                let id = u64::from_le_bytes(pager_request[..8].try_into().unwrap());
                let cluster = u64::from_le_bytes(pager_request[8..].try_into().unwrap());
                if let Some(m) = mapped.iter_mut().find(|m| m.uid == id >> 16) {
                    let index = (id & 0xffff) as usize;
                    if let Err(e) = m.load(index, cluster, &mut scratch) {
                        println!("loading a mapped file: {e}");
                        if let Some(part) = m.parts.get(index) {
                            let _ = sys::mem_supply_failed(part.memory, cluster * CLUSTER);
                        }
                    } else if let Some(part) = m.parts.get(index) {
                        let off = part.start + cluster * CLUSTER;
                        m.asked(off);
                    }
                }
            }
            _ => {}
        }
        if !mapped.is_empty() {
            for _ in 0..mapped.len() {
                next_map = if next_map + 1 < mapped.len() { next_map + 1 } else { 0 };
                let m = &mut mapped[next_map];
                if m.waiting.is_empty() {
                    continue;
                }
                match map_turn(m, &mut clients, ready) {
                    Ok(true) => {
                        progress = true;
                        break;
                    }
                    Ok(false) => {}
                    Err(e) => {
                        for ch in core::mem::take(&mut m.waiting) {
                            let _ = sys::channel_write(ch, &e.to_le_bytes(), &[]);
                            let _ = sys::close(ch);
                        }
                        progress = true;
                        break;
                    }
                }
            }
            // Reading ahead for one of them, when nothing else asked this pass.
            if !progress {
                for m in mapped.iter_mut() {
                    if m.step_ahead(&mut scratch) {
                        progress = true;
                        break;
                    }
                }
            }
            // What nothing uses any more: a last unmap writes its stores back here.
            let mut i = 0;
            while i < mapped.len() {
                let m = &mapped[i];
                if m.holders == 0 && m.waiting.is_empty() {
                    let code = mapped.swap_remove(i).release();
                    if code != 0 {
                        println!("releasing a mapped file: {code}");
                    }
                    progress = true;
                } else {
                    i += 1;
                }
            }
        }
        // Observe closed file capabilities before allocating another inode.
        let mut i = 0;
        while i < clients.len() {
            let (ch, fd, bit) = (clients[i].ch, clients[i].fd, clients[i].bit);
            if signalled & bit == 0 || stopping.is_some() {
                i += 1;
                continue;
            }
            let mut hs = [Handle(0); 1];
            match sys::channel_read(ch, &mut req, &mut hs, 0) {
                Ok((n, nh)) => {
                    progress = true;
                    // There may be more.
                    pending |= bit;
                    let _ = unsafe { lwext4::oscar_maintain() };
                    let op = req.get(..4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
                    // Writes may share a transaction, and reads and asking for the size don't change anything.
                    if !matches!(op, Some(1..=3)) {
                        let _ = unsafe { lwext4::oscar_end_run() };
                    }
                    if op == Some(7) && !readonly {
                        for h in hs.into_iter().take(nh) {
                            let _ = sys::close(h);
                        }
                        if let Err(e) = park_sync(ch, false, &mut parked, &mut mapped) {
                            if sys::channel_write(ch, &e.to_le_bytes(), &[]).is_err() {
                                close_client(clients.swap_remove(i), &mut mapped);
                                continue;
                            }
                        }
                        i += 1;
                        continue;
                    }
                    let result = if op == Some(9) && nh == 1 && !readonly {
                        let parse = || -> Option<(bool, u64)> {
                            Some((u32::from_le_bytes(req.get(4..8)?.try_into().ok()?) != 0, u64::from_le_bytes(req.get(8..16)?.try_into().ok()?)))
                        };
                        let started = parse().ok_or(-22).and_then(|(write, need)| map_file(&mut mapped, fd, hs[0], write, need, pager_kernel, &mut next_uid));
                        if started.is_err() {
                            let _ = sys::close(hs[0]);
                        }
                        started.map(|()| (0i64.to_le_bytes().to_vec(), None))
                    } else {
                        for h in hs.into_iter().take(nh) {
                            let _ = sys::close(h);
                        }
                        handle_file(&req[..n], fd, &mut mapped)
                    };
                    let (out, h) = result.unwrap_or_else(|e| (e.to_le_bytes().to_vec(), None));
                    if sys::channel_write(ch, &out, h.as_slice()).is_err() {
                        if let Some(h) = h {
                            let _ = sys::close(h);
                        }
                        close_client(clients.swap_remove(i), &mut mapped);
                        continue;
                    }
                }
                Err(dross_rt::Error::TimedOut | dross_rt::Error::ShouldWait) => {}
                Err(_) => {
                    progress = true;
                    // Its handle may be reused once closed: a held reply mustn't reach whatever gets it.
                    parked.retain(|p| p.ch != ch);
                    close_client(clients.swap_remove(i), &mut mapped);
                    continue;
                }
            }
            i += 1;
        }
        if let (Some(native), None) = (&mut native, stopping) {
            progress |= native.poll(&mut req, readonly, &mut mapped);
        }
        let mut hs = [Handle(0); 1];
        // With no mount, or while stopping, what follows sees the channel as empty: what is asked meanwhile waits there
        // for the next run.
        match service.filter(|_| stopping.is_none()).map_or(Err(dross_rt::Error::ShouldWait), |service| sys::channel_read(service, &mut req, &mut hs, 0)) {
            Ok((n, nh)) => {
                let service = service.unwrap();
                progress = true;
                let _ = unsafe { lwext4::oscar_end_run() };
                let op = req
                    .get(..4)
                    .map(|b| u32::from_le_bytes(b.try_into().unwrap()));
                // The machine is going down: finish, and answer when the disk is clean.
                if op == Some(19) && n == 4 && nh == 0 {
                    legacy_unmount = true;
                    break;
                }
                if op == Some(9) && !readonly {
                    for h in hs.into_iter().take(nh) {
                        let _ = sys::close(h);
                    }
                    match park_sync(service, false, &mut parked, &mut mapped) {
                        Ok(()) => continue,
                        Err(e) => {
                            if let Err(e) = sys::channel_write(service, &e.to_le_bytes(), &[]) {
                                println!("stopping: can't answer the kernel: {e:?}");
                                break;
                            }
                            continue;
                        }
                    }
                }
                // A sync answered on a channel of its own, so the mount goes on serving lookups while the disk flushes.
                let sync_on = if op == Some(21) && nh == 1 {
                    let ch = hs[0];
                    let held = if readonly {
                        Err(check(unsafe { lwext4::oscar_sync() }).err().unwrap_or(0))
                    } else {
                        park_sync(ch, true, &mut parked, &mut mapped)
                    };
                    // Read-only, or it failed to start: answered now.
                    if let Err(status) = held {
                        Parked { ch, need: None, owned: true }.answer(status);
                    }
                    Some(Ok((0i64.to_le_bytes().to_vec(), None)))
                } else {
                    None
                };
                let result = if let Some(result) = sync_on {
                    result
                } else if op == Some(restart::BARRIER_OP) {
                    for h in hs.into_iter().take(nh) {
                        let _ = sys::close(h);
                    }
                    // After every answer owed for what was read before it: a SYNC on this channel (an older unixd's)
                    // finishes first.
                    if parked.iter().any(|p| p.ch == service && !p.owned) {
                        let status = sync_all(&mut mapped).err().unwrap_or(0);
                        let mut i = 0;
                        while i < parked.len() {
                            if parked[i].ch == service && !parked[i].owned {
                                parked.swap_remove(i).answer(status);
                            } else {
                                i += 1;
                            }
                        }
                    }
                    Ok((restart::barrier(&req[..n]), None))
                } else if op == Some(20) {
                    for h in hs.into_iter().take(nh) {
                        let _ = sys::close(h);
                    }
                    sys::dup(native_changes, dross_abi::rights::READ | dross_abi::rights::MAP | dross_abi::rights::TRANSFER)
                        .map(|page| (0i64.to_le_bytes().to_vec(), Some(page)))
                        .map_err(|_| -12)
                } else if op == Some(14) && nh == 1 {
                    let ch = hs[0];
                    let opened = (|| {
                        if clients.len() >= 8000 {
                            return Err(-24);
                        }
                        clients.try_reserve(1).map_err(|_| -12)?;
                        let flags =
                            u32::from_le_bytes(req.get(4..8).ok_or(-22)?.try_into().unwrap());
                        if readonly && flags & 3 != 0 {
                            return Err(-30);
                        }
                        let p = path(req.get(8..n).ok_or(-22)?)?;
                        let mut fd = 0;
                        check(unsafe {
                            lwext4::oscar_open(p.as_ptr(), (flags & 3) as i32, &mut fd)
                        })?;
                        let bit = client_bit(&clients);
                        if sys::channel_bind(ch, ready, bit).is_err() {
                            let _ = unsafe { lwext4::oscar_close(fd) };
                            return Err(-5);
                        }
                        clients.push(Client { ch, fd, mapped: None, bit, flags: flags & 3 });
                        Ok((0i64.to_le_bytes().to_vec(), None))
                    })();
                    if opened.is_err() {
                        let _ = sys::close(ch);
                    }
                    opened
                } else if op == Some(17) && nh == 1 {
                    let ch = hs[0];
                    let started = (|| {
                        background.try_reserve(1).map_err(|_| -12)?;
                        let p = path(req.get(4..n).ok_or(-22)?)?;
                        background.push(Background::start(ch, &p, ready)?);
                        Ok((0i64.to_le_bytes().to_vec(), None))
                    })();
                    if started.is_err() {
                        let _ = sys::close(ch);
                    }
                    started
                } else {
                    for h in hs.into_iter().take(nh) {
                        let _ = sys::close(h);
                    }
                    handle_as(&req[..n], readonly, &mut mapped, true)
                };
                let (out, h) = result.unwrap_or_else(|e| (e.to_le_bytes().to_vec(), None));
                if let Err(e) = sys::channel_write(service, &out, h.as_slice()) {
                    if let Some(h) = h {
                        let _ = sys::close(h);
                    }
                    println!("stopping: can't answer the kernel: {e:?}");
                    break;
                }
            }
            Err(dross_rt::Error::TimedOut | dross_rt::Error::ShouldWait) => {}
            Err(e) => {
                println!("stopping: can't read from the kernel: {e:?}");
                break;
            }
        }
        // The disk's next writes and flush wait while programs are reading it, for up to READ_TURN_MS after a flush: a
        // program reading files gets the disk between two flushes, not one read per flush.
        // SAFETY: as in fsd_blocks.
        let reading_until = {
            let disk = unsafe { &*disk };
            let (now, turn, gap) = (sys::clock(), READ_TURN_MS * 1_000_000, READ_GAP_MS * 1_000_000);
            (disk.commanded > disk.flush_ended && now < disk.commanded + gap && now < disk.flush_ended + turn)
                .then(|| (disk.commanded + gap).min(disk.flush_ended + turn))
        };
        let reading = reading_until.is_some();
        if !reading {
            if unsafe { lwext4::oscar_flight() } != 0 && !flush_state().0 {
                let _ = unsafe { lwext4::oscar_land() };
                progress = true;
            }
            if !parked.is_empty() {
                let before = parked.len();
                start_parked(&mut parked, &mut mapped);
                answer_parked(&mut parked);
                progress |= parked.len() != before;
            }
        }
        // Like ext4's commit interval: what wasn't synced reaches the disk within 5 s, however busy this is, and a crash
        // loses no more. The clocks start when there is something to do. While the disk flushes, they wait: its reply
        // wakes this loop.
        let disk_busy = reading || busy();
        let (uncommitted, unfinished) = {
            let now = sys::clock();
            let dirty = unsafe { lwext4::oscar_dirty() };
            let uncommitted = dirty & 1 != 0 || mapped.iter().any(|m| m.writes);
            if !uncommitted {
                commit_at = now.saturating_add(COMMIT_MS * 1_000_000);
            } else if now >= commit_at && !disk_busy {
                let _ = sync_begin(&mut mapped);
                commit_at = now.saturating_add(COMMIT_MS * 1_000_000);
            }
            if dirty & 2 == 0 {
                checkpoint_at = now.saturating_add(CHECKPOINT_MS * 1_000_000);
            } else if now >= checkpoint_at && !disk_busy && !busy() {
                let _ = write_back(&mut mapped);
                let _ = unsafe { lwext4::oscar_checkpoint_begin() };
                checkpoint_at = now.saturating_add(CHECKPOINT_MS * 1_000_000);
            }
            let dirty = unsafe { lwext4::oscar_dirty() };
            (dirty & 1 != 0 || mapped.iter().any(|m| m.writes), dirty & 2 != 0)
        };
        if !progress {
            let (uncommitted, unfinished) = if busy() { (false, false) } else { (uncommitted, unfinished) };
            let deadline = match (uncommitted, unfinished) {
                (false, false) => dross_rt::FOREVER,
                (true, false) => commit_at,
                (false, true) => checkpoint_at,
                (true, true) => commit_at.min(checkpoint_at),
            };
            // After an error, watch for the disk having left and come back, or for a new run of its provider (a new
            // generation, or ESTALE): fsd then maps the provider's window again and mounts afresh, with no reboot.
            // ESTALE alone is enough: a file-data read that gets it sets no ext4 error (adapter.c dev_read), and with
            // the metadata cached nothing else would (hallow, usb-crash-274).
            // SAFETY: as in fsd_blocks, this thread is the disk's one user.
            let failing = unsafe { (*disk).stale }
                || (unsafe { lwext4::oscar_error() } != 0 && (generation.is_some() || provider.is_some()));
            if failing {
                // SAFETY: as above.
                let disk = unsafe { &mut *disk };
                let _ = disk.settle();
                let mut now = disk.generation();
                // A broker connection that died with its provider's run: connect again through the view, then ask the
                // new run for its window and mount afresh as for any new run.
                if disk.lost && let Some(provider) = provider.as_mut() {
                    match provider.connect() {
                        Ok(reached) => {
                            let _ = sys::close(disk.ch);
                            disk.ch = reached.endpoint.into_raw();
                            disk.lost = false;
                            disk.flushing = false;
                            disk.stale = true;
                            let _ = sys::channel_bind(disk.ch, ready, 1);
                            println!("the disk's provider restarted: connected again (instance {})", reached.instance);
                            now = disk.generation();
                        }
                        Err(e) => {
                            println!("the disk's provider is gone and didn't come back ({e:?}): staying failed");
                            disk.lost = false;
                        }
                    }
                }
                // A provider's new run found while nothing was in flight: if it serves the same disk (`recover`: its
                // window, the disk part of GENERATION and the superblock), the mount and every open file go on, as for
                // a request that met the new run. A remount, which ends the open files, only when it doesn't.
                let fresh = disk.stale || (now.is_some() && now != generation);
                if fresh && !disk.lost && unsafe { lwext4::oscar_error() } == 0 && disk.recover() {
                    generation = disk.generation();
                } else if disk.stale || (now.is_some() && now != generation) {
                    match disk.refresh() {
                        Ok(()) => {
                            generation = disk.generation();
                            disk.failed = false;
                            refresh_refused = false;
                            match check(unsafe { lwext4::oscar_remount(block_size as u32, blocks, readonly as i32) }) {
                                Ok(()) => println!("the disk came back (generation {generation:?}): window asked for again, mounted again"),
                                Err(e) => println!("the disk came back (generation {generation:?}): mount failed: {e}"),
                            }
                        }
                        Err(e) => {
                            if !refresh_refused {
                                println!("the disk's provider changed and refuses a new window ({e}): staying failed");
                                refresh_refused = true;
                            }
                            // Ask again only when the provider says something new.
                            disk.stale = false;
                            generation = now.or(generation);
                        }
                    }
                }
            }
            let deadline = if failing { deadline.min(sys::after_ms(200)) } else { deadline };
            let deadline = reading_until.map_or(deadline, |at| deadline.min(at));
            let deadline = stopping.map_or(deadline, |until| deadline.min(until));
            match sys::notify_wait(ready, deadline) {
                Ok(bits) => pending |= bits,
                Err(dross_rt::Error::TimedOut) => {}
                Err(e) => {
                    println!("stopping: can't wait for work: {e:?}");
                    break;
                }
            }
        }
    }
    if stopping.is_some() {
        // SAFETY: as in fsd_blocks; the loop has ended.
        let disk = unsafe { &mut *disk };
        let state = Running { clients, mapped, background, parked, native, pager: (pager_kernel, pager_requests), page: native_changes, next_uid };
        return Ok(stop(run, disk, owned_block, readonly, state));
    }
    let mut drain_error = 0;
    // Syncs still held finish before their channels close.
    if !parked.is_empty() {
        let status = sync_all(&mut mapped).err().unwrap_or(0);
        drain_error = status;
        for p in parked {
            p.answer(status);
        }
    }
    for client in clients {
        let error = close_client(client, &mut mapped);
        if drain_error == 0 { drain_error = error; }
    }
    if let Some(native) = native {
        let error = native.close(&mut mapped);
        if drain_error == 0 { drain_error = error; }
    }
    for m in mapped {
        let error = m.release();
        if drain_error == 0 { drain_error = error; }
    }
    for b in background {
        let error = b.close();
        if drain_error == 0 { drain_error = error; }
    }
    // Attempt the real checkpoint/unmount even after an earlier drain failure,
    // but never acknowledge that failure as a clean shutdown.
    let unmounted = if readonly { 0 } else { check(unsafe { lwext4::oscar_unmount() }).err().unwrap_or(0) };
    // SAFETY: as in fsd_blocks; the filesystem loop has ended.
    let settled = unsafe { &mut *disk }.settle().err().map_or(0, |e| -e.abs());
    if drain_error != 0 || unmounted != 0 || settled != 0 {
        println!("fsd: shutdown incomplete (writeback {drain_error}, unmount {unmounted}, flush {settled})");
    }
    let report = storage_shutdown::Report { writeback: drain_error, unmount: unmounted, flush: settled };
    let result = report.status();
    if let (true, Some(service)) = (legacy_unmount, service) {
        let _ = sys::channel_write(service, &result.to_le_bytes(), &[]);
    }
    if let Some(reply) = native_reply {
        let _ = sys::channel_write(reply, &report.encode(), &[]);
        let _ = sys::close(reply);
    }
    Ok(i32::from(result != 0))
}
