//! ata-check: one of atad's disks checked from outside, as a client of its block channel (`block`). user/atad/
//! test-qemu.py writes the disk images and reads them back afterwards. `%mode` picks what is checked:
//!
//! - `disk`: INFO says `%sectors`. The sectors test-qemu.py stamped 0 (the first and last 2048, and 2048 on each side
//!   of sector 2^28 on a disk that has it) read back as stamped, in requests of the whole window: eight commands
//!   each. Then writes, stamped 1, read back: 600 sectors at 4096, across command boundaries; the last sector; on a
//!   disk past 2^28 sectors, 600 sectors across the last that 28-bit commands reach. Requests past the end, of no
//!   sectors or larger than the window are refused, and a flush succeeds. With `%writable=0` every write is refused
//!   and the disk is left as it was.
//! - `none`: INFO says there is no disk at the position.
//! - `survey`: a disk with someone's data on it (the VAIO's, with Windows XP), only ever read; atad's line has no
//!   `%writable=1` either. INFO (and `%sectors` when given), sector 0's partition table and disk signature (with
//!   `%signature`, the one Windows recorded), the first sector of each partition, the last sector, and `%mib` MiB
//!   (16) read from the start and timed; with `@boot-log=system`, with how busy the processors were meanwhile.
//! - `restart`: writes in a loop, each 64 sectors stamped with its number, while a second thread has init restart
//!   the service `%target` and then end a run of it as a crash would (`initctl`). After each the client does what
//!   fsd does: on ESTALE it resynchronises (RESET, then INFO for the new run's window) and sends again the write
//!   whose answer it lost. Every write answered is read back at the end, and the stamp each slot should hold is
//!   logged for test-qemu.py, which finds the same on the image.
//!
//! A sector's stamp is in its contents with its own address (`sector`), so a sector read from the wrong place or
//! left from an earlier write doesn't pass.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, string::String, vec, vec::Vec};
use core::sync::atomic::{AtomicU64, Ordering};
use dross_rt::{
    Handle,
    abi::vm,
    bootstrap::Bootstrap,
    deadline::Duration,
    initctl::{CONNECT, NAME_BYTES, Op, REPLY_BYTES, REQUEST, REQUEST_BYTES},
    println,
    protocol::block::{EINVAL, ESTALE, FLUSH, GENERATION, INFO, READ, WINDOW, WRITE, is_reset_reply, reset_request},
    sys, thread,
};
dross_rt::main!(main);

const SECTOR: usize = 512;
const PER_WINDOW: u64 = (WINDOW / SECTOR) as u64;
/// What test-qemu.py stamps at both ends of the disk and on each side of sector 2^28.
const STAMPED: u64 = 2048;
const LBA28_END: u64 = 1 << 28;
/// How long an answer may take: a restart's stop and start, and a crashed run's five-second wait, are within it.
const ANSWER_MS: u64 = 60_000;
const ENODEV: i64 = -19;
const EROFS: i64 = -30;
/// `restart`: where the writes go, in slots of SLOT sectors, round and round.
const RESTART_AT: u64 = 8192;
const SLOT: u64 = 64;
const SLOTS: u64 = 256;
/// Writes before each of the two restarts, and after the second.
const BETWEEN: u64 = 48;
/// A loop that reaches this many writes has waited too long for its restarts.
const MOST_WRITES: u64 = 50_000;
const RESTART_STAMP: u64 = 1000;

/// Sector `lba` stamped `stamp`: the address and the stamp, then bytes made from both.
fn sector(lba: u64, stamp: u64) -> [u8; SECTOR] {
    let mut bytes: [u8; SECTOR] = core::array::from_fn(|at| ((at as u64 * 31 + lba * 7 + stamp * 101) ^ lba >> 8) as u8);
    bytes[..8].copy_from_slice(&lba.to_le_bytes());
    bytes[8..16].copy_from_slice(&stamp.to_le_bytes());
    bytes
}

/// The first sector in `bytes` (from `lba`) that isn't stamped `stamp`, and what it holds instead.
fn mismatch(bytes: &[u8], lba: u64, stamp: u64) -> Option<String> {
    bytes.chunks_exact(SECTOR).zip(lba..).find(|(found, lba)| *found != sector(*lba, stamp)).map(|(found, lba)| {
        let word = |at: usize| u64::from_le_bytes(found[at..at + 8].try_into().unwrap());
        format!("sector {lba} holds address {} stamp {}, not stamp {stamp}", word(0), word(8))
    })
}

