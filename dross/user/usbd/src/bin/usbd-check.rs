//! Checks usbd from outside, as its clients, for user/usbd/tests/ohci-qemu.py. `%steps` is a comma-separated list,
//! run in order; each prints `ok   ...` or `FAIL ...` lines and `STEP PASS` or `STEP FAIL`:
//! `input`: reads the seat channels (`seat`, and `seat2` for a second usbd) as the window server would, until the keys
//!   `%keys` (and `%keys2` on seat2) and, if `%pointer` names a seat (1 or 2), a move and a main button press arrive.
//! `disk`: the block protocol on `block`: refusals, round trips of several shapes, then a pattern the host checks in
//!   the image file afterwards (`HOST_LBA`, `HOST_BLOCKS`, seed `HOST_SEED`; ohci-qemu.py's `pattern` is the same).
//! `unplug`: reads until a request fails (the stick is pulled meanwhile), which must take seconds, not hang; then
//!   until the stick is back, when the host pattern must read back intact.
//! `restart`: init restarts usbd (`initctl`), and the next run must serve the disk (after ESTALE and RESET) and
//!   deliver a key on the seat.
//! `edu`: an edu device on the same interrupt line as the controller raises 400 interrupts, 10 ms apart, each of which
//!   must arrive; then writes `done` on `edu-done`. `await-edu` waits for that.
//! `latency`: `%reads` one-block reads (64 by default) from the start of the disk, one at a time, each timed from the
//!   request to its answer; only reads, so it may be pointed at anyone's stick. A driver woken by its controller's
//!   interrupt answers in a few milliseconds; one left to its own timer (usbd's is 100 ms) in about that. With
//!   `%median-ms` the median must be below it.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, string::String, vec::Vec};
use core::sync::atomic::{AtomicU32, Ordering};
use dross_abi::vm;
use dross_rt::{Handle, bootstrap::Bootstrap, println, protocol::block, protocol::schema, sys};
dross_rt::main!(main);

const HOST_LBA: u64 = 4096;
const HOST_BLOCKS: u32 = 64;
const HOST_SEED: u8 = 0xa5;
/// The `unplug` and `restart` steps' round trips, past the `disk` step's shapes (8192 + 4096 * i, i < 6) so the host
/// can check each in the image: 8 blocks with seed 0x3c, and 64 with seed 0x42 plus the runs before the restart.
const UNPLUG_LBA: u64 = 36864;
const RESTART_LBA: u64 = 40960;
const ESTALE: i64 = -116;
const EINVAL: i64 = -22;

fn pattern(length: usize, seed: u8) -> Vec<u8> {
    (0..length).map(|at| (at ^ (at >> 8) ^ (at >> 16)) as u8 ^ seed).collect()
}

struct Check {
    failed: u32,
}

impl Check {
    fn check(&mut self, what: &str, ok: bool) -> bool {
        println!("{} {what}", if ok { "ok  " } else { "FAIL" });
        self.failed += u32::from(!ok);
        ok
    }
}

/// A block client that follows usbd across its runs: an unasked ESTALE (a new run) is answered with RESET and INFO.
struct Disk {
    channel: Handle,
    window: &'static mut [u8],
    block_bytes: u64,
    blocks: u64,
    nonce: u64,
    /// Requests that had to start again on a new run's window.
    resyncs: u32,
}

impl Disk {
    fn open(channel: Handle) -> Option<Disk> {
        let mut disk = Disk { channel, window: &mut [], block_bytes: 0, blocks: 0, nonce: 0x0c1_0000, resyncs: 0 };
        disk.info(sys::after_ms(60_000)).then_some(disk)
    }

