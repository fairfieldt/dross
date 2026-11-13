#![no_std]
#![allow(dead_code)]

#[cfg(test)]
extern crate std;

// Linkage stubs for the state-machine tests. These do not qualify kernel
// scheduling, MMIO, interrupt masking, hardware timers or physical mute.
mod cpu {
    pub fn index() -> u32 { 0 }
}
mod time {
    pub fn now_ns() -> u64 { 0 }
    pub fn tick_hz() -> u64 { 24_000_000 }
    pub fn ticks_at_ns(ns: u64) -> u64 {
        (ns as u128 * 24_000_000 / 1_000_000_000) as u64
    }
}
mod platform {
    pub mod ipi{pub fn reschedule(_:u32){}}
    pub fn ticks() -> u64 { 0 }
}
mod generic_timer {
    pub fn arm_by(_: u64) {}
}
mod audio_cutoff;