/// The client's side of the block channel.
struct Disk {
    channel: Handle,
    window: &'static mut [u8],
    blocks: u64,
    nonce: u64,
    resyncs: u32,
}

impl Disk {
    /// The answer to INFO: status, block size, blocks, and the window if one came with it.
    fn info(channel: Handle) -> Result<(u32, u64, Option<&'static mut [u8]>), i64> {
        sys::channel_write(channel, &[INFO], &[]).map_err(|_| i64::MIN)?;
        let mut reply = [0u8; 20];
        let mut handles = [Handle(0); 1];
        let (length, attached) = sys::channel_read(channel, &mut reply, &mut handles, sys::after_ms(ANSWER_MS)).map_err(|_| i64::MIN)?;
        let status = i64::from_le_bytes(reply[..8].try_into().unwrap());
        if status != 0 || length != 20 {
            return Err(if status != 0 { status } else { i64::MIN });
        }
        let window = match attached {
            0 => None,
            _ => {
                let size = sys::mem_size(handles[0]).map_err(|_| i64::MIN)?;
                let at = sys::vm_map(handles[0], 0, size, 0, vm::READ | vm::WRITE).map_err(|_| i64::MIN)?;
                // SAFETY: a mapping of the window this program keeps until it is replaced, and never unmaps.
                Some(unsafe { core::slice::from_raw_parts_mut(at as *mut u8, size as usize) })
            }
        };
        Ok((u32::from_le_bytes(reply[8..12].try_into().unwrap()), u64::from_le_bytes(reply[12..20].try_into().unwrap()), window))
    }

    fn open(channel: Handle) -> Result<Self, i64> {
        let (block_size, blocks, window) = Self::info(channel)?;
        let window = window.ok_or(i64::MIN)?;
        if block_size != SECTOR as u32 || window.len() < WINDOW {
            return Err(EINVAL);
        }
        Ok(Self { channel, window, blocks, nonce: 0, resyncs: 0 })
    }

    /// One request and the first word of its answer; i64::MIN if the channel failed or nothing came in time.
    fn ask(&self, request: &[u8]) -> (i64, u64) {
        if sys::channel_write(self.channel, request, &[]).is_err() {
            return (i64::MIN, 0);
        }
        let mut reply = [0u8; 16];
        match sys::channel_read(self.channel, &mut reply, &mut [], sys::after_ms(ANSWER_MS)) {
            Ok((8 | 16, 0)) => (i64::from_le_bytes(reply[..8].try_into().unwrap()), u64::from_le_bytes(reply[8..].try_into().unwrap())),
            _ => (i64::MIN, 0),
        }
    }

    fn io(&self, op: u8, lba: u64, count: u32) -> i64 {
        let mut request = [0u8; 13];
        request[0] = op;
        request[1..9].copy_from_slice(&lba.to_le_bytes());
        request[9..13].copy_from_slice(&count.to_le_bytes());
        self.ask(&request).0
    }

    fn generation(&self) -> Option<u64> {
        match self.ask(&[GENERATION]) {
            (0, generation) => Some(generation),
            _ => None,
        }
    }

    /// After an ESTALE: what fsd does when its provider has a new run. RESET, every answer before RESET's own
    /// dropped, then INFO, whose window replaces the one held.
    fn resync(&mut self) -> Result<(), String> {
        self.nonce += 1;
        self.resyncs += 1;
        sys::channel_write(self.channel, &reset_request(self.nonce), &[]).map_err(|error| format!("RESET: {error:?}"))?;
        let deadline = sys::after_ms(ANSWER_MS);
        loop {
            let mut reply = [0u8; 20];
            let mut handles = [Handle(0); 1];
            let (length, attached) = sys::channel_read(self.channel, &mut reply, &mut handles, deadline).map_err(|error| format!("waiting for RESET's answer: {error:?}"))?;
            handles[..attached].iter().for_each(|&handle| { let _ = sys::close(handle); });
            if is_reset_reply(&reply[..length], self.nonce) {
                break;
            }
        }
        let (_, blocks, window) = Self::info(self.channel).map_err(|status| format!("INFO after RESET: {status}"))?;
        if blocks != self.blocks {
            return Err(format!("the disk has {blocks} sectors after RESET, not {}", self.blocks));
        }
        self.window = window.ok_or("INFO after RESET came without a window")?;
        Ok(())
    }

