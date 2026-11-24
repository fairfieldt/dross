//! Checks nvmed from outside, as a client. `%mode` picks what:
//! `files`: through fsd. The first boot on a disk writes and syncs, the next checks that it lasted and removes it.
//! `block`: the block protocol directly, on a disk where LBA 2048 fails one read and LBA 4096 one write.
//! `hang`: the first write never finishes, on a disk throttled so that it can't.
//! `files-fail`: through fsd on a disk that fails every write, which must end in errors and a clean stop, not a hang.
//! `raw`: the block protocol directly on a whole disk with no failures, which it overwrites. Times its transfers.
//! `install`: writes the filesystem in `fixture` to the start of the disk, erasing what's there, so `files` can follow.
//! `speed`: sustained rates and a request-size sweep, past the filesystem's blocks. `files-speed`: rates through fsd.
//! `read-only`: reads, and writes refused before the device sees them. For a disk whose contents matter.
//! Then it ends the client side and takes nvmed's report of how the controller stopped. `user/nvmed/test-qemu.py` runs these.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, string::String, vec::Vec};
use dross_abi::vm;
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    println,
    protocol::filesystem::{Directory, FileError, open_flags::{CREATE, READ, TRUNCATE, WRITE}},
    sys,
};
use nvmed::service::{EINVAL, EIO, EROFS};
dross_rt::main!(main);

const DIRECTORY: &str = "nvme-check";
const LARGE: &str = "nvme-check/large.bin";
const SMALL: &str = "nvme-check/small.txt";
const RENAMED: &str = "nvme-check/renamed.txt";
const SMALL_TEXT: &[u8] = b"Dross NVMe\n";
const LARGE_BYTES: usize = 3 << 20;
const REWRITE_AT: usize = 1 << 20;
const REWRITE: &[u8] = b"rewritten in place";
const READ_FAILS_AT: u64 = 2048;
const WRITE_FAILS_AT: u64 = 4096;
const PATTERN_AT: u64 = 16384;
const TIMED_BYTES: u64 = 64 << 20;
const FIXTURE_BLOCK: usize = 4096;
/// Past any installed filesystem, so `speed` leaves that alone.
const SPEED_AT: u64 = 1 << 21;
const SUSTAIN_S: u64 = 40;
const REPORT_S: u64 = 10;
const SWEEP_S: u64 = 3;
const FILES_SPEED_BYTES: usize = 32 << 20;

fn soon() -> Deadline {
    Deadline::from_now(Duration::from_secs(300))
}

fn pattern(length: usize, seed: u8) -> Vec<u8> {
    (0..length).map(|at| (at ^ (at >> 8) ^ (at >> 16)) as u8 ^ seed).collect()
}

fn large_file() -> Vec<u8> {
    let mut large = pattern(LARGE_BYTES, 0);
    large[REWRITE_AT..REWRITE_AT + REWRITE.len()].copy_from_slice(REWRITE);
    large
}

fn write_phase(root: &mut Directory) -> Result<(), FileError> {
    root.create_directory(DIRECTORY, soon())?;
    let mut file = root.open(LARGE, WRITE | CREATE | TRUNCATE, soon())?;
    file.write_all(0, &pattern(LARGE_BYTES, 0), soon())?;
    file.sync(soon())?;
    file.write_all(REWRITE_AT as u64, REWRITE, soon())?;
    file.sync(soon())?;
    let mut small = root.open(SMALL, WRITE | CREATE | TRUNCATE, soon())?;
    small.write_all(0, SMALL_TEXT, soon())?;
    small.sync(soon())?;
    root.rename(SMALL, RENAMED, soon())?;
    root.sync(soon())?;
    if root.open(LARGE, READ, soon())?.read_to_end(4 << 20, soon())? != large_file() {
        println!("the large file reads back wrong");
        return Err(FileError::Failed);
    }
    Ok(())
}

