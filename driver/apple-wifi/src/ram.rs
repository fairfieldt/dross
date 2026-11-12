// SPDX-License-Identifier: GPL-2.0-or-later
//! BCM4387C2 CR4 RAM arithmetic and an inert discovery description.
//!
//! This module neither performs IO nor creates hardware authority. Inputs are
//! observations (or CPU models), not proof of a passive CPU or retained ownership.
//! See RAM.md for pinned source, prerequisites and physical qualification gaps.
use crate::{Error, Result, le32};

pub const RAM_BASE: u32 = 0x740000;
pub const CORE_BASE: u32 = 0x18030000;
pub const MAX_BANKS: usize = 30;
pub const MAX_CAPACITY: u32 = 4 * 1024 * 1024;

/// The single supported captured identity. No CM3/CA7/SYSMEM fallback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    pub chip_raw: u32,
    pub manufacturer: u16,
    pub core_id: u16,
    pub core_revision: u8,
    pub core_base: u32,
}
impl Identity {
    fn check(self) -> Result<()> {
        if self
            != (Self {
                chip_raw: 0x10074387,
                manufacturer: 0x4bf,
                core_id: 0x83e,
                core_revision: 18,
                core_base: CORE_BASE,
            })
        {
            return Err(Error::Unsupported);
        }
        Ok(())
    }
}

/// Half-open backplane aperture, not an installed-RAM size claim.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Extent {
    pub base: u32,
    pub bytes: u32,
}
impl Extent {
    pub fn end(self) -> Result<u32> {
        if self.bytes == 0 {
            return Err(Error::Malformed);
        }
        self.base.checked_add(self.bytes).ok_or(Error::Limit)
    }
}

pub fn bank_count(cap: u32) -> usize {
    ((cap & 0xf) + ((cap >> 4) & 0xf)) as usize
}
/// brcmf_chip_tcm_ramsize: bit9 chooses 1KiB rather than 8KiB units.
pub fn bank_bytes(info: u32) -> u32 {
    ((info & 0x7f) + 1) * if info & 0x200 != 0 { 1024 } else { 8192 }
}

/// Arithmetic result only; deliberately has no conversion into native authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geometry {
    ram: Extent,
}
impl Geometry {
    /// All selected bank words must be present in selector order. The caller's
    /// apertures must cover the complete interval; gaps/overlaps are refused.
    /// EROM apertures constrain decoding but never substitute for bank reads.
    pub fn decode(identity: Identity, cap: u32, banks: &[u32], apertures: &[Extent]) -> Result<Self> {
        identity.check()?;
        let count = bank_count(cap);
        if count == 0 || banks.len() != count {
            return Err(Error::Malformed);
        }
        let mut bytes = 0u32;
        for &bank in banks {
            bytes = bytes.checked_add(bank_bytes(bank)).ok_or(Error::Limit)?;
        }
        if bytes > MAX_CAPACITY {
            return Err(Error::Limit);
        }
        let ram = Extent { base: RAM_BASE, bytes };
        let end = ram.end()?;
        let mut covered = RAM_BASE;
        let mut previous_end = None;
        for &a in apertures {
            let ae = a.end()?;
            if previous_end.is_some_and(|p| a.base < p) {
                return Err(Error::Malformed);
            }
            previous_end = Some(ae);
            if ae <= covered || a.base >= end {
                continue;
            }
            if a.base > covered {
                return Err(Error::Unsupported);
            }
            covered = ae.min(end);
        }
        if covered != end {
            return Err(Error::Unsupported);
        }
        Ok(Self { ram })
    }
    pub fn extent(self) -> Extent {
        self.ram
    }

