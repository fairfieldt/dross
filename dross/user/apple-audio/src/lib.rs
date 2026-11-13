// SPDX-License-Identifier: GPL-2.0-only
//! J413 codec identification transport. No playback or speaker safety claim.
#![no_std]
pub mod codec;
pub mod controller;
#[path = "feedback/wire.rs"]
pub mod feedback;
pub mod i2c;
#[cfg(feature = "native")]
pub mod native;
pub mod nco;
pub mod pins;
pub mod periods;
pub mod jack;
pub mod probe;
pub mod speaker;
#[cfg(test)]
extern crate std;
#[cfg(test)]
mod tests;

pub const PROFILE: &str = "j413-sn012776-inventory-v1";
pub const REF_CLOCK_HZ: u32 = 24_000_000;
pub const BUS_CLOCK_HZ: u32 = 100_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bus {
    I2c1,
    I2c3,
}
impl Bus {
    pub const fn base(self) -> u64 {
        match self {
            Self::I2c1 => 0x235014000,
            Self::I2c3 => 0x23501c000,
        }
    }
    pub const fn addresses(self) -> [u8; 2] {
        match self {
            Self::I2c1 => [0x38, 0x39],
            Self::I2c3 => [0x3b, 0x3c],
        }
    }
    /// The CS42L84 headphone codec (16-bit register addresses) on I2C3.
    pub const JACK_CODEC: u8 = 0x4b;
    /// Addresses this bus may reach: its amplifiers, and on I2C3 the headphone codec.
    pub fn admits(self, address: u8) -> bool {
        self.addresses().contains(&address) || (self == Self::I2c3 && address == Self::JACK_CODEC)
    }
    pub const fn pins(self) -> [u16; 2] {
        match self {
            Self::I2c1 => [113, 112],
            Self::I2c3 => [54, 53],
        }
    }
}
