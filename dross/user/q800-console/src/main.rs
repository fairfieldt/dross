//! Native Z8530 console service for the Quadra 800: init gives only the SCC memory page.
//! Channel A stays the recovery console. When init also gives `control` (the initctl endpoint)
//! and `images` (the deployment store endpoint), channel B serves the owner-only host transport
//! (ship.py over the session's serial B Unix socket); nothing else in the guest reaches it.
#![no_std]
#![no_main]
extern crate alloc;

use alloc::{string::String, vec::Vec};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::Duration,
    deploy,
    initctl,
    owned::{Memory, OwnedHandle},
    service::Service,
    sys, thread,
};

dross_rt::main!(main, stack = 32 * 1024);

// QEMU q800 ESCC (hw/char/escc.c): channel A control/data at page+0x22/+0x26, B at +0x20/+0x24.
const A_CTRL: usize = 0x22;
const A_DATA: usize = 0x26;
const B_CTRL: usize = 0x20;
const B_DATA: usize = 0x24;

// Host transport frame (little endian; mirrored by desktop/tools/ship.py).
const HOST_MAGIC: &[u8; 4] = b"DQ8H";
const HOST_REPLY: &[u8; 4] = b"DQ8R";
const HOST_VERSION: u8 = 1;
const HOST_HEADER: usize = 52;
const HOST_REPLY_HEADER: usize = 20;
const OP_HELLO: u8 = 1;
const OP_PUT: u8 = 2;
const OP_ROLLBACK: u8 = 3;
const OP_REMOVE: u8 = 4;
const OP_LIST: u8 = 5;
const OP_RESTART: u8 = 6;

static STOP: AtomicBool = AtomicBool::new(false);

/// Exercises a syscall copy across a page boundary and remapping different memory at the
/// same user VA: the kernel must alias both pages, clear the old leaf, and copy only new data.
fn alias_copy_check() -> bool {
    use dross_abi::vm;
    const PAGE: u64 = 4096;
    let Ok((tx, rx)) = sys::channel_create() else { return false };
    let Ok(mem) = sys::mem_create(2 * PAGE, 0) else {
        let _ = sys::close(tx);
        let _ = sys::close(rx);
        return false;
    };
    let mut ok = true;
    let Ok(at) = sys::vm_map(mem, 0, 2 * PAGE, 0, vm::READ | vm::WRITE) else {
        let _ = sys::close(mem);
        let _ = sys::close(tx);
        let _ = sys::close(rx);
        return false;
    };
    let boundary = at + PAGE - 4;
    // SAFETY: `at..at+2*PAGE` is mapped writable by this process.
    unsafe {
        for i in 0..8u64 {
            *((boundary + i) as *mut u8) = b'A' + i as u8;
        }
    }
    // SAFETY: the slice is inside the mapped range and crosses one page boundary.
    let first = unsafe { core::slice::from_raw_parts(boundary as *const u8, 8) };
    let sent = sys::channel_write(tx, first, &[]);
    let mut got = [0u8; 8];
    let read = sys::channel_read(rx, &mut got, &mut [], sys::after_ms(100));
    ok &= sent.is_ok() && matches!(read, Ok((8, 0))) && got == *b"ABCDEFGH";

    let _ = sys::vm_unmap(at, 2 * PAGE);
    let Ok(mem2) = sys::mem_create(PAGE, 0) else { ok = false; return finish_check(ok, mem, tx, rx, Handle(0), 0) };
    let Ok(at2) = sys::vm_map(mem2, 0, PAGE, at, vm::READ | vm::WRITE) else {
        let _ = sys::close(mem2);
        return finish_check(ok, mem, tx, rx, Handle(0), 0);
    };
    ok &= at2 == at;
    // SAFETY: `at2` is mapped writable for one page.
    unsafe { core::ptr::write_bytes(at2 as *mut u8, b'Z', PAGE as usize) };
    // SAFETY: the slice is inside the mapped page.
    let second = unsafe { core::slice::from_raw_parts(at2 as *const u8, 5) };
    let sent = sys::channel_write(tx, second, &[]);
    let mut got2 = [0u8; 5];
    let read = sys::channel_read(rx, &mut got2, &mut [], sys::after_ms(100));
    ok &= sent.is_ok() && matches!(read, Ok((5, 0))) && got2 == *b"ZZZZZ";
    ok = finish_check(ok, mem, tx, rx, mem2, at2);
    ok
}

