//! Time from the time stamp counter, at the rate `pit::calibrate` measured. Conversions are 64-bit fixed point: a
//! 128-bit multiply or divide is a library call on a 32-bit CPU, and the clock is read on every scheduling
//! decision and log line. Deadlines round up and saturate.
use core::sync::atomic::{AtomicU64, Ordering};

static HZ: AtomicU64 = AtomicU64::new(0);
static ZERO: AtomicU64 = AtomicU64::new(0);
/// 1e9 / hz and hz / 1e9, each times 2^32.
static NS_PER_TICK: AtomicU64 = AtomicU64::new(0);
static TICKS_PER_NS: AtomicU64 = AtomicU64::new(0);

/// A counter slower than this would make `NS_PER_TICK` overflow its 64 bits; one faster than the other bound,
/// `TICKS_PER_NS`' multiply in `scale`.
const SLOWEST: u64 = 1_000;
const FASTEST: u64 = 1 << 40;

/// `value * factor / 2^32`, saturating, where `factor` is a 32.32 fixed-point number below 2^52.
fn scale(value: u64, factor: u64, round_up: bool) -> u64 {
    let (value_high, value_low) = (value >> 32, value & 0xffff_ffff);
    let (factor_high, factor_low) = (factor >> 32, factor & 0xffff_ffff);
    let low = value_low * factor_low;
    let carry = u64::from(round_up && low & 0xffff_ffff != 0);
    // value_low * factor_high is below 2^52, and the low product's top half below 2^32.
    let middle = value_low * factor_high + (low >> 32) + carry;
    value_high.checked_mul(factor).and_then(|high| high.checked_add(middle)).unwrap_or(u64::MAX)
}

pub fn init(hz: u64) {
    assert!((SLOWEST..FASTEST).contains(&hz), "time stamp counter at {hz} Hz");
    HZ.store(hz, Ordering::Relaxed);
    NS_PER_TICK.store(((1_000_000_000u128 << 32) / hz as u128) as u64, Ordering::Relaxed);
    TICKS_PER_NS.store((((hz as u128) << 32).div_ceil(1_000_000_000)) as u64, Ordering::Relaxed);
    ZERO.store(crate::platform::ticks(), Ordering::Relaxed);
    #[cfg(feature = "audit-test")]
    audit();
}
pub fn tick_hz() -> u64 {
    HZ.load(Ordering::Relaxed)
}
pub fn ns_to_ticks(ns: u64) -> u64 {
    scale(ns, TICKS_PER_NS.load(Ordering::Relaxed), true)
}
pub fn ticks_at_ns(ns: u64) -> u64 {
    ZERO.load(Ordering::Relaxed).saturating_add(ns_to_ticks(ns))
}
pub fn ticks_to_ns(t: u64) -> u64 {
    scale(t, NS_PER_TICK.load(Ordering::Relaxed), false)
}
#[inline(always)]
pub fn now_ns() -> u64 {
    if tick_hz() == 0 {
        0
    } else {
        ticks_to_ns(crate::platform::ticks().saturating_sub(ZERO.load(Ordering::Relaxed)))
    }
}
pub fn ms_since(t: u64) -> f64 {
    ticks_to_ns(crate::platform::ticks().saturating_sub(t)) as f64 / 1_000_000.0
}
pub fn delay_us(us: u64) {
    let until = crate::platform::ticks().saturating_add(ns_to_ticks(us.saturating_mul(1000)));
    while crate::platform::ticks() < until {
        core::hint::spin_loop();
    }
}

