//! VIA1 provides a fixed 100 Hz timebase. Avoid 128-bit multiply/divide on
//! the m68k backend: one tick is an integral number of nanoseconds.
use core::sync::atomic::{AtomicU64, Ordering};

const HZ: u64 = crate::board::timer::HZ;
const NS_PER_TICK: u64 = 1_000_000_000 / HZ;
const _: () = assert!(1_000_000_000 % HZ == 0);

static ZERO: AtomicU64 = AtomicU64::new(0);
static EPOCH: AtomicU64 = AtomicU64::new(0);

pub fn init(hz: u64) {
    assert_eq!(hz, HZ);
    ZERO.store(crate::platform::ticks(), Ordering::Relaxed);
}

pub const fn tick_hz() -> u64 { HZ }

pub fn ns_to_ticks(ns: u64) -> u64 {
    ns / NS_PER_TICK + u64::from(ns % NS_PER_TICK != 0)
}

pub fn ticks_at_ns(ns: u64) -> u64 {
    ZERO.load(Ordering::Relaxed).saturating_add(ns_to_ticks(ns))
}

pub fn ticks_to_ns(ticks: u64) -> u64 {
    ticks.saturating_mul(NS_PER_TICK)
}

pub fn now_ns() -> u64 {
    ticks_to_ns(crate::platform::ticks().saturating_sub(ZERO.load(Ordering::Relaxed)))
}

pub fn ms_since(tick: u64) -> f64 {
    ticks_to_ns(crate::platform::ticks().saturating_sub(tick)) as f64 / 1_000_000.0
}

pub fn delay_us(us: u64) {
    let until = crate::platform::ticks().saturating_add(ns_to_ticks(us.saturating_mul(1000)));
    while crate::platform::ticks() < until {
        crate::sched::preemption_window();
    }
}

pub fn set_boot_epoch(epoch: u64) { EPOCH.store(epoch, Ordering::Relaxed); }
pub fn boot_epoch() -> u64 { EPOCH.load(Ordering::Relaxed) }
