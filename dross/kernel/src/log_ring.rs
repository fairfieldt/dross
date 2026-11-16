//! Shared bounded kernel log retention.
use core::fmt::{self, Write};
use spin::Mutex;
/// The last MiB of the log as records in Linux's /dev/kmsg format ("6,SEQ,USEC,-;MESSAGE\n"), for programs that
/// read /dev/kmsg (ethd's network log sends it to the LAN).
const RING_BYTES: usize = 1 << 20;

pub struct Ring {
    buf: [u8; RING_BYTES],
    /// Bytes ever written.
    written: u64,
    seq: u64,
}

pub(crate) static RING: Mutex<Ring> = Mutex::new(Ring {
    buf: [0; RING_BYTES],
    written: 0,
    seq: 0,
});

impl Ring {
    fn put(&mut self, b: u8) {
        self.buf[(self.written % RING_BYTES as u64) as usize] = b;
        self.written += 1;
    }

    pub(crate) fn record(&mut self, us: u64, args: fmt::Arguments) {
        struct W<'a>(&'a mut Ring);
        impl Write for W<'_> {
            fn write_str(&mut self, s: &str) -> fmt::Result {
                // One record is one line.
                for b in s.bytes() {
                    self.0.put(if b == b'\n' { b' ' } else { b });
                }
                Ok(())
            }
        }
        let seq = self.seq;
        self.seq += 1;
        let _ = write!(W(self), "6,{seq},{us},-;{args}");
        self.put(b'\n');
    }
}

/// Private cold-owner progress publication after exact capability authentication.
/// One try-lock and a fixed numeric record: no heap, console drain, device access,
/// or operation Gate. Missing records (including lock contention) prove nothing.
pub(crate) fn cold_progress(user: u64, kernel: u64) -> bool {
    let Some(mut ring) = RING.try_lock() else { return false; };
    ring.record(crate::time::now_ns() / 1000,
        format_args!("apple-pcie-cold-progress: user={user:#018x} kernel={kernel:#018x}"));
    true
}

/// Records whose writer gave up on the ring (`add`); the next record that gets in says how many.
static LOST: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// How long a writer waits for the ring. Its holders copy one record (a writer, or `read_record` for LOG_READ), so
/// this is reached only when the holder is this CPU, interrupted, or an NMI's.
const WAIT_NS: u64 = 200_000;

/// Adds a kernel or program line to the ring. A writer waits briefly for a ring another CPU holds rather than drop its
/// line: with a reader on LOG_READ (a /dev/kmsg reader, logd, the soak's log-reader), dropping at the first contention
/// lost kernel lines a test then looked for (x86 SMP4 soak, "out of memory at a fault ... logged false").
pub(crate) fn add(us: u64, args: fmt::Arguments) {
    let mut ring = match RING.try_lock() {
        Some(ring) => ring,
        None => {
            let until = crate::time::now_ns().saturating_add(WAIT_NS);
            loop {
                core::hint::spin_loop();
                if let Some(ring) = RING.try_lock() {
                    break ring;
                }
                if crate::time::now_ns() >= until {
                    LOST.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                    return;
                }
            }
        }
    };
    let lost = LOST.swap(0, core::sync::atomic::Ordering::Relaxed);
    if lost != 0 {
        ring.record(us, format_args!("({lost} log records lost: the log was held too long)"));
    }
    let before = ring.written;
    ring.record(us, args);
    carry::append(&ring, before);
}

