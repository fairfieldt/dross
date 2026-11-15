// SPDX-License-Identifier: GPL-2.0-or-later
//! Internal T8112 DCP codecs. Pure data: the caller supplies mailbox words and
//! shared-memory access; nothing here maps memory or touches hardware.
#![no_std]
#![forbid(unsafe_code)]
pub mod brightness;
pub mod call;
pub mod dict;
pub mod iomfb;
pub mod scanout;
pub mod timing;

/// Memory the coprocessor also reads and writes. Offsets are bytes from the
/// start of the shared buffer. `fence` must order all earlier accesses before
/// later ones, as seen by the device.
pub trait Shared {
    fn len(&self) -> usize;
    fn read(&self, offset: usize, out: &mut [u8]);
    fn write(&mut self, offset: usize, data: &[u8]);
    fn fence(&mut self) {}
}
impl Shared for [u8] {
    fn len(&self) -> usize {
        <[u8]>::len(self)
    }
    fn read(&self, offset: usize, out: &mut [u8]) {
        out.copy_from_slice(&self[offset..offset + out.len()]);
    }
    fn write(&mut self, offset: usize, data: &[u8]) {
        self[offset..offset + data.len()].copy_from_slice(data);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Missing,
    Duplicate,
    Format,
    Unsupported,
    Bounds,
}

/// Raw DT properties, retained verbatim for later topology review. These bytes
/// are not device authority, resolved resources, or proof that firmware is idle.
#[derive(Debug)]
pub struct Inventory<'a> {
    pub firmware: &'a [u8],
    pub compatibility: &'a [u8],
    pub reg: Option<&'a [u8]>,
    pub mailboxes: Option<&'a [u8]>,
    pub iommus: Option<&'a [u8]>,
    pub memory_regions: Option<&'a [u8]>,
}

/// Only exact T8112 internal DCP properties. dcpext and generic-only matches
/// are deliberately excluded. Duplicate relevant properties fail closed.
pub fn inventory<'a>(
    properties: impl IntoIterator<Item = (&'a str, &'a [u8])>,
) -> Result<Inventory<'a>, Error> {
    let mut slots = [None; 7];
    for (name, value) in properties {
        let index = match name {
            "compatible" => 0,
            "apple,firmware-version" => 1,
            "apple,firmware-compat" => 2,
            "reg" => 3,
            "mboxes" => 4,
            "iommus" => 5,
            "memory-region" => 6,
            _ => continue,
        };
        if slots[index].replace(value).is_some() {
            return Err(Error::Duplicate);
        }
    }
    let compatible = slots[0].ok_or(Error::Missing)?;
    if compatible.last() != Some(&0) {
        return Err(Error::Format);
    }
    let mut internal = false;
    for name in compatible[..compatible.len() - 1].split(|&b| b == 0) {
        if name.is_empty() {
            return Err(Error::Format);
        }
        if name == b"apple,t8112-dcp" {
            internal = true;
        }
        if name.ends_with(b"-dcpext") {
            return Err(Error::Unsupported);
        }
    }
    if !internal {
        return Err(Error::Unsupported);
    }
    let firmware = slots[1].ok_or(Error::Missing)?;
    let compatibility = slots[2].ok_or(Error::Missing)?;
    version(firmware)?;
    version(compatibility)?;
    Ok(Inventory {
        firmware,
        compatibility,
        reg: slots[3],
        mailboxes: slots[4],
        iommus: slots[5],
        memory_regions: slots[6],
    })
}

/// DT cells are big endian; do not truncate build/release suffixes into 13.5.0.
pub fn version(bytes: &[u8]) -> Result<[u32; 3], Error> {
    if bytes.len() != 12 {
        return Err(Error::Format);
    }
    Ok(core::array::from_fn(|i| {
        u32::from_be_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap())
    }))
}

impl Inventory<'_> {
    /// Codec profile only, never an operational readiness check. This is more
    /// restrictive than Aurora's compat-only 13.5 branch (see OWNERSHIP.md).
    pub fn require_13_5(&self) -> Result<(), Error> {
        if version(self.firmware)? != [13, 5, 0]
            || !matches!(version(self.compatibility)?, [13, 3, 0] | [13, 5, 0])
        {
            return Err(Error::Unsupported);
        }
        Ok(())
    }
}
