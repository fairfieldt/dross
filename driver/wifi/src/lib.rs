// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2018-2019 Realtek Corporation
// Copyright(c) 2026 Tom Fairfield
//! RTL8822CE native register/firmware transport, passive radio, and station
//! protocol helpers. See PROVENANCE.md for upstream source and hardware evidence.
#![no_std]
extern crate alloc;

pub mod coex;
pub mod control;
pub mod credentials;
pub mod efuse;
pub mod ethernet_diag;
pub mod firmware;
pub mod h2c;
pub mod power;
pub mod pm;
#[cfg(test)]
mod proof_fixture;
pub mod radio;
pub mod rfk;
#[cfg(any(not(target_os = "none"), feature = "native"))]
pub mod rsn;
pub mod rx;
pub mod station;
pub mod tx;
pub mod txpower;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    DeviceGone,
    InvalidConfiguration,
    HardwareInit(i32),
    Busy,
    InvalidFrame,
    Timeout { register: u16, mask: u32, expected: u32, actual: u32 },
    Deadline,
    Truncated,
    InvalidEfuse,
    InvalidFirmware,
    InvalidSignature(u16),
    InvalidAddress(u32),
    Checksum,
    Replay,
}

pub type Result<T> = core::result::Result<T, Error>;

/// Registers are little endian, uncached MMIO. `delay_us` must advance time;
/// callers also enforce a total deadline, including on an unresponsive chip.
pub trait Io {
    fn read8(&self, register: u16) -> u8;
    fn read16(&self, register: u16) -> u16;
    fn read32(&self, register: u16) -> u32;
    fn write8(&mut self, register: u16, value: u8);
    fn write16(&mut self, register: u16, value: u16);
    fn write32(&mut self, register: u16, value: u32);
    fn now_us(&self) -> u64;
    fn delay_us(&mut self, us: u32);
    /// Bring-up progress for an implementation that has a diagnostic log.
    fn stage(&mut self, _stage: u32) {}

    fn update8(&mut self, register: u16, mask: u8, value: u8) {
        let old = self.read8(register);
        self.write8(register, (old & !mask) | (value & mask));
    }
    fn update32(&mut self, register: u16, mask: u32, value: u32) {
        let old = self.read32(register);
        self.write32(register, (old & !mask) | (value & mask));
    }
}

pub(crate) fn poll8(
    io: &mut impl Io,
    register: u16,
    mask: u8,
    expected: u8,
    timeout_us: u64,
    deadline: u64,
) -> Result<()> {
    let end = io.now_us().saturating_add(timeout_us).min(deadline);
    loop {
        let actual = io.read8(register);
        if actual & mask == expected & mask {
            return Ok(());
        }
        if io.now_us() >= end {
            return Err(Error::Timeout {
                register,
                mask: mask as u32,
                expected: expected as u32,
                actual: actual as u32,
            });
        }
        io.delay_us(50);
    }
}

pub(crate) fn poll32(
    io: &mut impl Io,
    register: u16,
    mask: u32,
    expected: u32,
    timeout_us: u64,
    deadline: u64,
) -> Result<()> {
    let end = io.now_us().saturating_add(timeout_us).min(deadline);
    loop {
        let actual = io.read32(register);
        if actual == u32::MAX {
            return Err(Error::DeviceGone);
        }
        if actual & mask == expected & mask {
            return Ok(());
        }
        if io.now_us() >= end {
            return Err(Error::Timeout { register, mask, expected, actual });
        }
        io.delay_us(10);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    pub sys_cfg: u32,
    pub cut: u8,
    pub vendor: u8,
    pub test_chip: bool,
    pub control: u8,
    pub firmware_control: u16,
    pub mac: [u8; 6],
}

/// Stable identification registers only: no interrupt status, DMA or RF reads.
pub fn identify(io: &impl Io) -> Result<Identity> {
    let sys_cfg = io.read32(0x00f0);
    if sys_cfg == u32::MAX {
        return Err(Error::DeviceGone);
    }
    let mut mac = [0; 6];
    for (i, byte) in mac.iter_mut().enumerate() {
        *byte = io.read8(0x0610 + i as u16);
    }
    Ok(Identity {
        sys_cfg,
        cut: ((sys_cfg >> 12) & 0xf) as u8,
        vendor: ((sys_cfg >> 16) & 0xf) as u8,
        test_chip: sys_cfg & (1 << 23) != 0,
        control: io.read8(0x0100),
        firmware_control: io.read16(0x0080),
        mac,
    })
}

#[cfg(test)]
extern crate std;
#[cfg(test)]
pub(crate) mod test_io {
    use super::Io;
    use std::{cell::Cell, collections::BTreeMap, vec::Vec};
    #[derive(Default)]
    pub struct Mock {
        pub registers: BTreeMap<u16, u8>,
        pub writes: Vec<(u16, u32, u8)>,
        pub time: Cell<u64>,
        pub power: bool,
        pub llt_ready: bool,
        pub txagc_report: bool,
        pub stuck: bool,
        pub efuse: Vec<u8>,
    }
    impl Io for Mock {
        fn read8(&self, r: u16) -> u8 {
            if self.txagc_report {
                if (0x3a00..=0x3a3f).contains(&r) {
                    return 0;
                }
                if r == 0x2de8 {
                    let selector = self.read32(0x1c7c);
                    if selector & (1 << 23) != 0 && !self.stuck {
                        let rate = ((selector >> 24) & 0x7f) as u16;
                        return self.registers.get(&(0x3a00 + rate)).copied().unwrap_or(0) & 0x7f;
                    }
                    return 0;
                }
            }
            if self.power && r == 6 {
                return 2;
            }
            let v = *self.registers.get(&r).unwrap_or(&0);
            if self.power && r == 5 && !self.stuck {
                v & !3
            } else {
                v
            }
        }
        fn read16(&self, r: u16) -> u16 {
            self.read8(r) as u16 | (self.read8(r + 1) as u16) << 8
        }
        fn read32(&self, r: u16) -> u32 {
            if self.llt_ready && r == 0x208 {
                return (0..4).fold(0, |v, i| v | (self.read8(r + i) as u32) << (8 * i)) & !1;
            }
            if r == 0x30 && !self.efuse.is_empty() && !self.stuck {
                let raw = (0..4).fold(0, |v, i| v | (self.read8(r + i) as u32) << (8 * i));
                return (raw & !0xff) | self.efuse[((raw >> 8) & 0x3ff) as usize] as u32 | (1 << 31);
            }
            (0..4).fold(0, |v, i| v | (self.read8(r + i) as u32) << (8 * i))
        }
        fn write8(&mut self, r: u16, v: u8) {
            self.registers.insert(r, v);
            self.writes.push((r, v as u32, 1));
        }
        fn write16(&mut self, r: u16, v: u16) {
            for (i, b) in v.to_le_bytes().iter().enumerate() {
                self.registers.insert(r + i as u16, *b);
            }
            self.writes.push((r, v as u32, 2));
        }
        fn write32(&mut self, r: u16, v: u32) {
            for (i, b) in v.to_le_bytes().iter().enumerate() {
                self.registers.insert(r + i as u16, *b);
            }
            self.writes.push((r, v, 4));
        }
        fn now_us(&self) -> u64 {
            self.time.get()
        }
        fn delay_us(&mut self, us: u32) {
            self.time.set(self.time.get() + us as u64);
        }
    }
}