    /// Reads `count` sectors at `lba` and compares them with `stamp`.
    fn compare(&self, lba: u64, count: u64, stamp: u64) -> Result<(), String> {
        match self.io(READ, lba, count as u32) {
            0 => mismatch(&self.window[..count as usize * SECTOR], lba, stamp).map_or(Ok(()), Err),
            status => Err(format!("a read of {count} sectors at {lba} answered {status}")),
        }
    }

    /// As `compare`, for sectors `first` up to `end`, in requests of the whole window.
    fn compare_range(&self, first: u64, end: u64, stamp: u64) -> Result<(), String> {
        (first..end).step_by(PER_WINDOW as usize).try_for_each(|lba| self.compare(lba, PER_WINDOW.min(end - lba), stamp))
    }

    fn flush(&self) -> i64 {
        self.ask(&[FLUSH]).0
    }

    /// Writes `count` sectors stamped `stamp` at `lba`: the answer.
    fn write(&mut self, lba: u64, count: u64, stamp: u64) -> i64 {
        for (bytes, lba) in self.window[..count as usize * SECTOR].chunks_exact_mut(SECTOR).zip(lba..) {
            bytes.copy_from_slice(&sector(lba, stamp));
        }
        self.io(WRITE, lba, count as u32)
    }
}

/// Counts the checks and says how each went.
#[derive(Default)]
struct Checks {
    passed: u32,
    failed: u32,
}

impl Checks {
    fn check(&mut self, what: &str, result: Result<(), String>) {
        match result {
            Ok(()) => {
                self.passed += 1;
                println!("ok: {what}");
            }
            Err(why) => {
                self.failed += 1;
                println!("FAILED: {what}: {why}");
            }
        }
    }
    fn answer(&mut self, what: &str, got: i64, want: i64) {
        self.check(what, if got == want { Ok(()) } else { Err(format!("answered {got}, not {want}")) });
    }
}

/// The ranges test-qemu.py stamps 0 on a disk of `blocks` sectors.
fn stamped(blocks: u64) -> Vec<(u64, u64)> {
    let mut ranges = vec![(0, STAMPED.min(blocks)), (blocks.saturating_sub(STAMPED), blocks)];
    if blocks > LBA28_END + STAMPED {
        ranges.push((LBA28_END - STAMPED, LBA28_END + STAMPED));
    }
    ranges
}

/// The writes `disk` makes: (first sector, sectors), each stamped 1.
fn writes(blocks: u64) -> Vec<(u64, u64)> {
    let mut writes = vec![(4096, 600), (blocks - 1, 1)];
    if blocks > LBA28_END + STAMPED {
        writes.push((LBA28_END - 1 - 300, 600));
    }
    writes
}

fn disk(boot: &Bootstrap, checks: &mut Checks) {
    let Some(channel) = boot.handle("block") else {
        return checks.check("the block channel", Err(String::from("no `block` handle")));
    };
    let mut disk = match Disk::open(channel) {
        Ok(disk) => disk,
        Err(status) => return checks.check("INFO and the window", Err(format!("answered {status}"))),
    };
    let want = boot.value_u64("sectors").unwrap_or(0);
    checks.check(&format!("INFO: {} sectors of {SECTOR} bytes", disk.blocks), if disk.blocks == want { Ok(()) } else { Err(format!("not {want}")) });
    println!("generation {:#x}", disk.generation().unwrap_or(0));
    let blocks = disk.blocks;
    for (first, end) in stamped(blocks) {
        checks.check(&format!("sectors {first} to {} read as stamped, in requests of up to {PER_WINDOW}", end - 1), disk.compare_range(first, end, 0));
    }
    checks.check("the last sector alone", disk.compare(blocks - 1, 1, 0));
    checks.answer("a read past the last sector", disk.io(READ, blocks, 1), EINVAL);
    checks.answer("a read across the last sector", disk.io(READ, blocks - 1, 2), EINVAL);
    checks.answer("a read of no sectors", disk.io(READ, 0, 0), EINVAL);
    checks.answer("a read larger than the window", disk.io(READ, 0, PER_WINDOW as u32 + 1), EINVAL);
    if boot.value("writable") == Some("0") {
        for (lba, count) in writes(blocks) {
            checks.answer(&format!("a write of {count} sectors at {lba} on a read-only disk"), disk.write(lba, count, 1), EROFS);
        }
        checks.check("the disk unchanged", stamped(blocks).into_iter().try_for_each(|(first, end)| disk.compare_range(first, end, 0)));
    } else {
        for (lba, count) in writes(blocks) {
            let written = match disk.write(lba, count, 1) {
                0 => disk.compare(lba, count, 1),
                status => Err(format!("answered {status}")),
            };
            checks.check(&format!("{count} sectors written at {lba} read back"), written);
        }
        checks.check("the stamped start of the disk unchanged by the writes", disk.compare(0, STAMPED.min(blocks), 0));
    }
    checks.answer("a flush", disk.flush(), 0);
}

