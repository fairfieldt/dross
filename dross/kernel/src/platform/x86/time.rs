//! Time: the HPET as the reference, the TSC (invariant on the target) as the clock everything reads.

use acpi::hpet::Hpet;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::cpu::rdtsc;
use crate::firmware::Acpi;
use crate::println;

static TSC_HZ: AtomicU64 = AtomicU64::new(0);
static TSC_ZERO: AtomicU64 = AtomicU64::new(0);
static HPET_REGS: AtomicU64 = AtomicU64::new(0);
static HPET_FS: AtomicU64 = AtomicU64::new(0);
static HPET_MASK: AtomicU64 = AtomicU64::new(u64::MAX);

const HPET_CAP: usize = 0x0;
const HPET_CONFIG: usize = 0x10;
const HPET_COUNTER: usize = 0xf0;

fn hpet_reg(off: usize) -> *mut u64 {
    (HPET_REGS.load(Ordering::Relaxed) as usize + off) as *mut u64
}

/// The HPET main counter.
pub fn hpet_count() -> u64 {
    // SAFETY: mapped in `init`.
    unsafe {
        if HPET_MASK.load(Ordering::Relaxed) == u64::MAX {
            hpet_reg(HPET_COUNTER).read_volatile()
        } else {
            hpet_reg(HPET_COUNTER).cast::<u32>().read_volatile() as u64
        }
    }
}

/// The Deck exposes a 32-bit main counter. Calibration may straddle its wrap;
/// the measured interval must be shorter than one whole counter cycle.
fn hpet_elapsed(start: u64, end: u64, mask: u64) -> u64 {
    end.wrapping_sub(start) & mask
}

pub fn tick_hz() -> u64 {
    TSC_HZ.load(Ordering::Relaxed)
}

/// Nanoseconds since the kernel calibrated the TSC (0 before).
pub fn now_ns() -> u64 {
    let hz = tick_hz();
    if hz == 0 {
        return 0;
    }
    ((rdtsc() - TSC_ZERO.load(Ordering::Relaxed)) as u128 * 1_000_000_000 / hz as u128) as u64
}

pub fn ns_to_ticks(ns: u64) -> u64 {
    ticks_for_ns(ns, tick_hz())
}

/// Round up so a deadline cannot expire early due to conversion. Far-future
/// values saturate rather than wrapping into an already expired deadline.
fn ticks_for_ns(ns: u64, hz: u64) -> u64 {
    (ns as u128 * hz as u128).div_ceil(1_000_000_000).min(u64::MAX as u128) as u64
}

#[cfg(feature = "audit-test")]
fn audit_deadlines() {
    assert_eq!(ticks_for_ns(0, 3_000_000_000), 0);
    assert_eq!(ticks_for_ns(1, 1_500_000_000), 2);
    assert_eq!(ticks_for_ns(1_000_000_000, 3_000_000_000), 3_000_000_000);
    assert_eq!(ticks_for_ns(u64::MAX - 1, 3_000_000_000), u64::MAX);
    assert_eq!(ticks_for_ns(u64::MAX, u64::MAX), u64::MAX);
    assert!(ticks_at_ns(u64::MAX - 1) >= ticks_at_ns(1_000_000_000));
    assert_eq!(hpet_elapsed(0xffff_fff0, 0x10, u32::MAX as u64), 32);
    assert_eq!(hpet_elapsed(u64::MAX - 15, 16, u64::MAX), 32);
    assert_eq!(hpet_elapsed(100, 200, u32::MAX as u64), 100);
    println!("time: deadline rounding and overflow checks passed");
    println!("time: 32/64-bit HPET wrap checks passed");
}

/// The TSC value at `ns` on the `now_ns` clock.
pub fn ticks_at_ns(ns: u64) -> u64 {
    TSC_ZERO.load(Ordering::Relaxed).saturating_add(ns_to_ticks(ns))
}

/// A length of time in TSC ticks, in ns.
pub fn ticks_to_ns(tsc: u64) -> u64 {
    (tsc as u128 * 1_000_000_000 / tick_hz().max(1) as u128) as u64
}

pub fn ms_since(tsc: u64) -> f64 {
    (rdtsc() - tsc) as f64 * 1000.0 / tick_hz() as f64
}

pub fn delay_us(us: u64) {
    let end = rdtsc() + tick_hz() * us / 1_000_000;
    while rdtsc() < end {
        core::hint::spin_loop();
    }
}

