// SPDX-License-Identifier: GPL-2.0-or-later
//! BCM4387 Bluetooth over PCIe, as fitted to Apple silicon Macs: firmware
//! boot, the "converged IPC" rings and HCI packets over them. It follows
//! Linux's `drivers/bluetooth/hci_bcm4377.c` (v6.12) step by step. Completion
//! rings are polled; no interrupt is used.
#![no_std]
extern crate alloc;

pub mod otp;
pub mod owner;
pub mod transport;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// A step did not finish in time.
    TimedOut(&'static str),
    /// The chip was not in the state a step requires (register value).
    State(&'static str, u32),
    /// The firmware reported an RTI error state.
    Rti(u32),
    /// The OTP has no usable stepping/vendor record.
    Otp,
    /// DMA region or ring capacity exhausted, or a packet too large.
    Limit,
    /// The controller answered an HCI command with this status.
    Hci(u16, u8),
    Malformed,
}
pub type Result<T> = core::result::Result<T, Error>;
