//! Firmware-described timebase; deadlines round up and saturate.
use core::sync::atomic::{AtomicU64, Ordering};
static HZ: AtomicU64 = AtomicU64::new(0);
static ZERO: AtomicU64 = AtomicU64::new(0);
pub fn init(hz: u64) {
    assert!(hz > 0);
    HZ.store(hz, Ordering::Relaxed);
    ZERO.store(crate::platform::ticks(), Ordering::Relaxed);
}
pub fn tsc_hz() -> u64 {
    HZ.load(Ordering::Relaxed)
}
pub fn ns_to_tsc(ns: u64) -> u64 {
    (ns as u128 * tsc_hz() as u128)
        .div_ceil(1_000_000_000)
        .min(u64::MAX as u128) as u64
}
pub fn tsc_at_ns(ns: u64) -> u64 {
    ZERO.load(Ordering::Relaxed).saturating_add(ns_to_tsc(ns))
}
pub fn tsc_to_ns(t: u64) -> u64 {
    (t as u128 * 1_000_000_000 / tsc_hz().max(1) as u128).min(u64::MAX as u128) as u64
}
pub fn now_ns() -> u64 {
    if tsc_hz() == 0 {
        0
    } else {
        tsc_to_ns(crate::platform::ticks().saturating_sub(ZERO.load(Ordering::Relaxed)))
    }
}
pub fn ms_since(t: u64) -> f64 {
    tsc_to_ns(crate::platform::ticks().saturating_sub(t)) as f64 / 1_000_000.0
}
pub fn delay_us(us: u64) {
    let until = crate::platform::ticks().saturating_add(ns_to_tsc(us.saturating_mul(1000)));
    while crate::platform::ticks() < until {
        core::hint::spin_loop();
    }
}

static EPOCH: AtomicU64 = AtomicU64::new(0);
pub fn set_boot_epoch(epoch: u64) { EPOCH.store(epoch, Ordering::Relaxed); }
pub fn boot_epoch() -> u64 { EPOCH.load(Ordering::Relaxed) }
