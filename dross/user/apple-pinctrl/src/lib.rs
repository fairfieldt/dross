// SPDX-License-Identifier: GPL-2.0-only
//! One trusted J413 AP GPIO166 reset owner. No generic GPIO or speaker API.
#![no_std]
extern crate alloc;
#[cfg(test)]
extern crate std;
pub mod client;
pub mod engine;
#[cfg(feature = "native")]
pub mod native;
pub mod service;
#[cfg(test)]
mod tests;
pub mod wire;

pub const BASE: u64 = 0x23c100000;
pub const VIEW_BYTES: u64 = 4096;
pub const PIN: u16 = 166;
pub const PIN_OFFSET: u64 = 4 * PIN as u64;
pub const PROFILE: &str = "j413-radio-reset166-v1";
pub const MAX_DEADLINE_NS: u64 = 2_000_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PowerProof {
    pub raw: u32,
    pub measured_ns: u64,
    pub uncertain: bool,
}
impl PowerProof {
    pub const fn active_stable(self) -> bool {
        !self.uncertain
            && self.raw & 255 == 255
            && self.raw & ((1 << 31) | (1 << 28) | (1 << 11) | (1 << 10)) == 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Observation {
    pub raw: u32,
    pub measured_ns: u64,
    pub reset_asserted: bool,
    pub owner_asserted: bool,
    pub uncertain: bool,
    pub power: PowerProof,
}
impl Observation {
    pub const fn bank_active_stable(self) -> bool {
        !self.uncertain && self.power.active_stable() && self.power.measured_ns <= self.measured_ns
    }
}

/// Active-low assertion is observed from the GPIO output configuration and
/// DATA latch, never PCIe PORT_PERST or a requested Boolean.
pub const fn reset_asserted(raw: u32) -> bool {
    (raw >> 5) & 3 == 0 && (raw >> 1) & 7 == 1 && raw & 1 == 0
}
pub const fn reset_deasserted(raw: u32) -> bool {
    (raw >> 5) & 3 == 0 && (raw >> 1) & 7 == 1 && raw & 1 == 1
}