/// TSC ticks over `ms` milliseconds of HPET time.
fn measure(ms: u64) -> u64 {
    let fs = HPET_FS.load(Ordering::Relaxed);
    let ticks = ms * 1_000_000_000_000 / fs;
    let mask = HPET_MASK.load(Ordering::Relaxed);
    assert!(ticks > 0 && ticks < mask / 2, "HPET calibration interval exceeds counter range");
    let h0 = hpet_count();
    let t0 = rdtsc();
    let mut elapsed;
    loop {
        elapsed = hpet_elapsed(h0, hpet_count(), mask);
        if elapsed >= ticks {
            break;
        }
    }
    let t1 = rdtsc();
    ((t1 - t0) as u128 * 1_000_000_000_000_000 / (elapsed as u128 * fs as u128)) as u64
}

pub fn init(acpi: &Acpi) {
    let h = Hpet::parse(acpi.hpet.as_ref().expect("no HPET table")).unwrap();
    assert_eq!(h.base.space, acpi::Gas::MEMORY);
    HPET_REGS.store(crate::mem::map_mmio(h.base.address, 0x400), Ordering::Relaxed);
    // SAFETY: the HPET's registers, just mapped.
    let cap = unsafe { hpet_reg(HPET_CAP).read_volatile() };
    HPET_MASK.store(if cap & (1 << 13) != 0 { u64::MAX } else { u32::MAX as u64 }, Ordering::Relaxed);
    let fs = cap >> 32;
    assert!(fs > 0 && fs <= 100_000_000, "HPET period {fs} fs");
    HPET_FS.store(fs, Ordering::Relaxed);
    // SAFETY: as above. Enable the main counter, legacy routing off.
    unsafe { hpet_reg(HPET_CONFIG).write_volatile(hpet_reg(HPET_CONFIG).read_volatile() & !3 | 1) };

    // Three 10 ms measurements; the median is the frequency.
    let mut m = [measure(10), measure(10), measure(10)];
    m.sort_unstable();
    TSC_ZERO.store(rdtsc(), Ordering::Relaxed);
    TSC_HZ.store(m[1], Ordering::Relaxed);
    #[cfg(feature = "audit-test")]
    audit_deadlines();
    println!(
        "time: hpet {:#x}, {} timers, {}-bit, {}.{:06} MHz; tsc {} Hz (spread {} Hz)",
        h.base.address,
        (cap >> 8 & 0x1f) + 1,
        if cap & (1 << 13) != 0 { 64 } else { 32 },
        1_000_000_000 / fs,
        1_000_000_000_000_000 / fs % 1_000_000,
        m[1],
        m[2] - m[0]
    );
}

static BOOT_EPOCH_S: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(1_767_225_600);

/// The battery clock (UTC), as Unix time; None if it reads as nonsense.
fn rtc_seconds() -> Option<u64> {
    let read = |register: u8| -> u8 {
        let value: u8;
        // SAFETY: the CMOS index and data ports, which only select and read a clock register. Bit 7 clear keeps NMIs on.
        unsafe {
            core::arch::asm!("out 0x70, al", in("al") register, options(nomem, nostack));
            core::arch::asm!("in al, 0x71", out("al") value, options(nomem, nostack));
        }
        value
    };
    let fields = || [read(0), read(2), read(4), read(7), read(8), read(9)];
    // Twice the same, outside an update.
    let mut values = None;
    for _ in 0..100_000 {
        if read(10) & 0x80 != 0 { continue; }
        let first = fields();
        if read(10) & 0x80 == 0 && first == fields() { values = Some(first); break; }
    }
    let [s, m, h, day, month, year] = values?;
    let status = read(11);
    let number = |v: u8| if status & 4 != 0 { v as u64 } else { (v >> 4) as u64 * 10 + (v & 15) as u64 };
    let (s, m, day, month, year) = (number(s), number(m), number(day), number(month), 2000 + number(year));
    let pm = status & 2 == 0 && h & 0x80 != 0;
    let h = (number(h & 0x7f) % if status & 2 == 0 { 12 } else { 24 }) + if pm { 12 } else { 0 };
    if s > 59 || m > 59 || h > 23 || !(1..=31).contains(&day) || !(1..=12).contains(&month) || year < 2020 { return None; }
    // Days from civil dates (Howard Hinnant's algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y / 400;
    let yoe = y - era * 400;
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    Some(days * 86_400 + h * 3_600 + m * 60 + s)
}

/// Sets the wall clock from the battery clock, if it can be read. Returns when the machine booted.
pub fn boot_epoch() -> u64 { BOOT_EPOCH_S.load(core::sync::atomic::Ordering::Relaxed) }

pub fn set_clock() -> u64 {
    if let Some(now) = rtc_seconds() {
        BOOT_EPOCH_S.store(now.saturating_sub(now_ns() / 1_000_000_000), core::sync::atomic::Ordering::Relaxed);
    }
    BOOT_EPOCH_S.load(core::sync::atomic::Ordering::Relaxed)
}