/// DIAGNOSTIC (diag/usb-hang-carryover, never for merging): the log copied into the phone's `ramoops` region, which
/// the kernel keeps out of its allocator and a watchdog reset leaves in DRAM, so the next RAM-booted image prints what
/// the last one logged before it died.
pub mod carry {
    use core::sync::atomic::{AtomicU64, Ordering};
    const MAGIC: u64 = u64::from_le_bytes(*b"DRSCARRY");
    const BYTES: u64 = 0x40_0000;
    const DATA: u64 = 64;
    static BASE: AtomicU64 = AtomicU64::new(0);
    fn clean(va: u64, len: u64) {
        let mut line = va & !63;
        while line < va + len {
            #[cfg(target_arch = "aarch64")]
            unsafe { core::arch::asm!("dc civac, {}", in(reg) line, options(nostack)) };
            line += 64;
        }
        #[cfg(target_arch = "aarch64")]
        unsafe { core::arch::asm!("dsb sy", options(nostack)) };
    }
    /// Print the previous boot's carried log (its last 48 KiB), then start carrying this one's.
    pub fn start(phys: u64) {
        let va = crate::mem::virt(phys);
        let header = va as *mut u64;
        // SAFETY: the stock ramoops reservation, in the direct map and outside the allocator (phone/README.md).
        unsafe {
            if header.read_volatile() == MAGIC {
                let len = header.add(1).read_volatile().min(BYTES - DATA);
                let from = len.saturating_sub(48 << 10);
                crate::println!("carry: previous boot logged {len} bytes; its last {}:", len - from);
                let text = core::slice::from_raw_parts((va + DATA + from) as *const u8, (len - from) as usize);
                for line in text.split(|&b| b == b'\n') {
                    if let Ok(line) = core::str::from_utf8(line) {
                        crate::println!("prev| {line}");
                    }
                }
                crate::println!("carry: end of previous boot");
            } else {
                crate::println!("carry: no previous boot log");
            }
            header.write_volatile(MAGIC);
            header.add(1).write_volatile(0);
            clean(va, DATA);
        }
        BASE.store(va, Ordering::Release);
    }
    pub(super) fn append(ring: &super::Ring, from: u64) {
        let va = BASE.load(Ordering::Acquire);
        if va == 0 {
            return;
        }
        let header = va as *mut u64;
        // SAFETY: as in `start`; the caller holds the ring lock, so appends don't interleave.
        unsafe {
            let mut len = header.add(1).read_volatile();
            let start = len;
            for at in from..ring.written {
                if len >= BYTES - DATA - 1 {
                    break;
                }
                ((va + DATA + len) as *mut u8).write_volatile(ring.buf[(at % super::RING_BYTES as u64) as usize]);
                len += 1;
            }
            if len < BYTES - DATA {
                ((va + DATA + len) as *mut u8).write_volatile(b'\n');
                len += 1;
            }
            clean(va + DATA + start, len - start);
            header.add(1).write_volatile(len);
            clean(va + 8, 8);
        }
    }
}

/// The record at `cursor` (a byte position, 0 for the oldest kept), with the cursor moved past it.
pub fn read_record(cursor: &mut u64) -> Option<alloc::vec::Vec<u8>> {
    let r = RING.lock();
    let oldest = r.written.saturating_sub(RING_BYTES as u64);
    if *cursor < oldest {
        // Overwritten: resume at the first whole record still there.
        let mut at = oldest;
        while at < r.written && r.buf[(at % RING_BYTES as u64) as usize] != b'\n' {
            at += 1;
        }
        *cursor = at + 1;
    }
    // Find the record's end first, so the copy allocates once: writers wait while this holds the ring.
    let mut end = *cursor;
    while end < r.written && r.buf[(end % RING_BYTES as u64) as usize] != b'\n' {
        end += 1;
    }
    if end >= r.written {
        return None;
    }
    let mut out = alloc::vec::Vec::with_capacity((end + 1 - *cursor) as usize);
    for at in *cursor..=end {
        out.push(r.buf[(at % RING_BYTES as u64) as usize]);
    }
    *cursor = end + 1;
    Some(out)
}

/// Lines from programs' `LOG` calls. They go into the ring at once, but to the console later, from `drain`, which runs
/// where interrupts can be taken: the idle loop, and a later `LOG` once a line has waited `STALE_US`. A program that
/// logs can't hold its CPU with interrupts off for as long as a slow UART takes, and an idle CPU writing lines stops
/// every `SLICE_US` to take its interrupts, even partway through a line: otherwise a thread woken there waited for the
/// whole line, up to 65 ms with QEMU's framebuffer (results/kernel-perf-20261109/step0). A kernel line writes what is
/// waiting before itself, the rest of a line begun first, so the console keeps lines whole and in the order things
/// happened, which harnesses rely on; panics write it too. The queue is a fixed byte ring, so writing it out never
/// allocates or frees.
struct Pending {
    buf: [u8; PENDING_BYTES],
    /// Bytes ever queued and ever taken: a record is a u64 time (us), a u16 length, then the line.
    tail: u64,
    head: u64,
    dropped: u64,
}
static PENDING: Mutex<Pending> = Mutex::new(Pending { buf: [0; PENDING_BYTES], tail: 0, head: 0, dropped: 0 });
const PENDING_BYTES: usize = 512 << 10;
/// Longer lines are cut.
const MAX_LINE: usize = 8 << 10;
const STALE_US: u64 = 10_000;
/// A process may log `LOG_BURST` bytes at once and `LOG_RATE` a second after that; past it, lines are dropped.
pub const LOG_BURST: u64 = 256 << 10;
pub const LOG_RATE: u64 = 64 << 10;