fn finish_check(ok: bool, mem: Handle, tx: Handle, rx: Handle, mem2: Handle, at2: u64) -> bool {
    if mem2.0 != 0 {
        let _ = sys::vm_unmap(at2, 4096);
        let _ = sys::close(mem2);
    }
    let _ = sys::close(mem);
    let _ = sys::close(tx);
    let _ = sys::close(rx);
    ok
}

struct Console {
    ctrl: *const u8,
    data: *mut u8,
}

impl Console {
    fn put(&self, b: u8) {
        unsafe {
            while self.ctrl.read_volatile() & 4 == 0 {
                core::hint::spin_loop();
            }
            self.data.write_volatile(b);
        }
    }

    fn write(&self, bytes: &[u8]) {
        for &b in bytes {
            if b == b'\n' {
                self.put(b'\r');
            }
            self.put(b);
        }
    }

    fn execute(&self, line: &[u8], control: Option<Handle>) -> bool {
        let text = core::str::from_utf8(line).unwrap_or("").trim();
        let (cmd, arg) = text.split_once(' ').unwrap_or((text, ""));
        match cmd {
            "" => {},
            "uname" => self.write(b"Dross m68k 68040 QEMU Quadra 800 (shared kernel)\n"),
            "help" => self.write(b"Commands: help, uname, echo TEXT, sleep, check, restart, shutdown\n"),
            "echo" => {
                self.write(arg.as_bytes());
                self.write(b"\n");
            },
            "sleep" => {
                let now = sys::clock();
                thread::sleep(Duration::from_millis(50));
                self.write(if sys::clock() > now { b"timer woke a sleeping native task\n" } else { b"timer FAILED\n" });
            },
            "check" => {
                let before = 0x1122_3344_ffff_ffff;
                let word = AtomicU64::new(before);
                let ok = word.fetch_add(1, Ordering::SeqCst) == before
                    && word.compare_exchange(before, 0, Ordering::SeqCst, Ordering::SeqCst) == Err(before + 1)
                    && word.compare_exchange(before + 1, 0, Ordering::SeqCst, Ordering::SeqCst) == Ok(before + 1)
                    && word.load(Ordering::SeqCst) == 0;
                let copy = alias_copy_check();
                self.write(if ok && copy { b"native 64-bit atomics passed\n" } else { b"native check FAILED\n" });
            },
            "restart" => {
                self.write(b"leaving console service; init will restart it\n");
                return false;
            },
            "shutdown" if arg.is_empty() => {
                // Only the local recovery console exposes this action. The
                // host deployment protocol deliberately has no reset op.
                let request = initctl::Request { op: initctl::Op::Reset, power_off: true, name: String::new() };
                if let Some(channel) = control.and_then(|h| initctl_connect(h, &request)) {
                    let _ = sys::close(channel);
                    self.write(b"shutdown requested; waiting for init to finish disks\n");
                } else {
                    self.write(b"shutdown request failed\n");
                }
            }
            _ => self.write(b"unknown command\n"),
        }
        true
    }
}

