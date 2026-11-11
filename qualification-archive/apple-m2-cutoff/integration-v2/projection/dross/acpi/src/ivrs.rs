//! AMD I/O Virtualization Reporting Structure. Layout follows AMD IOMMU specification section 5.2.
use crate::{Error, Sdt, u16_at, u32_at, u64_at};

pub struct Ivrs<'a> {
    pub info: u32,
    blocks: &'a [u8],
}

#[derive(Clone, Copy, Debug)]
pub struct Hardware<'a> {
    pub kind: u8,
    pub flags: u8,
    pub bdf: u16,
    pub capability: u16,
    pub base: u64,
    pub segment: u16,
    pub info: u16,
    entries: &'a [u8],
}

#[derive(Clone, Copy, Debug)]
pub enum Block<'a> {
    Hardware(Hardware<'a>),
    Memory {
        kind: u8,
        flags: u8,
        first: u16,
        aux: u16,
        base: u64,
        len: u64,
    },
    Other(u8),
}

#[derive(Clone, Copy, Debug)]
pub struct Device<'a> {
    pub kind: u8,
    pub bdf: u16,
    pub flags: u8,
    pub bytes: &'a [u8],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoutingError { Table(Error), Invalid, Unsupported }

/// Per-requester firmware policy. Aliased, ACPI-only and interrupt-source IDs
/// cannot receive independent PCI DMA domains.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DevicePolicy {
    pub covered: bool,
    pub flags: u8,
    pub shared: bool,
    pub special: bool,
}

impl DevicePolicy {
    pub fn attachable(self) -> bool {
        self.covered && !self.shared && !self.special && self.flags & 0x30 == 0
    }
    fn cover(&mut self, bdf: u16, first: u16, last: u16, flags: u8) {
        if first <= bdf && bdf <= last { self.covered = true; self.flags = flags; }
    }
    /// V=1/TV=0 blocks ordinary DMA. Preserve firmware interrupt/System
    /// Management flags as Linux set_dev_entry_from_acpi_range does. System
    /// Management requesters are never attachable; SysMgt=1 also needs IW for
    /// AMD erratum 63, independent of the normal blocked translation state.
    pub fn blocked_dte(self) -> [u64; 4] {
        let f = self.flags as u64;
        [1 | if f >> 4 & 3 == 1 { 1 << 62 } else { 0 },
         (f >> 4 & 3) << 40,
         (f & 7) << 56 | (f & 0xc0) << 56, 0]
    }
}

impl<'a> Ivrs<'a> {
    pub fn parse(table: &Sdt<'a>) -> Result<Self, Error> {
        if table.header.signature != *b"IVRS" {
            return Err(Error::BadSignature);
        }
        if !table.checksum_ok {
            return Err(Error::BadChecksum);
        }
        Ok(Self {
            info: u32_at(table.bytes, 36)?,
            blocks: table.bytes.get(48..).ok_or(Error::Truncated)?,
        })
    }

    pub fn blocks(&self) -> impl Iterator<Item = Result<Block<'a>, Error>> + 'a {
        let mut bytes = self.blocks;
        core::iter::from_fn(move || {
            if bytes.is_empty() {
                return None;
            }
            let parsed = (|| {
                let kind = bytes[0];
                let len = u16_at(bytes, 2)? as usize;
                if len < 6 {
                    return Err(Error::Truncated);
                }
                let b = bytes.get(..len).ok_or(Error::Truncated)?;
                let block = match kind {
                    0x10 | 0x11 | 0x40 => {
                        let header = if kind == 0x10 { 24 } else { 40 };
                        Block::Hardware(Hardware {
                            kind,
                            flags: b[1],
                            bdf: u16_at(b, 4)?,
                            capability: u16_at(b, 6)?,
                            base: u64_at(b, 8)?,
                            segment: u16_at(b, 16)?,
                            info: u16_at(b, 18)?,
                            entries: b.get(header..).ok_or(Error::Truncated)?,
                        })
                    }
                    0x20..=0x22 => Block::Memory {
                        kind,
                        flags: b[1],
                        first: u16_at(b, 4)?,
                        aux: u16_at(b, 6)?,
                        base: u64_at(b, 16)?,
                        len: u64_at(b, 24)?,
                    },
                    kind => Block::Other(kind),
                };
                bytes = &bytes[len..];
                Ok(block)
            })();
            if parsed.is_err() {
                bytes = &[];
            }
            Some(parsed)
        })
    }
}