fn verify_phase(root: &mut Directory) -> Result<(), FileError> {
    let large = root.open(LARGE, READ, soon())?.read_to_end(4 << 20, soon())?;
    let small = root.open(RENAMED, READ, soon())?.read_to_end(4096, soon())?;
    if large != large_file() || small != SMALL_TEXT {
        println!("what was written didn't last: {} bytes, {:?}", large.len(), small.len());
        return Err(FileError::Failed);
    }
    root.remove(LARGE, soon())?;
    root.remove(RENAMED, soon())?;
    root.remove(DIRECTORY, soon())?;
    root.sync(soon())
}

fn rate(bytes: u64, nanoseconds: u64) -> u64 {
    bytes * 1000 / nanoseconds.max(1)
}

fn files_speed(boot: &Bootstrap) -> bool {
    // SAFETY: the bootstrap's handle, used only here.
    let Ok(mut root) = Directory::new(unsafe { OwnedHandle::from_raw(boot.handle("files").expect("files")) }) else {
        return false;
    };
    let data = pattern(FILES_SPEED_BYTES, 0x33);
    let result = (|| {
        let started = sys::clock();
        let mut file = root.open("speed.bin", WRITE | CREATE | TRUNCATE, soon())?;
        file.write_all(0, &data, soon())?;
        file.sync(soon())?;
        let wrote = sys::clock() - started;
        // lwext4's cache is smaller than this file, so most of it comes from the drive.
        let started = sys::clock();
        let back = root.open("speed.bin", READ, soon())?.read_to_end(FILES_SPEED_BYTES + 1, soon())?;
        let read = sys::clock() - started;
        println!("{} MiB file through fsd, synced: write {} MB/s, read {} MB/s", FILES_SPEED_BYTES >> 20, rate(data.len() as u64, wrote), rate(data.len() as u64, read));
        root.remove("speed.bin", soon())?;
        root.sync(soon())?;
        if back == data { Ok(()) } else { Err(FileError::Failed) }
    })();
    println!("files-speed: {result:?}");
    result.is_ok()
}

fn files(boot: &Bootstrap) -> bool {
    // SAFETY: the bootstrap's handle, used only here.
    let Ok(mut root) = Directory::new(unsafe { OwnedHandle::from_raw(boot.handle("files").expect("files")) }) else {
        return false;
    };
    let (phase, result) = match root.info(DIRECTORY, soon()) {
        Err(FileError::NotFound) => ("write", write_phase(&mut root)),
        Ok(_) => ("verify", verify_phase(&mut root)),
        Err(error) => ("info", Err(error)),
    };
    println!("files {phase}: {result:?}");
    result.is_ok()
}

struct Disk {
    channel: Handle,
    window: &'static mut [u8],
    block_bytes: u64,
    blocks: u64,
    failed: u32,
}

impl Disk {
    fn open(channel: Handle) -> Option<Disk> {
        let mut reply = [0u8; 20];
        let mut handles = [Handle(0); 1];
        sys::channel_write(channel, &[0], &[]).ok()?;
        let (length, attached) = sys::channel_read(channel, &mut reply, &mut handles, sys::after_ms(120_000)).ok()?;
        if length != 20 || attached != 1 || reply[..8] != [0; 8] {
            return None;
        }
        let size = sys::mem_size(handles[0]).ok()?;
        let at = sys::vm_map(handles[0], 0, size, 0, vm::READ | vm::WRITE).ok()?;
        Some(Disk {
            channel,
            // SAFETY: a mapping of the window that stays for the life of the program.
            window: unsafe { core::slice::from_raw_parts_mut(at as *mut u8, size as usize) },
            block_bytes: u32::from_le_bytes(reply[8..12].try_into().unwrap()) as u64,
            blocks: u64::from_le_bytes(reply[12..20].try_into().unwrap()),
            failed: 0,
        })
    }