    /// Bounds for the selected unsigned Apple image, already-packed NVRAM,
    /// and mandatory seed rTLV reservation. Does not serialize/upload anything.
    /// RAM overrides are refused. External signatures are outside this API;
    /// this result does not validate a signed image or authorize startup.
    pub fn placement(self, firmware: &[u8], packed_nvram: &[u8]) -> Result<Placement> {
        if firmware.len() < 0x74 {
            return Err(Error::Truncated);
        }
        if le32(firmware, 0x6c) == 0x534d4152 {
            return Err(Error::Unsupported);
        }
        let n = packed_nvram.len();
        if n < 8 || n % 4 != 0 {
            return Err(Error::Malformed);
        }
        let words = (n - 4) / 4;
        if words > 0xffff {
            return Err(Error::Limit);
        }
        let token = le32(packed_nvram, n - 4);
        if token != (((!(words as u32)) << 16) | words as u32) || packed_nvram[n - 5] != 0 {
            return Err(Error::Malformed);
        }
        let fw_bytes = u32::try_from(firmware.len()).map_err(|_| Error::Limit)?;
        let nv_bytes = u32::try_from(n).map_err(|_| Error::Limit)?;
        let firmware = Extent { base: self.ram.base, bytes: fw_bytes };
        let end = self.ram.end()?;
        let nv_base = end.checked_sub(nv_bytes).ok_or(Error::Limit)?;
        let seed_base = nv_base.checked_sub(0x108).ok_or(Error::Limit)?;
        // Exact brcmf_alloc_rtlv lower bound, even without a signature.
        let heap_end = firmware
            .end()?
            .checked_add(0x1000 + 3)
            .map(|x| x & !3)
            .and_then(|x| x.checked_add(0x10000))
            .ok_or(Error::Limit)?;
        if seed_base < heap_end {
            return Err(Error::Limit);
        }
        Ok(Placement {
            firmware,
            nvram: Extent { base: nv_base, bytes: nv_bytes },
            seed_rtlv: Extent { base: seed_base, bytes: 0x108 },
            shared_word: end - 4,
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    pub firmware: Extent,
    pub nvram: Extent,
    pub seed_rtlv: Extent,
    /// Initially the packed-NVRAM token; later firmware's shared pointer slot.
    pub shared_word: u32,
}

/// These are descriptions only, never callable hardware operations. Every access
/// needs the trusted owner's retained resources and original cold deadline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    /// Source enumeration first calls set_passive (CR4 halt/reset and D11
    /// disable). This module cannot establish or consume proof of that state.
    RequireQualifiedPassiveOwner,
    ReadCapability {
        address: u32,
    },
    WriteBankSelector {
        address: u32,
        value: u32,
    },
    ReadBankInfo {
        address: u32,
    },
}

/// Finite modeled trace. No bool can discharge the prerequisite. There is no
/// native implementation or hardware-proof return type. Deadline expiry or
/// clock regression permanently ends the description; no cleanup IO is added.
#[derive(Debug)]
pub struct DiscoveryPlan {
    deadline: u64,
    last: u64,
    step: usize,
    banks: usize,
    failed: bool,
}
impl DiscoveryPlan {
    /// `cap` is an offline observation: the trace includes its required read.
    /// A future trusted executor must compare it before any bank selector write.
    pub fn modeled(identity: Identity, cap: u32, original_deadline: u64, now: u64) -> Result<Self> {
        identity.check()?;
        let banks = bank_count(cap);
        if banks == 0 {
            return Err(Error::Malformed);
        }
        if original_deadline == u64::MAX || now >= original_deadline {
            return Err(Error::TimedOut);
        }
        Ok(Self { deadline: original_deadline, last: now, step: 0, banks, failed: false })
    }
    pub fn next(&mut self, now: u64) -> Result<Option<Operation>> {
        if self.failed {
            return Err(Error::Stale);
        }
        if now < self.last || now >= self.deadline {
            self.failed = true;
            return Err(Error::TimedOut);
        }
        self.last = now;
        let op = match self.step {
            0 => Operation::RequireQualifiedPassiveOwner,
            1 => Operation::ReadCapability { address: CORE_BASE + 4 },
            n if n < 2 + 2 * self.banks => {
                let index = (n - 2) / 2;
                if n % 2 == 0 {
                    Operation::WriteBankSelector { address: CORE_BASE + 0x40, value: index as u32 }
                } else {
                    Operation::ReadBankInfo { address: CORE_BASE + 0x44 }
                }
            }
            _ => return Ok(None),
        };
        self.step += 1;
        Ok(Some(op))
    }
}

#[cfg(test)]
mod tests;