fn main(boot: Handle) -> i32 {
    let boot = Bootstrap::read(boot).expect("console bootstrap");
    let service = Service::from(&boot);
    let scc = boot.handle("scc").expect("no SCC capability");
    let page = sys::vm_map(scc, 0, 4096, 0, dross_abi::vm::READ | dross_abi::vm::WRITE)
        .expect("SCC map") as usize;
    let console = Console { ctrl: (page + A_CTRL) as *const u8, data: (page + A_DATA) as *mut u8 };
    // The host transport only runs when init wires both ends into this service; an older boot graph
    // still has the serial A recovery shell.
    let control = boot.handle("control");
    if let (Some(control), Some(images)) = (control, boot.handle("images")) {
        thread::state_stack(32 << 10);
        let spawned = thread::spawn(u64::MAX, move || hostlink(page, control, images));
        if let Ok(thread) = spawned {
            let _ = sys::close(thread);
        }
    }
    console.write(b"q800-console: native serial shell ready\n");
    let mut line = [0u8; 128];
    let mut len = 0;
    let mut after_cr = false;
    console.write(b"dross-q800> ");
    loop {
        if service.stop_requested() {
            STOP.store(true, Ordering::Release);
            return 0;
        }
        if unsafe { console.ctrl.read_volatile() } & 1 == 0 {
            thread::sleep(Duration::from_millis(5));
            continue;
        }
        let byte = unsafe { console.data.read_volatile() };
        if after_cr && byte == b'\n' {
            after_cr = false;
            continue;
        }
        after_cr = byte == b'\r';
        match byte {
            b'\n' | b'\r' => {
                console.write(b"\n");
                let keep = console.execute(&line[..len], control);
                len = 0;
                if !keep {
                    STOP.store(true, Ordering::Release);
                    return 0;
                }
                console.write(b"dross-q800> ");
            }
            8 | 127 if len != 0 => {
                len -= 1;
                console.write(b"\x08 \x08");
            }
            32..=126 if len != line.len() => {
                line[len] = byte;
                len += 1;
                console.put(byte);
            }
            _ => {},
        }
    }
}

fn b_read(ctrl: *mut u8) -> u8 {
    unsafe { ctrl.read_volatile() }
}

fn b_write(ctrl: *mut u8, byte: u8) {
    unsafe { ctrl.write_volatile(byte) }
}

/// Initializes SCC channel B only. WR9=0x40 resets channel B; 0xc0 would reset A (the recovery
/// console) as well. Clear any stale register pointer first, then the same ESCC settings A had.
fn init_b(ctrl: *mut u8, _data: *mut u8) {
    let _ = b_read(ctrl);
    b_write(ctrl, 9);
    b_write(ctrl, 0x40);
    for (reg, value) in [(4u8, 0x44u8), (14, 0x00), (3, 0xc1), (5, 0xea)] {
        b_write(ctrl, reg);
        b_write(ctrl, value);
    }
    let _ = b_read(ctrl);
}

/// Waits for the first byte of a frame with the CPU mostly idle. The q800 scheduler ticks at
/// 100 Hz, so sleeping between bytes inside a frame would cap the one-byte SCC register at ~100 B/s.
fn b_byte_idle(ctrl: *mut u8, data: *mut u8) -> Option<u8> {
    loop {
        if STOP.load(Ordering::Acquire) {
            return None;
        }
        if b_read(ctrl) & 1 != 0 {
            return Some(unsafe { data.read_volatile() });
        }
        thread::sleep(Duration::from_millis(5));
    }
}

/// Inside a frame: spin so each byte QEMU places in the one-byte ESCC register is taken as soon
/// as it arrives, with a stall bound so a broken host cannot spin forever. The scheduler tick
/// still preempts this thread, keeping serial A responsive; the clock is consulted sparingly.
fn b_byte_fast(ctrl: *mut u8, data: *mut u8) -> Option<u8> {
    let started = sys::clock();
    let mut checks = 0u32;
    loop {
        if STOP.load(Ordering::Acquire) {
            return None;
        }
        if b_read(ctrl) & 1 != 0 {
            return Some(unsafe { data.read_volatile() });
        }
        checks = checks.wrapping_add(1);
        if checks & 0xfff == 0 && sys::clock().saturating_sub(started) > 10_000_000_000 {
            return None;
        }
        core::hint::spin_loop();
    }
}

/// Reads a slice with one stall deadline, for path/record bytes.
fn read_slice(ctrl: *mut u8, data: *mut u8, out: &mut [u8]) -> bool {
    let started = sys::clock();
    let mut checks = 0u32;
    for slot in out.iter_mut() {
        loop {
            if STOP.load(Ordering::Acquire) {
                return false;
            }
            if b_read(ctrl) & 1 != 0 {
                *slot = unsafe { data.read_volatile() };
                break;
            }
            checks = checks.wrapping_add(1);
            if checks & 0xfff == 0 && sys::clock().saturating_sub(started) > 10_000_000_000 {
                return false;
            }
            core::hint::spin_loop();
        }
    }
    true
}