    /// INFO, mapping the window if it comes with one.
    fn info(&mut self, end: u64) -> bool {
        let mut reply = [0u8; 20];
        let mut handles = [Handle(0); 1];
        if sys::channel_write(self.channel, &[block::INFO], &[]).is_err() {
            return false;
        }
        let Ok((length, attached)) = sys::channel_read(self.channel, &mut reply, &mut handles, end) else { return false };
        if length != 20 || reply[..8] != [0; 8] {
            println!("disk: INFO answered {length} bytes, status {}", i64::from_le_bytes(reply[..8].try_into().unwrap()));
            return false;
        }
        if attached == 1 {
            let Ok(size) = sys::mem_size(handles[0]) else { return false };
            let Ok(at) = sys::vm_map(handles[0], 0, size, 0, vm::READ | vm::WRITE) else { return false };
            // SAFETY: a mapping of the window that stays for the life of the program.
            self.window = unsafe { core::slice::from_raw_parts_mut(at as *mut u8, size as usize) };
        }
        self.block_bytes = u32::from_le_bytes(reply[8..12].try_into().unwrap()) as u64;
        self.blocks = u64::from_le_bytes(reply[12..20].try_into().unwrap());
        !self.window.is_empty()
    }

    fn ask_once(&self, request: &[u8], end: u64) -> i64 {
        if sys::channel_write(self.channel, request, &[]).is_err() {
            return i64::MIN;
        }
        let mut reply = [0u8; 16];
        match sys::channel_read(self.channel, &mut reply, &mut [], end) {
            Ok((8, _)) => i64::from_le_bytes(reply[..8].try_into().unwrap()),
            Ok((n, _)) => {
                println!("disk: a {n}-byte reply");
                i64::MIN
            }
            Err(e) => {
                println!("disk: no reply: {e:?}");
                i64::MIN + 1
            }
        }
    }

    /// RESET, everything before its answer dropped, then INFO for this run's window.
    fn resync(&mut self, end: u64) -> bool {
        self.nonce += 1;
        if sys::channel_write(self.channel, &block::reset_request(self.nonce), &[]).is_err() {
            return false;
        }
        loop {
            let mut reply = [0u8; 16];
            let mut handles = [Handle(0); 1];
            match sys::channel_read(self.channel, &mut reply, &mut handles, end) {
                Ok((n, h)) => {
                    for &handle in &handles[..h] {
                        let _ = sys::close(handle);
                    }
                    if block::is_reset_reply(&reply[..n], self.nonce) {
                        break;
                    }
                }
                Err(_) => return false,
            }
        }
        self.resyncs += 1;
        self.info(end)
    }

    /// One request; a stale answer (a new run of usbd) is resynchronised and the request asked again, with `data`
    /// put in the new window first.
    fn ask(&mut self, request: &[u8], data: Option<&[u8]>, end: u64) -> i64 {
        for _ in 0..3 {
            if let Some(data) = data {
                self.window[..data.len()].copy_from_slice(data);
            }
            let status = self.ask_once(request, end);
            if status != ESTALE {
                return status;
            }
            println!("disk: ESTALE: a new run of usbd; RESET and INFO");
            if !self.resync(end) {
                return ESTALE;
            }
        }
        ESTALE
    }

    fn io(&mut self, operation: u8, lba: u64, count: u32, data: Option<&[u8]>, end: u64) -> i64 {
        let mut request = [0u8; 13];
        request[0] = operation;
        request[1..9].copy_from_slice(&lba.to_le_bytes());
        request[9..13].copy_from_slice(&count.to_le_bytes());
        self.ask(&request, data, end)
    }

    fn round_trip(&mut self, c: &mut Check, lba: u64, count: u32, seed: u8) -> bool {
        let bytes = count as usize * self.block_bytes as usize;
        let data = pattern(bytes, seed);
        let end = sys::after_ms(120_000);
        let wrote = self.io(block::WRITE, lba, count, Some(&data), end);
        let flushed = self.ask(&[block::FLUSH], None, end);
        self.window[..bytes].fill(0);
        let read = self.io(block::READ, lba, count, None, end);
        let same = read == 0 && self.window[..bytes] == data[..];
        c.check(&format!("{count} blocks at {lba}: write {wrote}, flush {flushed}, read {read}, same {same}"),
            wrote == 0 && flushed == 0 && same)
    }
}

