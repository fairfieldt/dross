// SPDX-License-Identifier: GPL-2.0-only
//! The OnePlus 6 and 6T touchscreen, a Synaptics S3706B on GENI I2C12 at 0x20, driven from userland.
//!
//! The kernel hands out only mechanism (qcom_touch_power.rs): power profile 4 (the QUP clocks and votes, then BOB and
//! LDO28, the sensor's AVDD), the serial engine's registers once that is held, its interrupt and the five TLMM pins
//! the sensor needs. Everything else is here: the pin sequence, the I2C engine, the RMI4 identity, the F12 discovery,
//! the F01 configuration and the reporting polls, and the frames written to the seat.
//!
//! The order follows the OnePlus R11 GPIO and Synaptics source, as the kernel's cold probe did on both phones
//! (driver/qcom-geni/COLD-PROBE.md): the sensor held in reset before its supplies come up, then VIO, a reset pulse,
//! the active pin state and 100 ms, then I2C. A restart (a new run after a stop or a crash) finds the supplies
//! already on and the pins as the last run left them; `pins::hold` takes VIO and reset low first, so every run
//! starts the sensor from the same reset.
#![cfg_attr(not(test), no_std)]
extern crate alloc;

pub mod pins;
pub mod seat;
pub mod sensor;

#[cfg(test)]
mod tests;