impl<'a> Hardware<'a> {
    /// Allocation-free routing validation. Shared alias groups stay blocked
    /// until a group-aware domain API exists; unrelated PCI functions remain
    /// usable. Offsets and entry sizes come from the validated device iterator.
    pub fn device_policy(&self, bdf: u16) -> Result<DevicePolicy, RoutingError> {
        let mut policy = DevicePolicy::default();
        let mut range: Option<(u16, u8, Option<u16>)> = None;
        for entry in self.devices() {
            let e = entry.map_err(RoutingError::Table)?;
            if e.flags & 8 != 0 { return Err(RoutingError::Unsupported); }
            let alias = || u16::from_le_bytes([e.bytes[5], e.bytes[6]]);
            match e.kind {
                0 => {},
                1 => policy.cover(bdf, 0, u16::MAX, e.flags),
                2 => policy.cover(bdf, e.bdf, e.bdf, e.flags),
                3 | 0x43 | 0x47 => {
                    if range.is_some() { return Err(RoutingError::Invalid); }
                    if e.kind == 0x47 && e.bytes[4..8] != [0; 4] { return Err(RoutingError::Unsupported); }
                    range = Some((e.bdf, e.flags, if e.kind == 0x43 { Some(alias()) } else { None }));
                },
                4 => {
                    let (first, flags, alias) = range.take().ok_or(RoutingError::Invalid)?;
                    if first > e.bdf { return Err(RoutingError::Invalid); }
                    policy.cover(bdf, first, e.bdf, flags);
                    if let Some(alias) = alias {
                        policy.cover(bdf, alias, alias, flags);
                        policy.shared |= (first..=e.bdf).contains(&bdf) || bdf == alias;
                    }
                },
                0x42 => {
                    policy.cover(bdf, e.bdf, e.bdf, e.flags);
                    policy.cover(bdf, alias(), alias(), e.flags);
                    policy.shared |= bdf == e.bdf || bdf == alias();
                },
                0x46 => {
                    if e.bytes[4..8] != [0; 4] { return Err(RoutingError::Unsupported); }
                    policy.cover(bdf, e.bdf, e.bdf, e.flags);
                },
                0x48 => {
                    if !matches!(e.bytes[7], 1 | 2) { return Err(RoutingError::Unsupported); }
                    policy.cover(bdf, alias(), alias(), e.flags);
                    policy.special |= bdf == alias();
                },
                0xf0 => {
                    policy.cover(bdf, e.bdf, e.bdf, e.flags);
                    policy.special |= bdf == e.bdf;
                },
                _ => return Err(RoutingError::Unsupported),
            }
        }
        if range.is_some() { return Err(RoutingError::Invalid); }
        policy.special |= bdf == self.bdf;
        Ok(policy)
    }

    /// Whether a special-device entry names an IOAPIC behind this unit. Firmware lists it only where the
    /// unit remaps interrupts (Linux requires it before enabling remapping; QEMU emits it only with
    /// `intremap=on`).
    pub fn describes_ioapic(&self) -> bool {
        self.devices().flatten().any(|e| e.kind == 0x48 && e.bytes[7] == 1)
    }

    pub fn devices(&self) -> impl Iterator<Item = Result<Device<'a>, Error>> + 'a {
        let mut bytes = self.entries;
        core::iter::from_fn(move || {
            if bytes.is_empty() {
                return None;
            }
            let parsed = (|| {
                let kind = bytes[0];
                let len = if kind == 0xf0 {
                    22 + *bytes.get(21).ok_or(Error::Truncated)? as usize
                } else {
                    4usize << (kind >> 6)
                };
                let b = bytes.get(..len).ok_or(Error::Truncated)?;
                let out = Device {
                    kind,
                    bdf: u16_at(b, 1)?,
                    flags: b[3],
                    bytes: b,
                };
                bytes = &bytes[len..];
                Ok(out)
            })();
            if parsed.is_err() {
                bytes = &[];
            }
            Some(parsed)
        })
    }
}