fn disk_step(c: &mut Check, disk: &mut Disk) {
    println!("disk: {} blocks of {} bytes, window {} KiB", disk.blocks, disk.block_bytes, disk.window.len() >> 10);
    let end = sys::after_ms(60_000);
    let most = (disk.window.len() as u64 / disk.block_bytes) as u32;
    let got = disk.io(block::READ, 0, 0, None, end);
    c.check(&format!("no blocks is refused ({got})"), got == EINVAL);
    let got = disk.io(block::READ, disk.blocks, 1, None, end);
    c.check(&format!("past the end is refused ({got})"), got == EINVAL);
    let got = disk.io(block::READ, 0, most + 1, None, end);
    c.check(&format!("more than the window is refused ({got})"), got == EINVAL);
    // One block, a page, a TD's worth twice over and across a page, a command's worth (120 KiB) and past it, the
    // window.
    let per_page = (4096 / disk.block_bytes) as u32;
    for (i, count) in [1, per_page, 3 * per_page, 240, 241, most].into_iter().enumerate() {
        disk.round_trip(c, 8192 + 4096 * i as u64, count, i as u8 + 1);
    }
    let data = pattern(HOST_BLOCKS as usize * disk.block_bytes as usize, HOST_SEED);
    let wrote = disk.io(block::WRITE, HOST_LBA, HOST_BLOCKS, Some(&data), end);
    let flushed = disk.ask(&[block::FLUSH], None, end);
    c.check(&format!("the host's pattern written at {HOST_LBA} and flushed ({wrote}, {flushed})"), wrote == 0 && flushed == 0);
}

fn latency_step(c: &mut Check, b: &Bootstrap, disk: &mut Disk) {
    let reads = b.value_u64("reads").unwrap_or(64).clamp(1, 4096).min(disk.blocks) as usize;
    let end = sys::after_ms(120_000);
    let mut took: Vec<u64> = Vec::with_capacity(reads);
    let mut failed = 0;
    for lba in 0..reads as u64 {
        let started = sys::clock();
        let status = disk.io(block::READ, lba, 1, None, end);
        took.push(sys::clock() - started);
        failed += u32::from(status != 0);
    }
    took.sort_unstable();
    let us = |ns: u64| ns / 1000;
    let at = |fraction: usize| us(took[(took.len() - 1) * fraction / 100]);
    println!("latency: {reads} one-block reads: min {} us, median {} us, 90th percentile {} us, max {} us, total {} ms",
        at(0), at(50), at(90), at(100), took.iter().sum::<u64>() / 1_000_000);
    c.check(&format!("{reads} one-block reads answered ({failed} failed)"), failed == 0);
    if let Some(limit) = b.value_u64("median-ms") {
        c.check(&format!("the median read under {limit} ms ({} us)", at(50)), at(50) < limit * 1000);
    }
}

fn unplug_step(c: &mut Check, disk: &mut Disk) {
    let count = 256.min((disk.window.len() as u64 / disk.block_bytes) as u32);
    println!("unplug: reading");
    let mut reads = 0u32;
    let (status, took) = loop {
        let start = sys::clock();
        let status = disk.io(block::READ, (reads as u64 * 256) % 16384, count, None, sys::after_ms(120_000));
        let took = (sys::clock() - start) / 1_000_000;
        if status != 0 {
            break (status, took);
        }
        reads += 1;
        if reads % 50 == 0 {
            println!("unplug: {reads} reads");
        }
        if reads > 100_000 {
            break (0, 0);
        }
    };
    println!("unplug: a request failed with {status} after {took} ms, {reads} reads before it");
    c.check("a read during the removal failed rather than hung", status != 0 && took < 10_000);
    let end = sys::after_ms(60_000);
    let back = loop {
        sys::yield_now();
        let status = disk.io(block::READ, HOST_LBA, HOST_BLOCKS, None, end);
        if status == 0 {
            break true;
        }
        if sys::clock() > end {
            break false;
        }
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(200));
    };
    let bytes = HOST_BLOCKS as usize * disk.block_bytes as usize;
    let same = back && disk.window[..bytes] == pattern(bytes, HOST_SEED)[..];
    if back {
        println!("unplug: the disk is back");
    }
    c.check("the disk came back and the host's pattern reads true", same);
    disk.round_trip(c, UNPLUG_LBA, 8, 0x3c);
}