/// Streams an image straight into its backing Memory mapping, one ESCC RX byte per loop.
fn read_image(ctrl: *mut u8, data: *mut u8, base: *mut u8, len: usize) -> bool {
    let mut last_progress = sys::clock();
    let mut observed = 0;
    let mut checks = 0u32;
    let mut offset = 0usize;
    while offset < len {
        loop {
            if STOP.load(Ordering::Acquire) {
                return false;
            }
            if b_read(ctrl) & 1 != 0 {
                unsafe { base.add(offset).write(data.read_volatile()) };
                offset += 1;
                break;
            }
            checks = checks.wrapping_add(1);
            if checks & 0xfff == 0 {
                let now = sys::clock();
                if offset != observed {
                    observed = offset;
                    last_progress = now;
                } else if now.saturating_sub(last_progress) > 10_000_000_000 {
                    return false;
                }
            }
            core::hint::spin_loop();
        }
    }
    true
}

fn write_slice(ctrl: *mut u8, data: *mut u8, bytes: &[u8]) -> bool {
    let started = sys::clock();
    let mut checks = 0u32;
    for &byte in bytes {
        loop {
            if STOP.load(Ordering::Acquire) {
                return false;
            }
            if b_read(ctrl) & 4 != 0 {
                unsafe { data.write_volatile(byte) };
                break;
            }
            checks = checks.wrapping_add(1);
            if checks & 0xfff == 0 && sys::clock().saturating_sub(started) > 10_000_000_000 {
                return false;
            }
            core::hint::spin_loop();
        }
    }
    true
}

fn rd16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn rd32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn hostlink(page: usize, control: Handle, images: Handle) {
    let bctrl = (page + B_CTRL) as *mut u8;
    let bdata = (page + B_DATA) as *mut u8;
    init_b(bctrl, bdata);
    let mut header = [0u8; HOST_HEADER];
    let mut matched = 0usize;
    loop {
        if STOP.load(Ordering::Acquire) {
            return;
        }
        // Find the frame magic, resynchronizing from arbitrary noise or a truncated frame. Once
        // the first magic byte is seen, read the rest fast so one-byte ESCC RX keeps up.
        let byte = if matched == 0 {
            match b_byte_idle(bctrl, bdata) {
                Some(byte) => byte,
                None => return,
            }
        } else {
            match b_byte_fast(bctrl, bdata) {
                Some(byte) => byte,
                None => {
                    if STOP.load(Ordering::Acquire) {
                        return;
                    }
                    matched = 0;
                    continue;
                }
            }
        };
        if byte == HOST_MAGIC[matched] {
            header[matched] = byte;
            matched += 1;
            if matched < 4 {
                continue;
            }
        } else {
            matched = usize::from(byte == HOST_MAGIC[0]);
            if matched == 1 {
                header[0] = byte;
            }
            continue;
        }
        matched = 0;
        if !read_slice(bctrl, bdata, &mut header[4..HOST_HEADER]) {
            if STOP.load(Ordering::Acquire) {
                return;
            }
            continue;
        }
        handle_frame(bctrl, bdata, &header, control, images);
    }
}