/// The fixed-point conversions against exact 128-bit ones, at this machine's rate.
#[cfg(feature = "audit-test")]
fn audit() {
    let hz = tick_hz();
    // Each factor is within one unit of its last place, so a result is within that share of itself, and one more
    // for its own rounding.
    let (to_ticks, to_ns) = (TICKS_PER_NS.load(Ordering::Relaxed), NS_PER_TICK.load(Ordering::Relaxed));
    for value in [0, 1, 999, 1_000_000, 86_400_000_000_000, u64::from(u32::MAX), 1 << 40, 1 << 52, u64::MAX / 2, u64::MAX] {
        let exact = (value as u128 * hz as u128).div_ceil(1_000_000_000).min(u64::MAX as u128) as u64;
        let ticks = ns_to_ticks(value);
        // Rounded up, never early.
        assert!(ticks >= exact && ticks - exact <= exact / to_ticks + 1, "ns_to_ticks({value}) = {ticks}, exactly {exact}");
        let exact = (value as u128 * 1_000_000_000 / hz as u128).min(u64::MAX as u128) as u64;
        let ns = ticks_to_ns(value);
        assert!(ns <= exact && exact - ns <= exact / to_ns + 1, "ticks_to_ns({value}) = {ns}, exactly {exact}");
    }
    crate::println!("time: fixed-point conversions agree with 128-bit arithmetic at {hz} Hz");
}

static EPOCH: AtomicU64 = AtomicU64::new(0);
pub fn set_boot_epoch(epoch: u64) {
    EPOCH.store(epoch, Ordering::Relaxed);
}
pub fn boot_epoch() -> u64 {
    EPOCH.load(Ordering::Relaxed)
}

/// The battery clock (UTC), as Unix time; None if it reads as nonsense.
fn rtc_seconds() -> Option<u64> {
    let read = |register: u8| -> u8 {
        // SAFETY: the CMOS index and data ports, which only select and read a clock register. Bit 7 clear keeps NMIs on.
        unsafe {
            crate::cpu::outb(0x70, register);
            crate::cpu::inb(0x71)
        }
    };
    let fields = || [read(0), read(2), read(4), read(7), read(8), read(9)];
    // Twice the same, outside an update.
    let mut values = None;
    for _ in 0..100_000 {
        if read(10) & 0x80 != 0 {
            continue;
        }
        let first = fields();
        if read(10) & 0x80 == 0 && first == fields() {
            values = Some(first);
            break;
        }
    }
    let [s, m, h, day, month, year] = values?;
    let status = read(11);
    let number = |v: u8| if status & 4 != 0 { v as u64 } else { (v >> 4) as u64 * 10 + (v & 15) as u64 };
    let (s, m, day, month, year) = (number(s), number(m), number(day), number(month), 2000 + number(year));
    let pm = status & 2 == 0 && h & 0x80 != 0;
    let h = (number(h & 0x7f) % if status & 2 == 0 { 12 } else { 24 }) + if pm { 12 } else { 0 };
    if s > 59 || m > 59 || h > 23 || !(1..=31).contains(&day) || !(1..=12).contains(&month) {
        return None;
    }
    // Days from civil dates (Howard Hinnant's algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y / 400;
    let yoe = y - era * 400;
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    Some(days * 86_400 + h * 3_600 + m * 60 + s)
}

/// Sets when the machine booted from the battery clock, if that reads as a date. Returns it: zero says nothing
/// here knows the date (a flat CR2032 in a twenty-year-old laptop), and a program that needs it asks the network.
pub fn set_clock() -> u64 {
    if let Some(now) = rtc_seconds().filter(|&date| date >= 1_577_836_800) {
        set_boot_epoch(now.saturating_sub(now_ns() / 1_000_000_000));
    }
    boot_epoch()
}

/// The VAIO can have a valid ticking RTC set to a date before 2020. Boot
/// deliberately uses its fallback epoch then. Preserve that epoch and account
/// for sleep using the *difference* of the two RTC samples, not its date.
pub fn rtc_before_sleep() -> Option<u64> {
    rtc_seconds()
}
pub fn resume_clock(before: Option<u64>) {
    let Some(after) = rtc_seconds() else { return };
    if let Some(slept) = before.and_then(|t| after.checked_sub(t)) {
        set_boot_epoch(boot_epoch().saturating_add(slept));
    } else if after >= 1_577_836_800 {
        set_boot_epoch(after.saturating_sub(now_ns() / 1_000_000_000));
    }
}