/// What the seats delivered: keys pressed (usages), whether something moved, and whether the main button went down,
/// per seat; and the latest run seen.
#[derive(Default)]
struct Seen {
    keys: [Vec<u8>; 2],
    moved: [bool; 2],
    pressed: [bool; 2],
    runs: [u32; 2],
    key_runs: Vec<(u32, u8)>,
}

fn seat_read(seats: &[Option<Handle>; 2], seen: &mut Seen, until: u64) {
    loop {
        let mut any = false;
        for (i, seat) in seats.iter().enumerate() {
            let Some(seat) = *seat else { continue };
            let mut record = [0u8; 256];
            while let Ok((n, _)) = sys::channel_read(seat, &mut record, &mut [], 0) {
                any = true;
                if n < dross_rt::seat::HEADER || record[..4] != dross_rt::seat::MAGIC {
                    continue;
                }
                let op = u16::from_le_bytes([record[6], record[7]]) as u32;
                let run = u32::from_le_bytes(record[8..12].try_into().unwrap());
                let payload = &record[dross_rt::seat::HEADER..n];
                match op {
                    schema::SEAT_SEAT_RESET => {
                        println!("seat {}: run {run} began", i + 1);
                        seen.runs[i] = seen.runs[i].max(run);
                    }
                    schema::SEAT_KEYBOARD_STATE if payload.len() >= 7 => {
                        for &k in &payload[1..7] {
                            if k != 0 && !seen.keys[i].contains(&k) {
                                println!("seat {}: run {run}: key {}", i + 1, usbd::hid_boot::key_name(k, 0));
                                seen.keys[i].push(k);
                            }
                            if k != 0 {
                                seen.key_runs.push((run, k));
                            }
                        }
                    }
                    schema::SEAT_SEAT_MOTION if payload.len() >= 9 => {
                        let dx = i32::from_le_bytes(payload[0..4].try_into().unwrap());
                        let dy = i32::from_le_bytes(payload[4..8].try_into().unwrap());
                        if (dx, dy) != (0, 0) && !seen.moved[i] {
                            println!("seat {}: run {run}: moved {dx} {dy}", i + 1);
                        }
                        if payload[8] != 0 && !seen.pressed[i] {
                            println!("seat {}: run {run}: button down", i + 1);
                        }
                        seen.moved[i] |= (dx, dy) != (0, 0);
                        seen.pressed[i] |= payload[8] != 0;
                    }
                    _ => {}
                }
            }
        }
        if any || sys::clock() >= until {
            return;
        }
        let _ = sys::notify_wait(Handle(SEAT_NOTIFY.load(Ordering::Relaxed)), until.min(sys::after_ms(50)));
    }
}

static SEAT_NOTIFY: AtomicU32 = AtomicU32::new(0);

fn usage(c: char) -> u8 {
    match c {
        'a'..='z' => c as u8 - b'a' + 4,
        '1'..='9' => c as u8 - b'1' + 0x1e,
        '0' => 0x27,
        _ => 0,
    }
}