/// Held by the one CPU writing queued lines out, which keeps them in order; it alone uses `SCRATCH`. Taken only by
/// a CPU that holds the console.
static DRAINING: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// The line in `SCRATCH` is partly written.
static PARTIAL: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// How long `drain` writes before it lets the CPU take interrupts.
const SLICE_US: u64 = 20;
struct Scratch(core::cell::UnsafeCell<([u8; MAX_LINE], Line)>);
// SAFETY: used only by the holder of DRAINING.
unsafe impl Sync for Scratch {}
/// The line being written: its time, its length and how much of it is out.
struct Line {
    us: u64,
    length: usize,
    done: usize,
}
static SCRATCH: Scratch = Scratch(core::cell::UnsafeCell::new(([0; MAX_LINE], Line { us: 0, length: 0, done: 0 })));

impl Pending {
    fn at(&self, position: u64) -> usize {
        (position % PENDING_BYTES as u64) as usize
    }
    fn push(&mut self, us: u64, line: &[u8]) -> bool {
        let need = 10 + line.len() as u64;
        if self.tail - self.head + need > PENDING_BYTES as u64 {
            return false;
        }
        let header = us.to_le_bytes().into_iter().chain((line.len() as u16).to_le_bytes());
        for b in header.chain(line.iter().copied()) {
            let at = self.at(self.tail);
            self.buf[at] = b;
            self.tail += 1;
        }
        true
    }
    fn take(&mut self, n: usize) -> impl Iterator<Item = u8> + '_ {
        (0..n).map(move |_| {
            let b = self.buf[self.at(self.head)];
            self.head += 1;
            b
        })
    }
    fn oldest_us(&self) -> Option<u64> {
        (self.tail != self.head).then(|| {
            let mut us = [0; 8];
            for (i, b) in us.iter_mut().enumerate() {
                *b = self.buf[self.at(self.head + i as u64)];
            }
            u64::from_le_bytes(us)
        })
    }
    /// The next line into `out`: its time and length.
    fn pop(&mut self, out: &mut [u8; MAX_LINE]) -> Option<(u64, usize)> {
        let us = self.oldest_us()?;
        let mut header = self.take(10).skip(8);
        let length = u16::from_le_bytes([header.next().unwrap(), header.next().unwrap()]) as usize;
        drop(header);
        for (dst, b) in out.iter_mut().zip(self.take(length)) {
            *dst = b;
        }
        Some((us, length))
    }
}

/// One line of a program's log: `name: text`, with control characters but tab written as `\xNN` so that it stays
/// one line and can't pass for something else.
pub fn user_line(name: &str, text: &[u8]) {
    use alloc::string::String;
    let text = String::from_utf8_lossy(text);
    let text = text.trim_end();
    let mut line = String::new();
    if line.try_reserve(name.len() + 2 + text.len() + 16).is_err() {
        PENDING.lock().dropped += 1;
        return;
    }
    line.push_str(name);
    line.push_str(": ");
    for c in text.chars() {
        if (c < ' ' && c != '\t') || c == '\x7f' {
            let _ = write!(line, "\\x{:02x}", c as u32);
        } else {
            line.push(c);
        }
    }
    let mut end = line.len().min(MAX_LINE);
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    line.truncate(end);
    let us = crate::time::now_ns() / 1000;
    add(us, format_args!("{line}"));
    let stale = {
        let mut pending = PENDING.lock();
        if pending.dropped != 0 {
            let mut note = [0u8; 64];
            let mut cursor = Cursor { buf: &mut note, len: 0 };
            let _ = write!(cursor, "({} program log lines dropped)", pending.dropped);
            let len = cursor.len;
            if pending.push(us, &note[..len]) {
                pending.dropped = 0;
            }
        }
        if pending.dropped != 0 || !pending.push(us, line.as_bytes()) {
            pending.dropped += 1;
        }
        let stale = pending.oldest_us().is_some_and(|at| us.saturating_sub(at) >= STALE_US);
        stale.then_some(pending.tail)
    };
    if let Some(through) = stale {
        write_through(through);
    }
}

