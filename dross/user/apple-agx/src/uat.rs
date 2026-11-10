// SPDX-License-Identifier: GPL-2.0-or-later
//! T8112/G14G encodings from Asahi Linux Contributors' m1n1 hw/uat.py at cf37927d
//! and Aurora asahi/pgtable.rs at fc0a0695. Source hashes and limits are in README.md.
use crate::Error;

pub const PAGE_BITS: u32 = 14;
pub const PAGE_SIZE: u64 = 1 << PAGE_BITS;
pub const CONTEXTS: u8 = 64;
pub const CONTEXT_BYTES: usize = 16;
pub const CONTEXT_TABLE_BYTES: usize = CONTEXTS as usize * CONTEXT_BYTES;
pub const TABLE_ENTRIES: usize = 2048;
pub const VA_BITS: u32 = 40;
pub const VA_MASK: u64 = (1 << VA_BITS) - 1;
pub const HALF_SIZE: u64 = 1 << (VA_BITS - 1);
const PHYS_LIMIT: u64 = 1 << 48;
const PHYS_MASK: u64 = (PHYS_LIMIT - 1) & !(PAGE_SIZE - 1);

/// A raw 40-bit VA or its canonical sign extension; arbitrary high-bit aliases are rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuVa(u64);
impl GpuVa {
    pub fn new(address: u64) -> Result<Self, Error> {
        let raw = address & VA_MASK;
        let canonical = if raw & HALF_SIZE != 0 {
            raw | !VA_MASK
        } else {
            raw
        };
        if address != raw && address != canonical {
            return Err(Error::Address);
        }
        Ok(Self(raw))
    }
    pub const fn raw(self) -> u64 {
        self.0
    }
    pub const fn canonical(self) -> u64 {
        if self.0 & HALF_SIZE != 0 {
            self.0 | !VA_MASK
        } else {
            self.0
        }
    }
    /// TTBR half, eight-entry L1, 2048-entry L2, 2048-entry L3.
    pub const fn indices(self) -> [usize; 4] {
        [
            (self.0 >> 39) as usize,
            ((self.0 >> 36) & 7) as usize,
            ((self.0 >> 25) & 2047) as usize,
            ((self.0 >> 14) & 2047) as usize,
        ]
    }
}

/// A representable TTBAT slot number. It does not reserve a slot or grant application ownership.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContextId(u8);
impl ContextId {
    pub fn new(slot: u8) -> Result<Self, Error> {
        if slot < CONTEXTS {
            Ok(Self(slot))
        } else {
            Err(Error::Context)
        }
    }
    pub const fn number(self) -> u8 {
        self.0
    }
    pub const fn root_offset(self, upper: bool) -> usize {
        self.0 as usize * CONTEXT_BYTES + if upper { 8 } else { 0 }
    }
}

fn physical_page(address: u64) -> Result<u64, Error> {
    if address >= PHYS_LIMIT {
        return Err(Error::Address);
    }
    if address & (PAGE_SIZE - 1) != 0 {
        return Err(Error::Alignment);
    }
    Ok(address)
}

/// A firmware-selected context root. Publication needs the external firmware handoff protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Root(u64);
impl Root {
    pub fn new(physical: u64, context: ContextId) -> Result<Self, Error> {
        let physical = physical_page(physical)?;
        if physical == 0 {
            return Err(Error::ZeroTable);
        }
        Ok(Self(physical | ((context.0 as u64) << 48) | 1))
    }
    pub const fn invalid() -> Self {
        Self(0)
    }
    pub const fn bits(self) -> u64 {
        self.0
    }
    pub const fn physical(self) -> u64 {
        self.0 & PHYS_MASK
    }
}

/// A next-level table descriptor, not a block mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Table(u64);
impl Table {
    pub fn new(physical: u64) -> Result<Self, Error> {
        let physical = physical_page(physical)?;
        if physical == 0 {
            return Err(Error::ZeroTable);
        }
        Ok(Self(physical | 3))
    }
    pub const fn bits(self) -> u64 {
        self.0
    }
}

