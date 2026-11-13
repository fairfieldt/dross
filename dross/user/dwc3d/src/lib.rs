//! USB device mode on the OnePlus 6: a DWC_usb3 at high speed, presenting a CDC-ACM console that carries the kernel log, or
//! CDC-ECM to netd over OETH. The phone has no serial port, so this is its development link. See README.md.
//!
//! The core is host-tested against the fake in `tests/`: `controller` drives the registers and event buffer, `gadget`
//! answers EP0 and enumeration, `ecm` moves bulk data, `console` and `oeth` are the front ends. `qcom` sets up the wrapper
//! and PHY after the kernel's power profile.
#![cfg_attr(not(test), no_std)]
extern crate alloc;

pub mod console;
pub mod controller;
pub mod descriptors;
pub mod ecm;
pub mod gadget;
pub mod layout;
#[cfg(feature = "native")]
pub mod native;
pub mod oeth;
pub mod qcom;
pub mod regs;
pub mod trb;

/// A block of registers, with the clock that bounds every wait on them. Offsets are from the block's base.
pub trait Bus {
    fn read(&mut self, offset: u32) -> u32;
    fn write(&mut self, offset: u32, value: u32);
    fn now_us(&mut self) -> u64;
    fn delay_us(&mut self, us: u32);

    /// Polls until `done` accepts the register, up to `timeout_us`. False if it never did.
    fn poll(&mut self, offset: u32, timeout_us: u64, done: impl Fn(u32) -> bool) -> bool {
        let start = self.now_us();
        loop {
            if done(self.read(offset)) {
                return true;
            }
            if self.now_us().saturating_sub(start) >= timeout_us {
                return false;
            }
        }
    }
    fn update(&mut self, offset: u32, clear: u32, set: u32) {
        let value = self.read(offset);
        self.write(offset, value & !clear | set);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// GSNPSID isn't a core this knows, or the core has too few endpoints.
    Identity(u32),
    SoftReset,
    /// The controller didn't start after Run/Stop was set.
    Run,
    /// An endpoint command never finished.
    CommandTimeout {
        ep: u8,
        command: u32,
    },
    /// An endpoint command finished with an error status.
    Command {
        ep: u8,
        command: u32,
        status: u32,
    },
    /// GEVNTCOUNT read as something the event buffer can't hold.
    EventCount(u32),
    /// The controller lost events, so what the driver knows of the host is stale.
    EventOverflow,
    /// A power domain, clock, rail or PHY PLL didn't come up, or the platform can't provide it yet.
    Power(&'static str),
    /// netd closed its end of the channel.
    ChannelClosed,
    /// netd sent something other than a frame.
    BadPacket,
}

impl Error {
    /// Restarting the controller can get past this; the others mean there is nothing to serve.
    pub fn is_recoverable(self) -> bool {
        !matches!(self, Error::ChannelClosed | Error::BadPacket | Error::Identity(_) | Error::Power(_))
    }
}
