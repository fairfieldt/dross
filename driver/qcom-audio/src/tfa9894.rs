// SPDX-License-Identifier: GPL-2.0-only
//! The OnePlus 6T speaker amplifier: one NXP TFA9894 on GENI4 I2C at 0x34
//! (stock DTBO entry 21, tfa98xx@34, reset GPIO69). Transport as the stock
//! tfa98xx.c regmap: an 8-bit register and a 16-bit big-endian value. Only
//! the identity read so far; nothing here writes the amplifier.
//!
//! Reset (stock tfa98xx_ext_reset, reset-polarity HIGH by default): GPIO69
//! high 1 ms, then low; the amplifier runs with the pad low and is held in
//! reset with it high. The pad belongs to the kernel's owner, not this module.
use crate::Result;
use qcom_geni::I2c;
pub const ADDRESS: u8 = 0x34;
pub const RESET_GPIO: u32 = 69;
/// REVISIONNUMBER. The stock probe matches its low byte.
pub const REVISION: u8 = 0x03;
/// The low byte of REVISIONNUMBER on a TFA9894.
pub const FAMILY: u8 = 0x94;

/// The registers the identity probe may read.
pub fn probe_read_allowed(register: u8) -> bool {
    register == REVISION
}
/// REVISIONNUMBER, whole.
pub fn revision(bus: &mut impl I2c) -> Result<u16> {
    let mut value = [0; 2];
    bus.write_read(ADDRESS, &[REVISION], &mut value)?;
    Ok(u16::from_be_bytes(value))
}
/// Whether a REVISIONNUMBER value names a TFA9894, as the stock probe decides.
pub fn is_tfa9894(revision: u16) -> bool {
    revision as u8 == FAMILY
}