    fn ask(&self, request: &[u8]) -> i64 {
        if sys::channel_write(self.channel, request, &[]).is_err() {
            return i64::MIN;
        }
        let mut reply = [0u8; 8];
        match sys::channel_read(self.channel, &mut reply, &mut [], sys::after_ms(120_000)) {
            Ok((8, _)) => i64::from_le_bytes(reply),
            _ => i64::MIN,
        }
    }

    fn io(&self, operation: u8, lba: u64, count: u32) -> i64 {
        let mut request = [0u8; 13];
        request[0] = operation;
        request[1..9].copy_from_slice(&lba.to_le_bytes());
        request[9..13].copy_from_slice(&count.to_le_bytes());
        self.ask(&request)
    }

    fn check(&mut self, what: &str, ok: bool, detail: i64) {
        if ok {
            println!("ok   {what}");
        } else {
            self.failed += 1;
            println!("FAIL {what}: {detail}");
        }
    }

    fn expect(&mut self, what: &str, got: i64, wanted: i64) {
        self.check(what, got == wanted, got);
    }

    fn window_blocks(&self) -> u32 {
        (self.window.len() as u64 / self.block_bytes) as u32
    }

    fn refusals(&mut self) {
        let most = self.window_blocks();
        let got = self.io(1, 0, 0);
        self.expect("no blocks is refused", got, EINVAL);
        let got = self.io(1, self.blocks, 1);
        self.expect("past the end is refused", got, EINVAL);
        let got = self.io(1, self.blocks - 1, 2);
        self.expect("across the end is refused", got, EINVAL);
        let got = self.io(1, u64::MAX, 2);
        self.expect("a wrapping address is refused", got, EINVAL);
        let got = self.io(1, 0, most + 1);
        self.expect("more than the window is refused", got, EINVAL);
        let got = self.ask(&[9]);
        self.expect("an unknown request is refused", got, EINVAL);
    }

    fn round_trip(&mut self, lba: u64, count: u32, seed: u8) {
        let bytes = count as usize * self.block_bytes as usize;
        let data = pattern(bytes, seed);
        self.window[..bytes].copy_from_slice(&data);
        let wrote = self.io(2, lba, count);
        self.expect(&format!("write {count} blocks at {lba}"), wrote, 0);
        let flushed = self.ask(&[3]);
        self.expect("flush", flushed, 0);
        self.window[..bytes].fill(0);
        let read = self.io(1, lba, count);
        let same = read == 0 && self.window[..bytes] == data[..];
        self.check(&format!("read {count} blocks at {lba} back"), same, read);
    }

    /// A block, a page, two pages (PRP2 is the page), three (a list), and the whole window (more than most MDTS).
    fn shapes(&mut self) {
        let block = self.block_bytes as u32;
        let shapes = [1, 4096 / block, 2 * 4096 / block, 3 * 4096 / block, self.window_blocks()];
        for (index, count) in shapes.into_iter().enumerate() {
            self.round_trip(PATTERN_AT + 8192 * index as u64, count, index as u8 + 1);
        }
    }

    fn block_mode(&mut self) {
        self.refusals();
        self.shapes();
        let got = self.io(1, READ_FAILS_AT, 1);
        self.expect("an injected read failure is an error", got, EIO);
        let got = self.io(1, READ_FAILS_AT, 1);
        self.expect("and only that read failed", got, 0);
        let got = self.io(2, WRITE_FAILS_AT, 1);
        self.expect("an injected write failure is an error", got, EIO);
        let got = self.io(2, WRITE_FAILS_AT, 1);
        self.expect("and only that write failed", got, 0);
        self.round_trip(PATTERN_AT, 8, 0x5a);
    }