/// What a partition's first sector says: an NTFS boot sector's geometry, an extended partition's first entry, or its
/// first bytes.
fn first_sector(kind: u8, bytes: &[u8]) -> String {
    let word = |at: usize| u16::from_le_bytes([bytes[at], bytes[at + 1]]);
    if &bytes[3..11] == b"NTFS    " {
        let sectors = u64::from_le_bytes(bytes[0x28..0x30].try_into().unwrap());
        return format!("NTFS, {} bytes a sector, {} sectors a cluster, {sectors} sectors", word(0x0b), bytes[0x0d]);
    }
    if matches!(kind, 0x05 | 0x0f | 0x85) && bytes[510..512] == [0x55, 0xaa] {
        let entry = &bytes[446..462];
        let first = u32::from_le_bytes(entry[8..12].try_into().unwrap());
        let count = u32::from_le_bytes(entry[12..16].try_into().unwrap());
        return format!("extended; its first entry type {:#04x}, {count} sectors from {first} on", entry[4]);
    }
    format!("begins {:02x?}", &bytes[..16])
}

fn survey(boot: &Bootstrap, checks: &mut Checks) {
    let Some(channel) = boot.handle("block") else {
        return checks.check("the block channel", Err(String::from("no `block` handle")));
    };
    let disk = match Disk::open(channel) {
        Ok(disk) => disk,
        Err(status) => return checks.check("INFO and the window", Err(format!("answered {status}"))),
    };
    let blocks = disk.blocks;
    let size = format!("INFO: {blocks} sectors of {SECTOR} bytes ({} MB)", blocks * SECTOR as u64 / 1_000_000);
    match boot.value_u64("sectors") {
        Some(want) => checks.check(&size, if blocks == want { Ok(()) } else { Err(format!("not {want}")) }),
        None => println!("{size}"),
    }
    let mut partitions = Vec::new();
    let table = match disk.io(READ, 0, 1) {
        0 if disk.window[510..512] == [0x55, 0xaa] => {
            let mbr = &disk.window[..SECTOR];
            let signature = u32::from_le_bytes(mbr[440..444].try_into().unwrap());
            println!("sector 0: disk signature {signature:#010x}");
            for (index, entry) in mbr[446..510].chunks_exact(16).enumerate().filter(|(_, entry)| entry[4] != 0) {
                let first = u64::from(u32::from_le_bytes(entry[8..12].try_into().unwrap()));
                let count = u64::from(u32::from_le_bytes(entry[12..16].try_into().unwrap()));
                let active = if entry[0] & 0x80 != 0 { ", active" } else { "" };
                println!("partition {}: type {:#04x}{active}, sectors {first} to {}", index + 1, entry[4], (first + count).saturating_sub(1));
                partitions.push((index + 1, entry[4], first, count));
            }
            match boot.value_u64("signature") {
                Some(want) if u64::from(signature) != want => Err(format!("disk signature {signature:#010x}, not {want:#010x}")),
                _ => Ok(()),
            }
        }
        0 => Err(format!("it ends {:02x?}, not 55 aa", &disk.window[510..512])),
        status => Err(format!("answered {status}")),
    };
    checks.check("sector 0 holds a partition table", table);
    for &(number, kind, first, count) in &partitions {
        if first + count > blocks || first == 0 {
            checks.check(&format!("partition {number}"), Err(format!("sectors {first} and {count} more don't fit {blocks}")));
            continue;
        }
        let read = match disk.io(READ, first, 1) {
            0 => {
                println!("partition {number}: {}", first_sector(kind, &disk.window[..SECTOR]));
                Ok(())
            }
            status => Err(format!("answered {status}")),
        };
        checks.check(&format!("partition {number}'s first sector read"), read);
    }
    checks.answer("the last sector read", disk.io(READ, blocks - 1, 1), 0);
    checks.answer("a read past the last sector refused", disk.io(READ, blocks, 1), EINVAL);
    let mib = boot.value_u64("mib").unwrap_or(16);
    let sectors = ((mib << 20) / SECTOR as u64).min(blocks);
    let system = boot.handle("system");
    let busy = cpu_busy(system);
    let start = sys::clock();
    let read = (0..sectors).step_by(PER_WINDOW as usize).try_for_each(|lba| match disk.io(READ, lba, PER_WINDOW.min(sectors - lba) as u32) {
        0 => Ok(()),
        status => Err(format!("a read of up to {PER_WINDOW} sectors at {lba} answered {status}")),
    });
    let took = sys::clock().saturating_sub(start).max(1);
    let busy = match (busy, cpu_busy(system)) {
        (Some(before), Some(after)) => format!(", processors {}% busy", (after - before) * 100 / took),
        _ => String::new(),
    };
    let micros = (took / 1000).max(1);
    let rate = sectors * SECTOR as u64 * 1_000_000 / micros / 1000;
    checks.check(&format!("{mib} MiB read from the start in {} ms: {rate} kB/s{busy}", micros / 1000), read);
}