/// A `LOG` that finds the queue stale writes it out as far as its own line, as a slow console makes a program wait,
/// but `STALE_SLICES` at a time with the CPU's other threads let run between. Holding the CPU for all of it starved
/// them for as long as the UART took, seconds after a goroutine dump: unixd's readiness monitor among them, so a TUN
/// packet sat unread and MagicDNS lookups timed out (results/net-tun-unixd/dns-miss: "cpu10 rescheduled 1952.9 ms after
/// its timer", last system call LOG). Gives up after `WAIT_MS`, as `wait_written` does, so a stuck console can't hold
/// the caller.
fn write_through(target: u64) {
    const WAIT_MS: u64 = 1000;
    let end = crate::time::now_ns().saturating_add(WAIT_MS * 1_000_000);
    loop {
        // Not waiting for the console: another CPU's kernel line holds it, interrupts off, for as long as it writes the
        // whole queue, and this CPU's threads would wait that long too. This one yields instead and tries again. Only
        // here: with the idle loop's slices skipping too, the x86 NMI selftest's kernel line took 48 ms to write two
        // queued lines, its CPU's program stood still, and the test failed (results/kernel-log-drain/nmi-everywhere).
        drain_with(STALE_SLICES, false);
        let done = PENDING.lock().head >= target && !PARTIAL.load(core::sync::atomic::Ordering::Relaxed);
        // Only a program's thread switches here: the idle loop finishing a line keeps to its own slices.
        if done || crate::time::now_ns() > end || crate::sched::try_current_process().is_none() {
            return;
        }
        crate::sched::request_resched();
        crate::sched::preempt_point();
    }
}
const STALE_SLICES: usize = 50;

struct Cursor<'a> {
    buf: &'a mut [u8],
    len: usize,
}
impl Write for Cursor<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let n = s.len().min(self.buf.len() - self.len);
        self.buf[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
        self.len += n;
        Ok(())
    }
}

/// Writes a piece of a line: its time, the text, whether the piece begins the line and whether it ends it.
pub type Piece<'a> = &'a mut dyn FnMut(u64, &str, bool, bool);

/// Writes queued lines through `write` (the caller holds the console), the rest of a line begun earlier first. With a
/// budget (platform ticks), stops once it has passed, maybe partway through a line. Says whether lines remain. Never
/// allocates.
fn write_out(budget: Option<u64>, write: Piece) -> bool {
    use core::sync::atomic::Ordering;
    if DRAINING.swap(true, Ordering::Acquire) {
        return false;
    }
    // SAFETY: this CPU holds DRAINING.
    let (text, line) = unsafe { &mut *SCRATCH.0.get() };
    let start = crate::platform::ticks();
    let more = loop {
        if !PARTIAL.load(Ordering::Relaxed) {
            let Some((us, length)) = PENDING.try_lock().and_then(|mut pending| pending.pop(text)) else { break false };
            let length = if core::str::from_utf8(&text[..length]).is_ok() {
                length
            } else {
                text[0] = b'?';
                1
            };
            *line = Line { us, length, done: 0 };
            PARTIAL.store(true, Ordering::Relaxed);
        }
        let all = core::str::from_utf8(&text[..line.length]).unwrap_or("?");
        // A character at a time against a budget: one takes about 40 us with QEMU's framebuffer.
        let mut end = match budget {
            Some(_) => (line.done + 1).min(all.len()),
            None => all.len(),
        };
        while !all.is_char_boundary(end) {
            end += 1;
        }
        write(line.us, &all[line.done..end], line.done == 0, end == all.len());
        line.done = end;
        if end == all.len() {
            PARTIAL.store(false, Ordering::Relaxed);
        }
        if budget.is_some_and(|b| crate::platform::ticks().wrapping_sub(start) >= b) {
            break true;
        }
    };
    DRAINING.store(false, Ordering::Release);
    more
}

/// Writes queued program lines to the console for up to `slices` of `SLICE_US`, taking interrupts between them.
pub fn drain(slices: usize) {
    drain_with(slices, true);
}
/// As `drain`, but unless `wait`, stops at once if another CPU holds the console. False if it did.
fn drain_with(slices: usize, wait: bool) -> bool {
    let budget = crate::time::ns_to_ticks(SLICE_US * 1000).max(1);
    for _ in 0..slices {
        match crate::log::console(wait, &mut |write| write_out(Some(budget), write)) {
            Some(true) => {}
            Some(false) => return true,
            None => return false,
        }
        crate::sched::preemption_window();
    }
    true
}

pub fn pending() -> bool {
    let pending = PENDING.lock();
    pending.tail != pending.head || PARTIAL.load(core::sync::atomic::Ordering::Relaxed)
}

/// Waits until every program line queued so far has reached the console, writing them out itself when no other CPU
/// is, with interrupts taken between pieces. Gives up after `WAIT_MS`, so a stuck console can't hold the caller.
pub fn wait_written() {
    const WAIT_MS: u64 = 1000;
    let target = PENDING.lock().tail;
    let end = crate::time::now_ns().saturating_add(WAIT_MS * 1_000_000);
    loop {
        drain(usize::MAX);
        if PENDING.lock().head >= target && !PARTIAL.load(core::sync::atomic::Ordering::Relaxed) {
            return;
        }
        if crate::time::now_ns() > end {
            return;
        }
        // Another CPU is writing them out.
        crate::sched::preemption_window();
    }
}