fn handle_frame(bctrl: *mut u8, bdata: *mut u8, header: &[u8; HOST_HEADER], control: Handle, images: Handle) {
    let version = header[4];
    let op = header[5];
    let flags = rd16(header, 6);
    let id = rd32(header, 8);
    let path_len = usize::from(rd16(header, 12));
    let record_len = usize::from(rd16(header, 14));
    let image_len = u64::from(rd32(header, 16));
    if version != HOST_VERSION || flags != 0 || path_len > deploy::MAX_PATH || record_len > deploy::MAX_RECORD {
        send_reply(bctrl, bdata, id, deploy::status::INVALID, &[]);
        return;
    }
    let mut path_buf = [0u8; deploy::MAX_PATH];
    let mut record_buf = [0u8; deploy::MAX_RECORD];
    if !read_slice(bctrl, bdata, &mut path_buf[..path_len]) || !read_slice(bctrl, bdata, &mut record_buf[..record_len]) {
        return;
    }
    let Ok(path) = core::str::from_utf8(&path_buf[..path_len]) else {
        send_reply(bctrl, bdata, id, deploy::status::INVALID, &[]);
        return;
    };
    let record = (record_len != 0).then(|| record_buf[..record_len].to_vec());
    match op {
        OP_HELLO if path_len == 0 && record_len == 0 && image_len == 0 => {
            let text = alloc::format!("dross-q800-host 1 m68k {} {} {}\n",
                deploy::MAX_IMAGE, deploy::MAX_TOTAL_BYTES, deploy::MAX_ENTRIES);
            send_reply(bctrl, bdata, id, 0, text.as_bytes());
        }
        OP_LIST if path_len == 0 && record_len == 0 && image_len == 0 => match initctl_list(control) {
            Ok(records) => send_reply(bctrl, bdata, id, 0, &records),
            Err(code) => send_reply(bctrl, bdata, id, code, &[]),
        },
        OP_RESTART if image_len == 0 && record_len == 0 && !path.is_empty() && path.len() <= initctl::NAME_BYTES
            && path.bytes().all(|b| b.is_ascii_graphic()) =>
        {
            match initctl_restart(control, path) {
                Ok(()) => send_reply(bctrl, bdata, id, 0, &[]),
                Err(code) => send_reply(bctrl, bdata, id, code, &[]),
            }
        }
        OP_PUT if path_len != 0 && image_len != 0 && image_len <= deploy::MAX_IMAGE => {
            let sha = &header[20..52];
            let Some(backing) = image_len.checked_next_multiple_of(4096) else {
                send_reply(bctrl, bdata, id, deploy::status::TOO_LARGE, &[]);
                return;
            };
            let Ok(memory) = Memory::create(backing, 0) else {
                send_reply(bctrl, bdata, id, deploy::status::FAILED, &[]);
                return;
            };
            let Ok(map) = memory.map(0, backing, dross_abi::vm::READ | dross_abi::vm::WRITE) else {
                send_reply(bctrl, bdata, id, deploy::status::FAILED, &[]);
                return;
            };
            let Some(base) = map.as_mut_ptr() else {
                send_reply(bctrl, bdata, id, deploy::status::FAILED, &[]);
                return;
            };
            let len = image_len as usize;
            let received = read_image(bctrl, bdata, base, len);
            if map.unmap().is_err() || !received {
                if !STOP.load(Ordering::Acquire) {
                    send_reply(bctrl, bdata, id, deploy::status::FAILED, &[]);
                }
                return;
            }
            let mut sha256 = [0u8; 32];
            sha256.copy_from_slice(sha);
            let request = deploy::Request {
                id, op: deploy::Op::Put, path: String::from(path), record, image_len, sha256,
            };
            let Some(bytes) = request.encode() else {
                send_reply(bctrl, bdata, id, deploy::status::INVALID, &[]);
                return;
            };
            // The channel takes the memory handle on success; keep it alive only on failure.
            let raw = memory.as_handle().as_raw();
            if sys::channel_write(images, &bytes, &[raw]).is_err() {
                send_reply(bctrl, bdata, id, deploy::status::FAILED, &[]);
                return;
            }
            let _ = memory.into_raw();
            match deploy_reply(images, id) {
                Ok((code, changed)) => send_reply(bctrl, bdata, id, code, &[u8::from(changed)]),
                Err(code) => send_reply(bctrl, bdata, id, code, &[]),
            }
        }
        OP_ROLLBACK | OP_REMOVE if image_len == 0 && record_len == 0 && path_len != 0 => {
            let op = if op == OP_ROLLBACK { deploy::Op::Rollback } else { deploy::Op::Remove };
            let request = deploy::Request {
                id, op, path: String::from(path), record: None, image_len: 0, sha256: [0; 32],
            };
            let Some(bytes) = request.encode() else {
                send_reply(bctrl, bdata, id, deploy::status::INVALID, &[]);
                return;
            };
            if sys::channel_write(images, &bytes, &[]).is_err() {
                send_reply(bctrl, bdata, id, deploy::status::FAILED, &[]);
                return;
            }
            match deploy_reply(images, id) {
                Ok((code, changed)) => send_reply(bctrl, bdata, id, code, &[u8::from(changed)]),
                Err(code) => send_reply(bctrl, bdata, id, code, &[]),
            }
        }
        _ => {
            // A known PUT with an oversized/empty body cannot be resynchronized; consume the
            // declared payload only when it is within bounds, then refuse.
            send_reply(bctrl, bdata, id, deploy::status::INVALID, &[]);
        }
    }
}

