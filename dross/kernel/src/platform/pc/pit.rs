//! The PC's programmable interval timer (8254): the scheduler's one-shot deadline on channel 0 (IRQ 0), and the
//! reference the time stamp counter's rate is measured against on channel 2.
//!
//! There is no local APIC timer on the machines this is for. Channel 0 counts down from at most 65535 at 1.193182
//! MHz, 54.9 ms, so a later deadline takes several interrupts: each finds the deadline still ahead and arms the
//! next stretch.
use core::sync::atomic::{AtomicU64, Ordering};

use crate::cpu::{inb, outb, rdtsc};

/// The chip's input clock.
const HZ: u64 = 1_193_182;
const CHANNEL_0: u16 = 0x40;
const CHANNEL_2: u16 = 0x42;
const MODE: u16 = 0x43;
/// System control port B: bit 0 gates channel 2, bit 1 drives the speaker with it, bit 5 reads its output.
const PORT_B: u16 = 0x61;

/// The deadline (time stamp counter) the next interrupt is for: `u64::MAX` for none, 0 before the first.
static ARMED: AtomicU64 = AtomicU64::new(0);
/// A second deadline, the interrupt controller's for a line it is holding shut (`irq.rs`): `u64::MAX` for none.
static HOLD: AtomicU64 = AtomicU64::new(u64::MAX);
/// Timer ticks per counter tick, times 2^32.
static PIT_PER_TICK: AtomicU64 = AtomicU64::new(0);
/// Counter ticks in the longest stretch one count covers, less a margin.
static STRETCH: AtomicU64 = AtomicU64::new(0);

/// The time stamp counter's rate, measured over 20 ms of channel 2, three times: the median, and the spread.
pub fn calibrate() -> (u64, u64) {
    let mut rates = [measure(), measure(), measure()];
    rates.sort_unstable();
    (rates[1], rates[2] - rates[0])
}

/// The time stamp counter's rate, over 20 ms of channel 2, which it spins for.
pub fn measure() -> u64 {
    const COUNT: u64 = HZ / 50;
    // SAFETY: the timer's and port B's fixed ports. Channel 2 is gated on with the speaker off, loaded in mode
    // 0 (its output rises when the count runs out), and read back through port B.
    unsafe {
        outb(PORT_B, (inb(PORT_B) & !0x02) | 0x01);
        outb(MODE, 0xb0);
        outb(CHANNEL_2, COUNT as u8);
        outb(CHANNEL_2, (COUNT >> 8) as u8);
        let start = rdtsc();
        let mut end = start;
        // A machine whose channel 2 never finishes still boots: `init` refuses the rate this leaves.
        for _ in 0..50_000_000u32 {
            end = rdtsc();
            if inb(PORT_B) & 0x20 != 0 {
                break;
            }
        }
        (end - start) * HZ / COUNT
    }
}

/// Channel 0 as a one-shot (mode 4: a strobe when the count written runs out), with nothing counting yet.
pub fn init(tsc_hz: u64) {
    PIT_PER_TICK.store((HZ << 32) / tsc_hz, Ordering::Relaxed);
    STRETCH.store(tsc_hz / HZ * 0xf000, Ordering::Relaxed);
    // SAFETY: the timer's mode port.
    unsafe { outb(MODE, 0x38) };
    ARMED.store(u64::MAX, Ordering::Relaxed);
}

/// Counts toward `at` or the held lines' deadline, whichever is first.
fn program(at: u64) {
    let at = at.min(HOLD.load(Ordering::Relaxed));
    if at == u64::MAX {
        // Nothing stops a count that is running; its interrupt finds no deadline and arms nothing.
        return;
    }
    let ahead = at.saturating_sub(rdtsc()).min(STRETCH.load(Ordering::Relaxed));
    // At least a few of the chip's ticks, so the count is loaded before it is reached.
    let count = ((ahead * PIT_PER_TICK.load(Ordering::Relaxed)) >> 32).clamp(16, 0xffff);
    // SAFETY: channel 0's data port: low byte, then high, which starts the count.
    unsafe {
        outb(CHANNEL_0, count as u8);
        outb(CHANNEL_0, (count >> 8) as u8);
    }
}

/// Ensure the timer fires by `at`, retaining an already earlier interrupt.
pub fn arm_by(at: u64) {
    let current = ARMED.load(Ordering::Relaxed);
    if current == 0 || current > at {
        arm(at);
    }
}
pub fn arm(at: u64) {
    if ARMED.swap(at, Ordering::Relaxed) == at {
        return;
    }
    program(at);
}
pub fn disarm() {
    arm(u64::MAX);
}
/// The held lines' next deadline, replacing the last: `u64::MAX` when none is held. The interrupt that comes of it
/// is `irq.rs`'s to act on; the scheduler's deadline counts on as it was.
pub fn hold_until(at: u64) {
    HOLD.store(at, Ordering::Relaxed);
    let armed = ARMED.load(Ordering::Relaxed);
    program(if armed == 0 { u64::MAX } else { armed });
}
/// As `hold_until`, keeping an earlier deadline.
pub fn hold_by(at: u64) {
    if HOLD.load(Ordering::Relaxed) > at {
        hold_until(at);
    }
}
/// IRQ 0. True when the scheduler's deadline has come. Otherwise the next stretch toward it or toward a held line's
/// deadline is counting, or the count was one that a later `disarm` left running.
pub fn fired() -> bool {
    let at = ARMED.load(Ordering::Relaxed);
    if at == u64::MAX || at > rdtsc() {
        program(at);
        return false;
    }
    ARMED.store(u64::MAX, Ordering::Relaxed);
    // The scheduler arms its next deadline when it has one; a held line's counts on meanwhile.
    program(u64::MAX);
    true
}

/// Restore mode 4 and the retained scheduler/held-line deadline after the CPU
/// has restored its TSC. arm()'s duplicate-deadline optimization must not run.
pub fn resume() {
    unsafe { outb(MODE, 0x38) };
    program(ARMED.load(Ordering::Relaxed));
}
