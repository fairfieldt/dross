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
    let mut out = alloc::vec::Vec::new();
    let mut at = *cursor;
    while at < r.written {
        let b = r.buf[(at % RING_BYTES as u64) as usize];
        out.push(b);
        at += 1;
        if b == b'\n' {
            *cursor = at;
            return Some(out);
        }
    }
    None
}

/// Lines from programs' `LOG` calls. They go into the ring at once, but to the console later, from `drain`, which runs
/// where interrupts can be taken between lines: the idle loop, and a later `LOG` once a line has waited `STALE_US`.
/// A program that logs can't hold its CPU with interrupts off for as long as a slow UART takes. A kernel line writes
/// what is waiting before itself, so the console keeps the order things happened in, which harnesses rely on; panics
/// write it too. The queue is a fixed byte ring, so writing it out never allocates or frees.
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

/// Held by the one CPU writing queued lines out, which keeps them in order; it alone uses `SCRATCH`.
static DRAINING: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
struct Scratch(core::cell::UnsafeCell<[u8; MAX_LINE]>);
// SAFETY: used only by the holder of DRAINING.
unsafe impl Sync for Scratch {}
static SCRATCH: Scratch = Scratch(core::cell::UnsafeCell::new([0; MAX_LINE]));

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
    if let Some(mut ring) = RING.try_lock() {
        ring.record(us, format_args!("{line}"));
    }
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
        pending.oldest_us().is_some_and(|at| us.saturating_sub(at) >= STALE_US)
    };
    if stale {
        drain(usize::MAX);
    }
}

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

/// Writes queued lines with `write`, up to `lines` of them, each while no other CPU is writing one (with `wait`,
/// waiting for it; without, stopping). With `window`, takes interrupts between lines, holding nothing then: a CPU
/// that took one and went on to run threads mustn't keep the others from writing. Never allocates.
fn write_out(lines: usize, wait: bool, window: bool, mut write: impl FnMut(u64, &str)) {
    use core::sync::atomic::Ordering;
    for _ in 0..lines {
        while DRAINING.swap(true, Ordering::Acquire) {
            if !wait {
                return;
            }
            crate::sched::preemption_window();
        }
        // SAFETY: this CPU holds DRAINING.
        let scratch = unsafe { &mut *SCRATCH.0.get() };
        let next = match PENDING.try_lock() {
            Some(mut pending) => pending.pop(scratch),
            None if wait => PENDING.lock().pop(scratch),
            None => None,
        };
        if let Some((us, length)) = next {
            write(us, core::str::from_utf8(&scratch[..length]).unwrap_or("?"));
        }
        DRAINING.store(false, Ordering::Release);
        if next.is_none() {
            return;
        }
        if window {
            crate::sched::preemption_window();
        }
    }
}

/// Writes up to `lines` queued program lines to the console, taking interrupts between them, unless another CPU is
/// at it.
pub fn drain(lines: usize) {
    write_out(lines, false, true, crate::log::console);
}

pub fn pending() -> bool {
    let pending = PENDING.lock();
    pending.tail != pending.head
}

/// Writes every queued program line now, before the machine stops.
pub fn flush() {
    write_out(usize::MAX, true, true, crate::log::console);
}

/// For a kernel line about to be written, or a panic: every queued program line first, through `write` (the caller
/// holds the console), unless another CPU is writing them.
pub fn before_kernel_line(write: impl FnMut(u64, &str)) {
    write_out(usize::MAX, false, false, write);
}