/// The time every processor has spent running something other than its idle loop, from the kernel's counts
/// (`SYSTEM_CPU_TIME`, which the system resource reads), in ns; None without the resource.
fn cpu_busy(system: Option<Handle>) -> Option<u64> {
    let system = system?;
    let mut total = 0;
    for cpu in 0..64 {
        match sys::raw(dross_rt::abi::sys::SYSTEM_CPU_TIME, [system.0 as u64, cpu, 0, 0, 0, 0]) {
            Ok(value) => total += value,
            Err(dross_rt::Error::OutOfRange) => return Some(total),
            Err(_) => return None,
        }
    }
    None
}

fn none(boot: &Bootstrap, checks: &mut Checks) {
    let Some(channel) = boot.handle("block") else {
        return checks.check("the block channel", Err(String::from("no `block` handle")));
    };
    match Disk::info(channel) {
        Err(status) => checks.answer("INFO with no disk at the position", status, ENODEV),
        Ok((_, blocks, _)) => checks.check("INFO with no disk at the position", Err(format!("a disk of {blocks} sectors"))),
    }
}

/// Writes answered so far, for the restarting thread.
static WRITTEN: AtomicU64 = AtomicU64::new(0);
/// The restarting thread's progress: 1 restarted, 2 also ended a run, 3 finished; u64::MAX if initctl failed.
static RESTARTS: AtomicU64 = AtomicU64::new(0);

/// One initctl request for `target`; true if init did it.
fn initctl(control: Handle, op: Op, target: &str) -> bool {
    let Ok((client, server)) = sys::channel_create() else { return false };
    let mut connect = [0u8; 8];
    connect[..4].copy_from_slice(CONNECT);
    connect[4..].copy_from_slice(&sys::process_self_id().to_le_bytes());
    let mut request = [0u8; REQUEST_BYTES];
    request[..4].copy_from_slice(REQUEST);
    request[4..8].copy_from_slice(&(op as u32).to_le_bytes());
    request[16..16 + target.len()].copy_from_slice(target.as_bytes());
    let mut reply = [0u8; REPLY_BYTES];
    let done = sys::channel_write(control, &connect, &[server]).is_ok()
        && sys::channel_write(client, &request, &[]).is_ok()
        && matches!(sys::channel_read(client, &mut reply, &mut [], sys::after_ms(90_000)), Ok((REPLY_BYTES, 0)))
        && reply[4..8] == [0; 4]
        && reply[8] == 2;
    let _ = sys::close(client);
    done
}

/// The restarting thread: a restart once BETWEEN writes are answered, a crash once BETWEEN more are.
fn restarter(control: Handle, target: String) {
    let mut after = BETWEEN;
    for (step, op) in [Op::Restart, Op::Kill].into_iter().enumerate() {
        while WRITTEN.load(Ordering::Acquire) < after {
            thread::sleep(Duration::from_millis(5));
        }
        let asked = WRITTEN.load(Ordering::Acquire);
        if !initctl(control, op, &target) {
            println!("initctl {op:?} {target} failed");
            RESTARTS.store(u64::MAX, Ordering::Release);
            return;
        }
        let answered = WRITTEN.load(Ordering::Acquire);
        println!("initctl {op:?} {target} done: asked after write {asked}, answered after write {answered}");
        after = answered + BETWEEN;
        RESTARTS.store(step as u64 + 1, Ordering::Release);
    }
    RESTARTS.store(3, Ordering::Release);
}