fn input_step(c: &mut Check, b: &Bootstrap, seats: &[Option<Handle>; 2], seen: &mut Seen) {
    let want: [Vec<u8>; 2] = [b.value("keys").unwrap_or("ab"), b.value("keys2").unwrap_or("")]
        .map(|k| k.chars().map(usage).collect());
    let pointer = b.value_u64("pointer").unwrap_or(1) as usize;
    println!("input: waiting for keys {:?} and {:?}{}", b.value("keys").unwrap_or("ab"), b.value("keys2").unwrap_or(""),
        if pointer > 0 { format!(" and a pointer on seat {pointer}") } else { String::new() });
    let end = sys::after_ms(b.value_u64("input-ms").unwrap_or(120_000));
    let done = |seen: &Seen| (0..2).all(|i| want[i].iter().all(|k| seen.keys[i].contains(k)))
        && (pointer == 0 || seen.moved[pointer - 1] && seen.pressed[pointer - 1]);
    while !done(seen) && sys::clock() < end {
        seat_read(seats, seen, end);
    }
    for i in 0..2 {
        for k in &want[i] {
            c.check(&format!("seat {}: key {} delivered", i + 1, usbd::hid_boot::key_name(*k, 0)), seen.keys[i].contains(k));
        }
    }
    if pointer > 0 {
        c.check(&format!("seat {pointer}: the pointer moved"), seen.moved[pointer - 1]);
        c.check(&format!("seat {pointer}: the main button went down"), seen.pressed[pointer - 1]);
    }
}

fn initctl(ctl: Handle, op: u32, name: &str, end: u64) -> Option<i32> {
    let (client, server) = sys::channel_create().ok()?;
    let mut hello = [0; 8];
    hello[..4].copy_from_slice(dross_rt::initctl::CONNECT);
    hello[4..].copy_from_slice(&sys::process_self_id().to_le_bytes());
    sys::channel_write(ctl, &hello, &[server]).ok()?;
    let mut command = [0; dross_rt::initctl::REQUEST_BYTES];
    command[..4].copy_from_slice(dross_rt::initctl::REQUEST);
    command[4..8].copy_from_slice(&op.to_le_bytes());
    command[16..16 + name.len()].copy_from_slice(name.as_bytes());
    sys::channel_write(client, &command, &[]).ok()?;
    let mut status = None;
    loop {
        let mut record = [0; dross_rt::initctl::REPLY_BYTES];
        match sys::channel_read(client, &mut record, &mut [], end) {
            Ok((n, _)) if n == record.len() && &record[..4] == dross_rt::initctl::REPLY => {
                status = Some(i32::from_le_bytes(record[4..8].try_into().unwrap()));
                if record[8] == 2 {
                    break;
                }
            }
            _ => break,
        }
    }
    let _ = sys::close(client);
    status
}

fn restart_step(c: &mut Check, b: &Bootstrap, disk: &mut Option<Disk>, seats: &[Option<Handle>; 2], seen: &mut Seen) {
    let Some(ctl) = b.handle("initctl") else {
        c.check("an initctl channel", false);
        return;
    };
    let name = b.value("service").unwrap_or("usbd");
    let before = seen.runs[0];
    let started = sys::clock();
    let status = initctl(ctl, 3, name, sys::after_ms(60_000));
    println!("restart: initctl restart {name}: {status:?} after {} ms", (sys::clock() - started) / 1_000_000);
    c.check(&format!("init restarted {name}"), status == Some(0));
    // The new run's first key (the host types one when it sees `input ready`).
    let end = sys::after_ms(120_000);
    let key = |seen: &Seen| seen.key_runs.iter().any(|&(run, k)| run > before && k == usage('a'));
    while !key(seen) && sys::clock() < end {
        seat_read(seats, seen, end);
    }
    c.check(&format!("the new run (after run {before}) delivered a key on the seat"), key(seen));
    if let Some(disk) = disk {
        let resyncs = disk.resyncs;
        let ok = disk.round_trip(c, RESTART_LBA, 64, 0x42 + before as u8);
        c.check(&format!("the disk serves the new run's window ({} resyncs)", disk.resyncs - resyncs), ok && disk.resyncs > resyncs);
    }
}

