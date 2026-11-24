// SPDX-License-Identifier: GPL-2.0-only
//! Powered, exclusive GENI FIFO I2C and UART, and Synaptics RMI4 input foundations.
//! No function obtains a physical mapping, enables a rail, or loads firmware.
#![cfg_attr(not(test), no_std)]
pub mod bq27;
pub mod i2c;
pub mod rmi4;
pub mod uart;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Mapping,
    Unsupported,
    Busy,
    BadRequest,
    Malformed,
    Timeout,
    Poisoned,
    Nack,
    Arbitration,
    Bus,
    Incomplete,
    DeviceReset,
}
pub type Result<T> = core::result::Result<T, Error>;

pub trait Registers {
    fn read32(&self, offset: u32) -> Result<u32>;
    fn write32(&mut self, offset: u32, value: u32) -> Result<()>;
    fn now_us(&self) -> u64;
    fn pause(&mut self);
}

pub trait I2c {
    fn write(&mut self, address: u8, bytes: &[u8]) -> Result<()>;
    fn write_read(&mut self, address: u8, bytes: &[u8], response: &mut [u8]) -> Result<()>;
}
/// A borrowed bus, so one controller can serve a transport per phase.
impl<T: I2c + ?Sized> I2c for &mut T {
    fn write(&mut self, address: u8, bytes: &[u8]) -> Result<()> {
        (**self).write(address, bytes)
    }
    fn write_read(&mut self, address: u8, bytes: &[u8], response: &mut [u8]) -> Result<()> {
        (**self).write_read(address, bytes, response)
    }
}
#[cfg(test)]
mod tests;
