//! What wakes the CPU from its halt, for the vitals line: how often the idle loop's HLT returned, and the interrupts
//! taken in the same span, the timer's split into the deadlines it was armed for and the stretches a far deadline
//! takes (the 8254 counts at most 54.9 ms at a time, `pit.rs`). Each is a counter bumped where it happens; nothing
//! here wakes the CPU or takes a lock.
use core::fmt::Write;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

const LINES: usize = 16;

/// Returns from the idle loop's halt.
static HALTS: AtomicU32 = AtomicU32::new(0);
/// Timer interrupts for a deadline that had come, and those that only counted on toward a later one.
static DEADLINES: AtomicU32 = AtomicU32::new(0);
static STRETCHES: AtomicU32 = AtomicU32::new(0);
/// Every other line's interrupts.
static INTERRUPTS: [AtomicU32; LINES] = [const { AtomicU32::new(0) }; LINES];
/// When the last report's span ended (time stamp counter; 0 before the first).
static SINCE: AtomicU64 = AtomicU64::new(0);

/// The idle loop's halt returned.
pub fn halted() {
    HALTS.fetch_add(1, Ordering::Relaxed);
}

/// A timer interrupt: `due` when the scheduler's deadline had come.
pub fn timer(due: bool) {
    (if due { &DEADLINES } else { &STRETCHES }).fetch_add(1, Ordering::Relaxed);
}

/// An interrupt on a device's line.
pub fn line(line: u8) {
    if let Some(count) = INTERRUPTS.get(line as usize) {
        count.fetch_add(1, Ordering::Relaxed);
    }
}

/// Rates since the last report (the first: since the clock started), per second to a tenth: `; idle: 12.3 wakes/s
/// from halt; interrupts/s: timer 8.0 (stretches 0.0), line 11 3.2`.
pub fn report(out: &mut alloc::string::String, now: u64) {
    let since = match SINCE.swap(now, Ordering::Relaxed) {
        0 => crate::time::ticks_at_ns(0),
        since => since,
    };
    let take = |count: &AtomicU32| count.swap(0, Ordering::Relaxed) as u64;
    let (halts, deadlines, stretches) = (take(&HALTS), take(&DEADLINES), take(&STRETCHES));
    let lines: [u64; LINES] = core::array::from_fn(|i| take(&INTERRUPTS[i]));
    let ns = crate::time::ticks_to_ns(now.saturating_sub(since));
    if ns == 0 {
        return;
    }
    // Tenths of a count per second.
    let rate = |count: u64| {
        let tenths = count.saturating_mul(10_000_000_000) / ns;
        (tenths / 10, tenths % 10)
    };
    let (h, ht) = rate(halts);
    let (t, tt) = rate(deadlines + stretches);
    let (s, st) = rate(stretches);
    let _ = write!(out, "; idle: {h}.{ht} wakes/s from halt; interrupts/s: timer {t}.{tt} (stretches {s}.{st})");
    for (line, &count) in lines.iter().enumerate().filter(|(_, count)| **count != 0) {
        let (n, nt) = rate(count);
        let _ = write!(out, ", line {line} {n}.{nt}");
    }
}