fn restart(boot: &Bootstrap, checks: &mut Checks) {
    let (Some(channel), Some(control)) = (boot.handle("block"), boot.handle("initctl")) else {
        return checks.check("the block and initctl channels", Err(String::from("missing")));
    };
    let target = String::from(boot.value("target").unwrap_or("atad"));
    if target.is_empty() || target.len() > NAME_BYTES {
        return checks.check("the target", Err(target));
    }
    let mut disk = match Disk::open(channel) {
        Ok(disk) => disk,
        Err(status) => return checks.check("INFO and the window", Err(format!("answered {status}"))),
    };
    let first = disk.generation();
    if let Err(error) = thread::spawn(u64::MAX, move || restarter(control, target)) {
        return checks.check("the restarting thread", Err(format!("{error:?}")));
    }
    // Each slot's last stamp: what the disk must hold there at the end.
    let mut last = [None; SLOTS as usize];
    let mut writes = 0u64;
    let mut finished_at = None;
    let mut failure = None;
    while failure.is_none() && finished_at.is_none_or(|at| writes < at + BETWEEN) && writes < MOST_WRITES {
        let slot = writes % SLOTS;
        let (lba, stamp) = (RESTART_AT + slot * SLOT, RESTART_STAMP + writes);
        let mut status = disk.write(lba, SLOT, stamp);
        while status == ESTALE {
            if let Err(why) = disk.resync() {
                failure = Some(why);
                break;
            }
            println!("write {writes}: a new run of the disk's provider, generation {:#x}; sending it again", disk.generation().unwrap_or(0));
            status = disk.write(lba, SLOT, stamp);
        }
        if failure.is_some() {
            break;
        }
        if status != 0 {
            failure = Some(format!("write {writes} of {SLOT} sectors at {lba} answered {status}"));
            break;
        }
        last[slot as usize] = Some(stamp);
        writes += 1;
        WRITTEN.store(writes, Ordering::Release);
        match RESTARTS.load(Ordering::Acquire) {
            u64::MAX => failure = Some(String::from("initctl failed")),
            3 if finished_at.is_none() => finished_at = Some(writes),
            _ => {}
        }
    }
    checks.check(&format!("{writes} writes answered across a restart and a crash, {} resynchronisations", disk.resyncs), match failure {
        Some(why) => Err(why),
        None if finished_at.is_none() => Err(String::from("the restarts did not finish")),
        None if disk.resyncs < 2 => Err(String::from("no new run was seen")),
        None => Ok(()),
    });
    let read_back = last.iter().enumerate().filter_map(|(slot, stamp)| Some((slot as u64, (*stamp)?)))
        .try_for_each(|(slot, stamp)| disk.compare(RESTART_AT + slot * SLOT, SLOT, stamp));
    checks.check("every write answered reads back, the last to each slot", read_back);
    checks.answer("a flush", disk.flush(), 0);
    let now = disk.generation();
    println!("generation {:#x} before, {:#x} after", first.unwrap_or(0), now.unwrap_or(0));
    checks.check("the generation is the third run's", match now {
        Some(generation) if generation >> 32 == 3 && Some(generation) != first => Ok(()),
        other => Err(format!("{other:#x?}")),
    });
    for (slot, stamp) in last.iter().enumerate() {
        if let Some(stamp) = stamp {
            println!("slot {slot} at {} stamp {stamp}", RESTART_AT + slot as u64 * SLOT);
        }
    }
}

fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("ata-check bootstrap");
    let mut checks = Checks::default();
    let mode = boot.value("mode").unwrap_or("");
    match mode {
        "disk" => disk(&boot, &mut checks),
        "none" => none(&boot, &mut checks),
        "survey" => survey(&boot, &mut checks),
        "restart" => restart(&boot, &mut checks),
        _ => checks.check("the mode", Err(format!("unknown mode {mode:?}"))),
    }
    println!("{mode}: {} passed, {} failed", checks.passed, checks.failed);
    (checks.failed != 0 || checks.passed == 0) as i32
}