    fn raw_mode(&mut self) {
        self.refusals();
        self.shapes();
        self.round_trip(self.blocks - 8, 8, 0x77);
        let most = self.window_blocks() as u64;
        let chunks = TIMED_BYTES / self.window.len() as u64;
        let start = PATTERN_AT + 65536;
        let (mut writing, mut reading) = (0, 0);
        for chunk in 0..chunks {
            let lba = start + chunk * most;
            let data = pattern(self.window.len(), chunk as u8);
            self.window.copy_from_slice(&data);
            let started = sys::clock();
            let wrote = self.io(2, lba, most as u32);
            writing += sys::clock() - started;
            self.window.fill(0);
            let started = sys::clock();
            let read = self.io(1, lba, most as u32);
            reading += sys::clock() - started;
            if wrote != 0 || read != 0 || self.window[..] != data[..] {
                self.check("a timed transfer", false, wrote.min(read));
            }
        }
        let flushed = self.ask(&[3]);
        self.expect("flush after the timed transfers", flushed, 0);
        let rate = |nanoseconds: u64| TIMED_BYTES * 1000 / nanoseconds.max(1);
        println!("{} MiB in 1 MiB requests: write {} MB/s, read {} MB/s", TIMED_BYTES >> 20, rate(writing), rate(reading));
    }

    /// Writes or reads window-sized requests for `SUSTAIN_S`, reporting each `REPORT_S`. How many bytes it covered.
    fn sustain(&mut self, write: bool, limit: u64) -> u64 {
        let most = self.window_blocks() as u64;
        let bytes = self.window.len() as u64;
        let started = sys::clock();
        let (mut report_at, mut report_bytes, mut done) = (started, 0, 0);
        let last = self.blocks - most;
        loop {
            let lba = SPEED_AT + done / self.block_bytes;
            let now = sys::clock();
            if now - started >= SUSTAIN_S * 1_000_000_000 || done >= limit || lba > last {
                break;
            }
            if write {
                self.window[..8].copy_from_slice(&done.to_le_bytes());
            }
            let got = self.io(if write { 2 } else { 1 }, lba, most as u32);
            if got != 0 {
                self.expect("a sustained transfer", got, 0);
                return done;
            }
            if !write && self.window[..8] != done.to_le_bytes() {
                self.check("a sustained read's data", false, done as i64);
            }
            done += bytes;
            let now = sys::clock();
            if now - report_at >= REPORT_S * 1_000_000_000 {
                println!("  {} s: {} MB/s", (now - started) / 1_000_000_000, rate(done - report_bytes, now - report_at));
                (report_at, report_bytes) = (now, done);
            }
        }
        let flushed = if write { self.ask(&[3]) } else { 0 };
        self.expect("the sustained run's end", flushed, 0);
        let elapsed = sys::clock() - started;
        println!("{} {} MiB in {} ms: {} MB/s{}", if write { "write" } else { "read" }, done >> 20, elapsed / 1_000_000, rate(done, elapsed), if write { ", flush included" } else { "" });
        done
    }

    /// Reads and writes of one size, one at a time: time per request against size separates latency from bandwidth.
    fn sweep(&mut self) {
        for write in [false, true] {
            for count in [8u32, 64, 256, 2048] {
                let started = sys::clock();
                let bytes = count as u64 * self.block_bytes;
                let (mut requests, mut lba) = (0u64, SPEED_AT);
                while sys::clock() - started < SWEEP_S * 1_000_000_000 {
                    let got = self.io(if write { 2 } else { 1 }, lba, count);
                    if got != 0 {
                        self.expect("a sweep transfer", got, 0);
                        return;
                    }
                    requests += 1;
                    lba += count as u64;
                    if lba + count as u64 > self.blocks {
                        lba = SPEED_AT;
                    }
                }
                let elapsed = sys::clock() - started;
                println!("{} {} KiB requests: {} us each, {} MB/s", if write { "write" } else { "read" }, bytes >> 10, elapsed / requests / 1000, rate(requests * bytes, elapsed));
            }
        }
    }

    fn speed_mode(&mut self) {
        let pattern = pattern(self.window.len(), 0x55);
        self.window.copy_from_slice(&pattern);
        let covered = self.sustain(true, u64::MAX);
        self.sustain(false, covered);
        self.sweep();
    }