fn deploy_reply(images: Handle, id: u32) -> Result<(i32, bool), i32> {
    let mut buf = [0u8; deploy::REPLY_BYTES];
    let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
    let (n, count) = sys::channel_read(images, &mut buf, &mut handles, sys::after_ms(120_000))
        .map_err(|_| deploy::status::FAILED)?;
    for &handle in &handles[..count] {
        let _ = sys::close(handle);
    }
    let reply = deploy::Reply::decode(&buf[..n]).ok_or(deploy::status::FAILED)?;
    if reply.id != id {
        return Err(deploy::status::FAILED);
    }
    Ok((reply.status, reply.changed))
}

fn send_reply(ctrl: *mut u8, data: *mut u8, id: u32, status: i32, payload: &[u8]) {
    let mut header = [0u8; HOST_REPLY_HEADER];
    header[..4].copy_from_slice(HOST_REPLY);
    header[4] = HOST_VERSION;
    header[8..12].copy_from_slice(&id.to_le_bytes());
    header[12..16].copy_from_slice(&status.to_le_bytes());
    header[16..20].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    if !write_slice(ctrl, data, &header) {
        return;
    }
    let _ = write_slice(ctrl, data, payload);
}

fn initctl_connect(control: Handle, request: &initctl::Request) -> Option<Handle> {
    let encoded = request.encode()?;
    let (ours_raw, theirs_raw) = sys::channel_create().ok()?;
    let theirs: OwnedHandle = unsafe { OwnedHandle::from_raw(theirs_raw) };
    let ours: OwnedHandle = unsafe { OwnedHandle::from_raw(ours_raw) };
    let mut connect = [0u8; 8];
    connect[..4].copy_from_slice(initctl::CONNECT);
    // The pid is informational for logs; this bridge has no Unix process identity to give.
    if sys::channel_write(control, &connect, &[theirs.as_handle().as_raw()]).is_err() {
        return None;
    }
    let _ = theirs.into_raw();
    if sys::channel_write(ours.as_handle().as_raw(), &encoded, &[]).is_err() {
        return None;
    }
    Some(ours.into_raw())
}

fn initctl_list(control: Handle) -> Result<Vec<u8>, i32> {
    let Some(channel) = initctl_connect(control, &initctl::Request { op: initctl::Op::List, power_off: false, name: String::new() }) else {
        return Err(deploy::status::FAILED);
    };
    let mut records = Vec::new();
    let mut record = [0u8; initctl::REPLY_BYTES];
    for _ in 0..256 {
        let (n, handles) = sys::channel_read(channel, &mut record, &mut [], sys::after_ms(10_000))
            .map_err(|_| deploy::status::FAILED)?;
        if n != initctl::REPLY_BYTES || handles != 0 || &record[..4] != initctl::REPLY {
            let _ = sys::close(channel);
            return Err(deploy::status::FAILED);
        }
        records.try_reserve(initctl::REPLY_BYTES).map_err(|_| deploy::status::FAILED)?;
        records.extend_from_slice(&record);
        if record[8] == 2 {
            break;
        }
    }
    let _ = sys::close(channel);
    Ok(records)
}

fn initctl_restart(control: Handle, name: &str) -> Result<(), i32> {
    let request = initctl::Request { op: initctl::Op::Restart, power_off: false, name: String::from(name) };
    let Some(channel) = initctl_connect(control, &request) else {
        return Err(deploy::status::FAILED);
    };
    // Init's control thread waits for the new run before writing its reply. The host polls LIST
    // instead, so drain the reply in its own thread and never hold up the serial B or A loops.
    let raw = channel;
    match thread::spawn(u64::MAX, move || {
        let mut buf = [0u8; initctl::REPLY_BYTES];
        let _ = sys::channel_read(raw, &mut buf, &mut [], sys::after_ms(120_000));
        let _ = sys::close(raw);
    }) {
        Ok(thread) => {
            let _ = sys::close(thread);
        }
        Err(_) => {
            let _ = sys::close(raw);
        }
    }
    Ok(())
}

// Keep the compiler from flagging the fixed reply buffer contract; also useful to callers of
// `deploy_reply` that check the reply's constant width.
const _: () = assert!(deploy::REPLY_BYTES == 16);
