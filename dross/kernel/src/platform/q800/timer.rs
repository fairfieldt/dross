//! The 6522 VIA1's timer 1, routed to 68040 IPL6. No guest uses these registers.
//! A fixed tick is sufficient for the shared scheduler's deadline accounting.
use core::sync::atomic::{AtomicU64, Ordering};

const VIA1: usize = 0x5000_0000;
const T1_COUNT_LOW: usize = 4;
const T1_COUNT_HIGH: usize = 5;
const ACR: usize = 11;
const IFR: usize = 13;
const IER: usize = 14;
const T1: u8 = 1 << 6;
const VIA_HZ: u64 = 783_360;
pub const HZ: u64 = 100;
static TICKS: AtomicU64 = AtomicU64::new(0);

fn reg(index: usize) -> *mut u8 { (VIA1 + index * 0x200) as *mut u8 }
fn write(index: usize, value: u8) { unsafe { reg(index).write_volatile(value) } }

pub fn init() {
    let count = (VIA_HZ / HZ - 2) as u16;
    write(IER, 0x7f);
    write(ACR, T1); // continuous T1, no PB7 output
    write(IFR, 0x7f);
    write(T1_COUNT_LOW, count as u8);
    write(T1_COUNT_HIGH, (count >> 8) as u8);
    write(IER, 0x80 | T1);
}

pub fn ticks() -> u64 { TICKS.load(Ordering::Relaxed) }
pub fn arm(_: u64) {}
pub fn arm_by(_: u64) {}
pub fn disarm() {} // Periodic tick is also the clock source.

pub fn fire() {
    if unsafe { reg(IFR).read_volatile() } & T1 == 0 {
        return;
    }
    write(IFR, T1);
    TICKS.fetch_add(1, Ordering::Relaxed);
    super::input::poll();
    crate::sched::timer_interrupt();
}
