//! Firmware-described timebase; deadlines round up and saturate.
use core::sync::atomic::{AtomicU64, Ordering};
static HZ: AtomicU64 = AtomicU64::new(0);
static ZERO: AtomicU64 = AtomicU64::new(0);
pub fn init(hz: u64) {
    assert!(hz > 0);
    HZ.store(hz, Ordering::Relaxed);
    ZERO.store(crate::platform::ticks(), Ordering::Relaxed);
}
pub fn tick_hz() -> u64 {
    HZ.load(Ordering::Relaxed)
}
pub fn ns_to_ticks(ns: u64) -> u64 {
    (ns as u128 * tick_hz() as u128)
        .div_ceil(1_000_000_000)
        .min(u64::MAX as u128) as u64
}
pub fn ticks_at_ns(ns: u64) -> u64 {
    ZERO.load(Ordering::Relaxed).saturating_add(ns_to_ticks(ns))
}
pub fn ticks_to_ns(t: u64) -> u64 {
    (t as u128 * 1_000_000_000 / tick_hz().max(1) as u128).min(u64::MAX as u128) as u64
}
// Keep the admitted urgent cutoff chain within its audited stack reserve.
// Fresh emitted-code evidence: results/apple-m2/20261110-preflight/cutoff-root-integration/.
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

static EPOCH: AtomicU64 = AtomicU64::new(0);
pub fn set_boot_epoch(epoch: u64) { EPOCH.store(epoch, Ordering::Relaxed); }
pub fn boot_epoch() -> u64 { EPOCH.load(Ordering::Relaxed) }
