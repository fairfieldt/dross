//! Apple BCM4387 firmware/control preparation. This crate has no PCIe/DART
//! executor and cannot advertise an operational radio or authorize OETH.
#![no_std]
extern crate alloc;

pub mod control;
pub mod event;
pub mod firmware;
pub mod nvram;
pub mod msgbuf;
pub mod scan;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Truncated,
    Malformed,
    Unsupported,
    Busy,
    Stale,
    Limit,
    TimedOut,
    Uncertain,
    Firmware(i16),
}
pub type Result<T> = core::result::Result<T, Error>;
pub(crate) fn le16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(b[at..at + 2].try_into().unwrap())
}
pub(crate) fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}
pub(crate) fn be16(b: &[u8], at: usize) -> u16 {
    u16::from_be_bytes(b[at..at + 2].try_into().unwrap())
}
pub(crate) fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(b[at..at + 4].try_into().unwrap())
}

pub mod ram;
pub mod pcie;
pub mod pmk;