/// Attribute indices used by the pinned G14 implementations, not CPU mapping attributes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum MemoryAttr {
    Cached = 0,
    Device = 1,
    Shared = 2,
}

/// Host-owned leaf permissions. PXN/UXN are Apple access selectors here, not ordinary execute controls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protection {
    FirmwareRead,
    FirmwareReadWrite,
    FirmwareReadWriteGpuRead,
    FirmwareGpuReadWrite,
    GpuRead,
    GpuWrite,
    GpuReadWrite,
}
impl Protection {
    /// (AP, UXN, PXN), matching m1n1 access_fw/access_gpu and Aurora's Prot constants.
    pub const fn fields(self) -> (u8, bool, bool) {
        match self {
            Self::FirmwareRead => (1, false, false),
            Self::FirmwareReadWrite => (1, true, false),
            Self::FirmwareReadWriteGpuRead => (1, true, true),
            Self::FirmwareGpuReadWrite => (0, true, true),
            Self::GpuRead => (2, false, false),
            Self::GpuWrite => (2, false, true),
            Self::GpuReadWrite => (2, true, false),
        }
    }
    pub const fn gpu_access(self) -> (bool, bool) {
        match self {
            Self::FirmwareRead | Self::FirmwareReadWrite => (false, false),
            Self::FirmwareReadWriteGpuRead | Self::GpuRead => (true, false),
            Self::GpuWrite => (false, true),
            Self::FirmwareGpuReadWrite | Self::GpuReadWrite => (true, true),
        }
    }
    pub const fn firmware_access(self) -> (bool, bool) {
        match self {
            Self::FirmwareRead => (true, false),
            Self::FirmwareReadWrite
            | Self::FirmwareReadWriteGpuRead
            | Self::FirmwareGpuReadWrite => (true, true),
            Self::GpuRead | Self::GpuWrite | Self::GpuReadWrite => (false, false),
        }
    }
}

/// One 16 KiB leaf. Encoding does not validate RAM ownership or pin its backing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Leaf(u64);
impl Leaf {
    pub fn new(
        physical: u64,
        protection: Protection,
        attr: MemoryAttr,
        non_global: bool,
    ) -> Result<Self, Error> {
        let physical = physical_page(physical)?;
        let (ap, uxn, pxn) = protection.fields();
        Ok(Self(
            physical
                | (1 << 55)
                | ((uxn as u64) << 54)
                | ((pxn as u64) << 53)
                | ((non_global as u64) << 11)
                | (1 << 10)
                | ((ap as u64) << 6)
                | ((attr as u64) << 2)
                | 3,
        ))
    }
    pub const fn bits(self) -> u64 {
        self.0
    }
    pub const fn physical(self) -> u64 {
        self.0 & PHYS_MASK
    }
}

/// Complete pages inside one TTBR half. The exclusive raw end can be 2^40 without u64 wrap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageRange {
    start: GpuVa,
    size: u64,
}
impl PageRange {
    pub fn new(start: GpuVa, size: u64) -> Result<Self, Error> {
        if size == 0 {
            return Err(Error::EmptyRange);
        }
        if (start.raw() | size) & (PAGE_SIZE - 1) != 0 {
            return Err(Error::Alignment);
        }
        let end = start.raw().checked_add(size).ok_or(Error::Address)?;
        if end > 1 << VA_BITS {
            return Err(Error::Address);
        }
        if (start.raw() / HALF_SIZE) != ((end - 1) / HALF_SIZE) {
            return Err(Error::CrossHalf);
        }
        Ok(Self { start, size })
    }
    pub const fn start(self) -> GpuVa {
        self.start
    }
    pub const fn size(self) -> u64 {
        self.size
    }
    pub const fn pages(self) -> u64 {
        self.size / PAGE_SIZE
    }
    pub const fn end_raw(self) -> u64 {
        self.start.raw() + self.size
    }
}