    fn install_mode(&mut self, boot: &Bootstrap) {
        let logical = boot.value_u64("fixture-bytes").unwrap_or(0);
        let Some(memory) = boot.handle("fixture") else {
            self.check("the fixture arrives", false, 0);
            return;
        };
        let size = sys::mem_size(memory).unwrap_or(0);
        let Ok(at) = sys::vm_map(memory, 0, size, 0, vm::READ) else {
            self.check("the fixture maps", false, 0);
            return;
        };
        // SAFETY: a read-only mapping that stays for the life of the program.
        let fixture = unsafe { core::slice::from_raw_parts(at as *const u8, size as usize) };
        let record = 4 + FIXTURE_BLOCK;
        let records: Vec<(u64, &[u8])> = fixture
            .chunks_exact(record)
            .map(|row| (u32::from_le_bytes(row[..4].try_into().unwrap()) as u64, &row[4..]))
            .take_while(|row| row.0 != 0 || row.1.iter().any(|&byte| byte != 0))
            .collect();
        let in_order = records.windows(2).all(|pair| pair[0].0 < pair[1].0);
        let fits = records.iter().all(|row| (row.0 + 1) * FIXTURE_BLOCK as u64 <= logical);
        self.check("the fixture is well formed", in_order && fits && !records.is_empty() && self.block_bytes <= FIXTURE_BLOCK as u64, records.len() as i64);
        if self.failed != 0 || logical > self.blocks * self.block_bytes {
            self.failed += 1;
            return;
        }
        // Old blocks can't show through the ones the fixture leaves out.
        let most = self.window_blocks() as u64;
        let total = logical / self.block_bytes;
        self.window.fill(0);
        for first in (0..total).step_by(most as usize) {
            let got = self.io(2, first, most.min(total - first) as u32);
            if got != 0 {
                self.expect("zero the filesystem's blocks", got, 0);
                return;
            }
        }
        let count = (FIXTURE_BLOCK as u64 / self.block_bytes) as u32;
        for (block, data) in &records {
            self.window[..FIXTURE_BLOCK].copy_from_slice(data);
            let got = self.io(2, block * count as u64, count);
            if got != 0 {
                self.expect("write the fixture", got, 0);
                return;
            }
        }
        let got = self.ask(&[3]);
        self.expect("flush the fixture", got, 0);
        for (block, data) in &records {
            let got = self.io(1, block * count as u64, count);
            if got != 0 || self.window[..FIXTURE_BLOCK] != **data {
                self.check("read the fixture back", false, got);
                return;
            }
        }
        println!("installed {} blocks of a {} MiB filesystem", records.len(), logical >> 20);
    }

    fn hang_mode(&mut self) {
        let got = self.io(1, 0, 8);
        self.expect("a read before the hang", got, 0);
        let started = sys::clock();
        let got = self.io(2, PATTERN_AT, self.window_blocks());
        let seconds = (sys::clock() - started) / 1_000_000_000;
        println!("the stuck write took {seconds} s");
        self.expect("a write that never finishes is an error", got, EIO);
        self.check("after the command's deadline", seconds >= 25, seconds as i64);
        let got = self.io(1, 0, 8);
        self.expect("the controller stays failed", got, EIO);
        let got = self.ask(&[3]);
        self.expect("even for a flush", got, EIO);
    }