fn edu_step(c: &mut Check, b: &Bootstrap) {
    let Some(pci) = b.handle("pci").map(dross_rt::pci::Pci::new) else {
        c.check("a pcid connection", false);
        return;
    };
    let Ok(bdf) = pci.find(0x1234, 0x11e8, 0) else {
        c.check("an edu device", false);
        return;
    };
    let dev = pci.open(bdf).expect("open edu");
    dev.enable().expect("enable edu");
    let m = dev.map_bar(0).expect("edu BAR 0");
    let n = sys::notify_create().expect("notification");
    let irq = dev.enable_msi(n, 1).expect("edu interrupt");
    println!("edu: {} line {}", dross_rt::pci::bdf_string(bdf), dev.config_read(0x3c, 1).unwrap_or(0));
    let (mut arrived, mut slowest, mut spurious) = (0u32, 0u64, 0u32);
    let count = b.value_u64("edu-count").unwrap_or(400) as u32;
    for i in 0..count {
        m.write32(0x60, 1 << (i % 8));
        let start = sys::clock();
        loop {
            match irq.wait(sys::after_ms(2000)) {
                Ok(_) if m.read32(0x24) != 0 => {
                    let status = m.read32(0x24);
                    m.write32(0x64, status);
                    arrived += 1;
                    slowest = slowest.max(sys::clock() - start);
                    break;
                }
                // Another device's interrupt on the shared line.
                Ok(_) => spurious += 1,
                Err(_) => break,
            }
        }
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(10));
    }
    let _ = dev.disable_irqs();
    println!("edu: {arrived} of {count} interrupts arrived, slowest {} us, {spurious} wakes for the other device", slowest / 1000);
    c.check("every edu interrupt arrived on the shared line", arrived == count);
    if let Some(done) = b.handle("edu-done") {
        let _ = sys::channel_write(done, b"done", &[]);
    }
}

fn main(handle: Handle) -> i32 {
    let b = Bootstrap::read(handle).expect("usbd-check bootstrap");
    let mut c = Check { failed: 0 };
    let n = sys::notify_create().expect("notification");
    SEAT_NOTIFY.store(n.0, Ordering::Relaxed);
    let seats = [b.handle("seat"), b.handle("seat2")];
    for (i, seat) in seats.iter().enumerate() {
        if let Some(seat) = seat {
            let _ = sys::channel_bind(*seat, n, 1 << i);
        }
    }
    let mut seen = Seen::default();
    let mut disk: Option<Disk> = None;
    let steps = b.value("steps").unwrap_or("disk");
    for step in steps.split(',') {
        let failed = c.failed;
        let needs_disk = matches!(step, "disk" | "unplug" | "latency");
        if (needs_disk || step == "restart") && disk.is_none() {
            disk = b.handle("block").and_then(Disk::open);
            if needs_disk && !c.check("the disk answered INFO", disk.is_some()) {
                println!("{step} FAIL");
                continue;
            }
        }
        match step {
            "input" => input_step(&mut c, &b, &seats, &mut seen),
            "disk" => disk_step(&mut c, disk.as_mut().unwrap()),
            "unplug" => unplug_step(&mut c, disk.as_mut().unwrap()),
            "latency" => latency_step(&mut c, &b, disk.as_mut().unwrap()),
            "restart" => restart_step(&mut c, &b, &mut disk, &seats, &mut seen),
            "edu" => edu_step(&mut c, &b),
            "await-edu" => {
                let got = b.handle("edu-done").map(|h| sys::channel_read(h, &mut [0u8; 8], &mut [], sys::after_ms(120_000)));
                c.check("the edu check finished", matches!(got, Some(Ok((4, 0)))));
            }
            other => {
                c.check(&format!("a known step ({other})"), false);
            }
        }
        println!("{step} {}", if c.failed == failed { "PASS" } else { "FAIL" });
    }
    println!("usbd-check {}", if c.failed == 0 { "PASS" } else { "FAIL" });
    i32::from(c.failed != 0)
}
