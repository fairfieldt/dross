// SPDX-License-Identifier: GPL-2.0-or-later
//! The BCM4387's two functions share one rail and one link. The Wi-Fi owner
//! powers the chip; other functions (Bluetooth) say whether they want it and
//! stop their DMA when a power cycle starts.
//!
//! A cycle: the owner bumps `generation` and wakes everyone; each other
//! function sees the new generation, stops its DMA and calls `quiesced`. The
//! owner waits for that (bounded), powers off, and later powers on, restores
//! both functions, starts Wi-Fi's firmware and publishes `powered`; the others
//! wait in `wait_powered` and then restart their firmware.
use core::sync::atomic::{AtomicU32, Ordering};
use dross_rt::sys;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Function {
    Bluetooth,
}
impl Function {
    const fn bit(self) -> u32 {
        match self {
            Self::Bluetooth => 1,
        }
    }
}

pub struct ChipPower {
    wanted: AtomicU32,
    /// Bumped by the owner when a power cycle starts.
    generation: AtomicU32,
    /// Per function: the last generation it stopped for.
    quiesced: AtomicU32,
    /// The generation whose power-on has finished, or 0 while off.
    powered: AtomicU32,
}

// The Bluetooth thread (m2/bluetooth) uses the function side.
#[allow(dead_code)]
impl ChipPower {
    pub const fn new() -> Self {
        Self { wanted: AtomicU32::new(0), generation: AtomicU32::new(1), quiesced: AtomicU32::new(0), powered: AtomicU32::new(1) }
    }
    pub fn set_wanted(&self, function: Function, on: bool) {
        if on {
            self.wanted.fetch_or(function.bit(), Ordering::AcqRel);
        } else {
            self.wanted.fetch_and(!function.bit(), Ordering::AcqRel);
        }
        let _ = sys::unpark(&self.generation, u64::MAX);
    }
    pub fn wanted(&self, function: Function) -> bool {
        self.wanted.load(Ordering::Acquire) & function.bit() != 0
    }
    pub fn generation(&self) -> u32 {
        self.generation.load(Ordering::Acquire)
    }
    /// A function has stopped its DMA for `generation`.
    pub fn quiesced(&self, _function: Function, generation: u32) {
        self.quiesced.store(generation, Ordering::Release);
        let _ = sys::unpark(&self.quiesced, u64::MAX);
    }
    /// Park until the chip is powered for a generation at least `generation`, or `deadline`.
    pub fn wait_powered(&self, generation: u32, deadline: u64) -> bool {
        loop {
            let powered = self.powered.load(Ordering::Acquire);
            if powered >= generation {
                return true;
            }
            if sys::clock() >= deadline {
                return false;
            }
            let _ = sys::park(&self.powered, powered, deadline);
        }
    }

    // The owner's side.
    /// Start a power cycle and wait (bounded) for the other functions that are
    /// running to stop. Returns the new generation.
    pub fn begin_cycle(&self, running: bool, deadline: u64) -> u32 {
        self.powered.store(0, Ordering::Release);
        let generation = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = sys::unpark(&self.generation, u64::MAX);
        while running && self.quiesced.load(Ordering::Acquire) != generation && sys::clock() < deadline {
            let seen = self.quiesced.load(Ordering::Acquire);
            let _ = sys::park(&self.quiesced, seen, deadline.min(sys::clock() + 10_000_000));
        }
        generation
    }
    pub fn powered(&self, generation: u32) {
        self.powered.store(generation, Ordering::Release);
        let _ = sys::unpark(&self.powered, u64::MAX);
    }
}

impl Default for ChipPower {
    fn default() -> Self {
        Self::new()
    }
}