    fn read_only_mode(&mut self, system: Option<Handle>) {
        self.refusals();
        let got = self.io(1, 0, 1);
        self.expect("read block 0", got, 0);
        let first = self.window[..self.block_bytes as usize].to_vec();
        let sum = first.iter().fold(0u32, |sum, &byte| sum.rotate_left(5) ^ byte as u32);
        println!("block 0 signature {:02x}{:02x}, sum {sum:08x}", first[510], first[511]);
        let most = self.window_blocks();
        let got = self.io(1, 0, most);
        let same = self.window[..first.len()] == first[..];
        self.check("read a whole window from block 0", got == 0 && same, got);
        let before_cpu = cpu_busy(system);
        let started = sys::clock();
        let mut completed = 0u64;
        for index in 0..if self.blocks >= most as u64 { 512u64 } else { 0 } {
            let lba = index * most as u64 % (self.blocks - most as u64 + 1);
            let status = self.io(1, lba, most);
            if status != 0 { self.expect("sequential read", status, 0); break; }
            completed += most as u64 * self.block_bytes as u64;
        }
        let elapsed = sys::clock() - started;
        let busy = before_cpu.zip(cpu_busy(system)).map(|(before, after)| after.saturating_sub(before) / 1000);
        println!("read-only throughput: {completed} bytes in {} us, CPU busy us {busy:?}", elapsed / 1000);
        let got = self.io(1, self.blocks - 1, 1);
        self.expect("read the last block", got, 0);
        let got = self.io(2, 0, 1);
        self.expect("a write is refused", got, EROFS);
        let got = self.ask(&[3]);
        self.expect("a flush has nothing to do", got, 0);
    }
}

fn cpu_busy(system: Option<Handle>) -> Option<u64> {
    let system = system?;
    let mut total = 0;
    for cpu in 0..64 {
        match sys::raw(dross_abi::sys::SYSTEM_CPU_TIME, [system.0 as u64, cpu, 0, 0, 0, 0]) {
            Ok(value) => total += value,
            Err(dross_rt::Error::OutOfRange) => return Some(total),
            Err(_) => return None,
        }
    }
    None
}

fn blocks(boot: &Bootstrap, mode: &str) -> bool {
    let Some(mut disk) = boot.handle("block").and_then(Disk::open) else {
        println!("no disk");
        return false;
    };
    println!("{} blocks of {} bytes", disk.blocks, disk.block_bytes);
    match mode {
        "block" => disk.block_mode(),
        "hang" => disk.hang_mode(),
        "raw" => disk.raw_mode(),
        "install" => disk.install_mode(boot),
        "speed" => disk.speed_mode(),
        _ => disk.read_only_mode(boot.handle("resource/system")),
    }
    let channel = disk.channel;
    let passed = disk.failed == 0;
    let _ = sys::close(channel);
    passed
}

fn stopped_well(boot: &Bootstrap, mode: &str) -> bool {
    let Some(done) = boot.handle("done") else {
        return true;
    };
    let mut line = [0u8; 128];
    let got = sys::channel_read(done, &mut line, &mut [], sys::after_ms(120_000));
    let Ok((length, _)) = got else {
        println!("no report from nvmed: {got:?}");
        return false;
    };
    let line: String = String::from_utf8_lossy(&line[..length]).into_owned();
    let wanted = if mode == "hang" { "stopped clean=0 quiescent=1 reclaimed=1" } else { "stopped clean=1 quiescent=1 reclaimed=1" };
    println!("nvmed {line}");
    let Some((status, timing)) = line.split_once(" shutdown=") else {
        return line == wanted;
    };
    let elapsed = if mode == "hang" { timing.strip_prefix("unfinished after ").unwrap_or(timing) } else { timing };
    status == wanted && elapsed.strip_suffix("ms").is_some_and(|number| number.parse::<u64>().is_ok())
}

fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("nvme-check bootstrap");
    let mode = boot.value("mode").unwrap_or("read-only");
    let mut passed = match mode {
        "files" => files(&boot),
        "files-fail" => !files(&boot),
        "files-speed" => files_speed(&boot),
        _ => blocks(&boot, mode),
    };
    // fsd unmounts and exits when this closes; nvmed stops when fsd has gone.
    if let Some(stop) = boot.handle("stop") {
        let _ = sys::close(stop);
    }
    passed &= stopped_well(&boot, mode);
    println!("{mode} {}", if passed { "PASS" } else { "FAIL" });
    if passed { 0 } else { 1 }
}