/// Writes every queued program line now, before the machine stops.
pub fn flush() {
    while pending() {
        drain(usize::MAX);
    }
}

/// For a kernel line about to be written, or a panic: every queued program line first, through `write` (the caller
/// holds the console).
pub fn before_kernel_line(write: Piece) {
    write_out(None, write);
}

/// Bytes a process has written to the log as a stream (`log::STREAM`, a program's stderr) after its last newline.
/// They become a line at the next newline, at `MAX_PARTIAL` bytes, `PARTIAL_NS` after the first of them, or when the
/// process ends: a program that writes a line in pieces (Rust's eprintln! writes each formatted piece) logs it whole.
pub struct Partial {
    bytes: alloc::vec::Vec<u8>,
    /// When the first of `bytes` came (ns).
    since_ns: u64,
}
impl Partial {
    pub const fn new() -> Self {
        Self { bytes: alloc::vec::Vec::new(), since_ns: 0 }
    }
}
const MAX_PARTIAL: usize = 4096;
pub const PARTIAL_NS: u64 = 100_000_000;
/// Processes that may have bytes in `Partial`, for the idle loop to finish after `PARTIAL_NS`.
static PARTIALS: Mutex<alloc::vec::Vec<alloc::sync::Weak<crate::process::Process>>> =
    Mutex::new(alloc::vec::Vec::new());

fn stream_line(p: &crate::process::Process, line: &[u8]) {
    if p.log_allowed(line.len() as u64 + 1) {
        user_line(&p.name, line);
    }
}

/// `LOG` with `log::STREAM`: adds `data` to `p`'s stream, logging each line it completes.
pub fn stream(p: &alloc::sync::Arc<crate::process::Process>, data: &[u8]) {
    let mut lines = alloc::vec::Vec::new();
    let started = {
        let mut partial = p.log_partial.lock();
        let was_empty = partial.bytes.is_empty();
        for &b in data {
            if b == b'\n' {
                lines.push(core::mem::take(&mut partial.bytes));
            } else {
                if partial.bytes.try_reserve(1).is_err() {
                    break;
                }
                partial.bytes.push(b);
                if partial.bytes.len() >= MAX_PARTIAL {
                    lines.push(core::mem::take(&mut partial.bytes));
                }
            }
        }
        // A newly started remainder waits at most PARTIAL_NS from now.
        let started = !partial.bytes.is_empty() && (was_empty || !lines.is_empty());
        if started {
            partial.since_ns = crate::time::now_ns();
        }
        started
    };
    if started {
        let mut partials = PARTIALS.lock();
        if partials.try_reserve(1).is_ok() {
            partials.push(alloc::sync::Arc::downgrade(p));
        }
    }
    for line in lines {
        stream_line(p, &line);
    }
}

/// Logs what `p` has written since its last newline, if anything.
pub fn flush_partial(p: &crate::process::Process) {
    let bytes = core::mem::take(&mut p.log_partial.lock().bytes);
    if !bytes.is_empty() {
        stream_line(p, &bytes);
    }
}

/// When the oldest unfinished stream line is due to be logged anyway (ns), if there is one.
pub fn partial_due() -> Option<u64> {
    let mut partials = PARTIALS.lock();
    let mut due = None::<u64>;
    partials.retain(|weak| match weak.upgrade() {
        Some(p) => {
            let partial = p.log_partial.lock();
            let keep = !partial.bytes.is_empty();
            if keep {
                let at = partial.since_ns.saturating_add(PARTIAL_NS);
                due = Some(due.map_or(at, |d| d.min(at)));
            }
            keep
        }
        None => false,
    });
    due
}

/// For the idle loop: logs every unfinished stream line older than `PARTIAL_NS`.
pub fn flush_due_partials() {
    let now = crate::time::now_ns();
    let due: alloc::vec::Vec<_> = {
        let partials = PARTIALS.lock();
        partials.iter().filter_map(alloc::sync::Weak::upgrade).collect()
    };
    for p in due {
        let bytes = {
            let mut partial = p.log_partial.lock();
            if partial.bytes.is_empty() || now.saturating_sub(partial.since_ns) < PARTIAL_NS {
                continue;
            }
            core::mem::take(&mut partial.bytes)
        };
        stream_line(&p, &bytes);
    }
}

/// Private CPU fixture: exercise bounded publication while the real ring is held.
#[cfg(feature="cold-progress-fixture")]
pub(crate) fn cold_progress_fixture_held<T>(f:impl FnOnce()->T)->T{let _ring=RING.lock();f()}
