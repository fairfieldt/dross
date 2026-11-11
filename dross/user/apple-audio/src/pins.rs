// SPDX-License-Identifier: GPL-2.0-only
//! GPIO bit definitions: Linux 6ba0637d drivers/pinctrl/pinctrl-apple-gpio.c.
use crate::Bus;
pub const BASE: u64 = 0x23c100000;
pub const SHUTDOWN_PIN: u16 = 88;
pub const OBSERVED_PINS: [u16; 5] = [113, 112, 54, 53, SHUTDOWN_PIN];

/// A fresh sole-PMGR-owner observation must precede physical bank reads.
/// Reject automatic gating as well as off/transition/reset/uncertain state;
/// a mapping by itself says nothing about a powered pin controller.
pub const fn stable_gpio_state(raw: u32, uncertain: bool) -> bool {
    !uncertain && raw & 255 == 255 && raw & ((1 << 31) | (1 << 28) | (1 << 11) | (1 << 10)) == 0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub raw: [u32; 5],
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Pinmux,
    ShutdownMode,
    ShutdownAsserted,
}
/// Unforgeability is supplied by the private owner/capsule boundary, not this
/// CPU-testable DTO. It is never accepted from an ordinary application.
#[derive(Clone, Copy, Debug)]
pub struct Ready {
    pub(crate) bus: Bus,
}
impl Snapshot {
    pub fn validate(self, bus: Bus) -> Result<Ready, Error> {
        let index = if bus == Bus::I2c1 { 0 } else { 2 };
        for value in &self.raw[index..index + 2] {
            if (value >> 5) & 3 != 1 || value & (1 << 9) == 0 {
                return Err(Error::Pinmux);
            }
        }
        let shutdown = self.raw[4];
        if (shutdown >> 5) & 3 != 0 || (shutdown >> 1) & 7 != 1 {
            return Err(Error::ShutdownMode);
        }
        if shutdown & 1 == 0 {
            return Err(Error::ShutdownAsserted);
        }
        Ok(Ready { bus })
    }
}
