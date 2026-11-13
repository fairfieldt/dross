// SPDX-License-Identifier: GPL-2.0-or-later
//! Bounded BCM4387 AI/DMP inventory. No core/wrapper register is touched.
//! Source: fc0a0695 brcmfmac/chip.c and drivers/bcma/scan.{c,h}.
use alloc::vec::Vec;

pub const MAX_WORDS: usize = 1024; // The BCMA scanner's one4KiB EROM window.
pub const MAX_COMPONENTS: usize = 64; // Defensive bound, never chipid corecount.
pub const OTP_OFFSET: u32 = 0x113c;
pub const OTP_WORDS: usize = 0x170;
pub const BCM: u16 = 0x4bf;
pub const CHIPCOMMON: u16 = 0x800;
pub const GCI: u16 = 0x840;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Io,
    Limit,
    Truncated,
    Descriptor,
    Overflow,
    Missing,
    Ambiguous,
    Aperture,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error {
    pub kind: Kind,
    pub index: usize,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionKind {
    Slave,
    Bridge,
    SlaveWrapper,
    MasterWrapper,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SizeKind {
    Inline4K,
    Inline8K,
    Inline16K,
    Explicit,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub base: u64,
    pub bytes: u64,
    pub port: u8,
    pub kind: RegionKind,
    pub size_kind: SizeKind,
}
impl Region {
    fn end(self) -> Option<u128> {
        // A64 DMP regions can include the last u64 address. Their exclusive
        // end is then exactly2^64, not a wraparound or an invalid aperture.
        // Actual ticket40: results/apple-m2/20261110-preflight/wifi-otp/native-1/.
        let end = self.base as u128 + self.bytes as u128;
        (self.bytes != 0 && end <= 1u128 << 64).then_some(end)
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Component {
    pub cia: u32,
    pub cib: u32,
    pub source_index: usize,
    pub manufacturer: u16,
    pub id: u16,
    pub class: u8,
    pub revision: u8,
    pub master_ports: u8,
    pub slave_ports: u8,
    pub master_wrappers: u8,
    pub slave_wrappers: u8,
    pub regions: Vec<Region>,
}
impl Component {
    /// Match brcmfmac's first regular-slave4K/8K base selection. Other region
    /// sizes/types remain captured, but cannot silently become this core base.
    pub fn register_region(&self) -> Option<Region> {
        self.regions.iter().copied().find(|r| {
            r.kind == RegionKind::Slave
                && matches!(r.size_kind, SizeKind::Inline4K | SizeKind::Inline8K)
                && r.base != 0
        })
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Topology {
    pub components: Vec<Component>,
    pub words: usize,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OtpRegion {
    pub gci_base: u32,
    pub page: u32,
    pub offset: u16,
    pub words: usize,
}

struct Cursor<F> {
    read: F,
    index: usize,
    peek: Option<u32>,
}
impl<F: FnMut(usize) -> Result<u32, Kind>> Cursor<F> {
    fn error(&self, kind: Kind) -> Error {
        Error {
            kind,
            index: self.index,
        }
    }
    fn peek(&mut self) -> Result<u32, Error> {
        if self.index >= MAX_WORDS {
            return Err(self.error(Kind::Limit));
        }
        if let Some(value) = self.peek {
            return Ok(value);
        }
        let value = (self.read)(self.index).map_err(|kind| self.error(kind))?;
        // Never let a failed all-ones bus read masquerade as a table end.
        if value == u32::MAX {
            return Err(self.error(Kind::Descriptor));
        }
        self.peek = Some(value);
        Ok(value)
    }
    fn next(&mut self) -> Result<u32, Error> {
        let value = self.peek()?;
        self.peek = None;
        self.index += 1;
        Ok(value)
    }
    fn region(&mut self) -> Result<Region, Error> {
        let address = self.next()?;
        if address & 7 != 5 {
            return Err(self.error(Kind::Descriptor));
        }
        let high = if address & 8 != 0 { self.next()? } else { 0 };
        let base = ((high as u64) << 32) | (address & 0xfffff000) as u64;
        let size_type = (address >> 4) & 3;
        let bytes = match size_type {
            size @ 0..=2 => 4096u64 << size,
            _ => {
                let size = self.next()?;
                let upper = if size & 8 != 0 { self.next()? } else { 0 };
                ((upper as u64) << 32) | (size & 0xfffff000) as u64
            }
        };
        if bytes == 0 || base as u128 + bytes as u128 > 1u128 << 64 {
            return Err(self.error(Kind::Overflow));
        }
        Ok(Region {
            base,
            bytes,
            port: ((address >> 8) & 15) as u8,
            kind: match (address >> 6) & 3 {
                0 => RegionKind::Slave,
                1 => RegionKind::Bridge,
                2 => RegionKind::SlaveWrapper,
                _ => RegionKind::MasterWrapper,
            },
            size_kind: match size_type {
                0 => SizeKind::Inline4K,
                1 => SizeKind::Inline8K,
                2 => SizeKind::Inline16K,
                _ => SizeKind::Explicit,
            },
        })
    }
}

/// Reads each sequential table word at most once, including lookahead and
/// extended address/size payloads. A payload is never interpreted as an EOT.
pub fn scan(read: impl FnMut(usize) -> Result<u32, Kind>) -> Result<Topology, Error> {
    let mut cursor = Cursor {
        read,
        index: 0,
        peek: None,
    };
    let mut components = Vec::new();
    loop {
        let value = cursor.peek()?;
        if value == 0x0f {
            cursor.next()?;
            return Ok(Topology {
                components,
                words: cursor.index,
            });
        }
        if value == 0 {
            cursor.next()?;
            continue;
        }
        if value & 15 != 1 {
            return Err(cursor.error(Kind::Descriptor));
        }
        if components.len() >= MAX_COMPONENTS {
            return Err(cursor.error(Kind::Limit));
        }
        let source_index = cursor.index;
        let cia = cursor.next()?;
        let cib = cursor.next()?;
        if cib & 15 != 1 {
            return Err(cursor.error(Kind::Descriptor));
        }
        let master_ports = ((cib >> 4) & 31) as u8;
        for _ in 0..master_ports {
            if cursor.next()? & 15 != 3 {
                return Err(cursor.error(Kind::Descriptor));
            }
        }
        let mut regions = Vec::new();
        loop {
            let next = cursor.peek()?;
            if next == 0x0f || next & 15 == 1 {
                break;
            }
            if next == 0 {
                cursor.next()?;
                continue;
            }
            if next & 7 != 5 {
                return Err(cursor.error(Kind::Descriptor));
            }
            let region = cursor.region()?;
            regions
                .try_reserve(1)
                .map_err(|_| cursor.error(Kind::Limit))?;
            regions.push(region);
        }
        components
            .try_reserve(1)
            .map_err(|_| cursor.error(Kind::Limit))?;
        let component = Component {
            cia,
            cib,
            source_index,
            manufacturer: (cia >> 20) as u16,
            id: ((cia >> 8) & 0xfff) as u16,
            class: ((cia >> 4) & 15) as u8,
            revision: (cib >> 24) as u8,
            master_ports,
            slave_ports: ((cib >> 9) & 31) as u8,
            master_wrappers: ((cib >> 14) & 31) as u8,
            slave_wrappers: ((cib >> 19) & 31) as u8,
            regions,
        };
        // Constrain observed address-port labels. Advertised ports without
        // extra addresses remain permitted, matching bcma's descriptor loops.
        for region in &component.regions {
            let (first, count) = match region.kind {
                RegionKind::Slave | RegionKind::Bridge => (0, component.slave_ports),
                RegionKind::MasterWrapper => (0, component.master_wrappers),
                RegionKind::SlaveWrapper => (
                    // BCMA skips zero-slave components before its register-
                    // core port workaround. Their metadata wrapper ordinal
                    // starts at0 (actual ARM031 in ticket41), not port1.
                    // This supplies no regular-slave register/GCI base.
                    u8::from(component.slave_ports > 1),
                    component.slave_wrappers,
                ),
            };
            if region.port < first || region.port as u16 >= first as u16 + count as u16 {
                return Err(cursor.error(Kind::Descriptor));
            }
        }
        components.push(component);
    }
}
pub fn parse(words: &[u32]) -> Result<Topology, Error> {
    if words.len() > MAX_WORDS {
        return Err(Error {
            kind: Kind::Limit,
            index: MAX_WORDS,
        });
    }
    let result = scan(|index| words.get(index).copied().ok_or(Kind::Truncated))?;
    if result.words != words.len() {
        return Err(Error {
            kind: Kind::Descriptor,
            index: result.words,
        });
    }
    Ok(result)
}
impl Topology {
    fn unique(&self, id: u16) -> Result<&Component, Error> {
        let mut found = self
            .components
            .iter()
            .filter(|c| c.manufacturer == BCM && c.id == id);
        let value = found.next().ok_or(Error {
            kind: Kind::Missing,
            index: self.words,
        })?;
        if found.next().is_some() {
            return Err(Error {
                kind: Kind::Ambiguous,
                index: value.source_index,
            });
        }
        Ok(value)
    }
    pub fn otp_region(&self) -> Result<OtpRegion, Error> {
        let cc = self.unique(CHIPCOMMON)?;
        if cc.register_region().map(|r| r.base) != Some(0x18000000) {
            return Err(Error {
                kind: Kind::Aperture,
                index: cc.source_index,
            });
        }
        let core = self.unique(GCI)?;
        let error = |kind| Error {
            kind,
            index: core.source_index,
        };
        let first = core.register_region().ok_or(error(Kind::Missing))?;
        // BCMA's main register-space descriptor is slave port0. This extra
        // dross guard does not alter brcmfmac's first-inline-base selection.
        if first.port != 0 {
            return Err(error(Kind::Aperture));
        }
        let base = u32::try_from(first.base).map_err(|_| error(Kind::Aperture))?;
        let start = base.checked_add(OTP_OFFSET).ok_or(error(Kind::Overflow))?;
        let end = (start as u64)
            .checked_add((OTP_WORDS * 2) as u64)
            .ok_or(error(Kind::Overflow))?;
        if end > 1u64 << 32 {
            return Err(error(Kind::Overflow));
        }
        // Dross's stricter guard: Linux itself uses a4K or8K base without this
        // coverage check. Only this unique GCI's regular-slave same-port
        // regions may cover its whole base..OTP-end span, with no gap/overlap.
        let mut position = first.base;
        while position < end {
            let mut matches = core.regions.iter().filter(|r| {
                r.kind == RegionKind::Slave
                    && r.port == first.port
                    && r.base <= position
                    && r.end().is_some_and(|end| end > position as u128)
            });
            let region = matches.next().ok_or(error(Kind::Aperture))?;
            if matches.next().is_some() {
                return Err(error(Kind::Ambiguous));
            }
            // min(end) is at most2^32 from the independent OTP address guard.
            // No wide host/other-core extent can widen that read boundary.
            let next = region.end().ok_or(error(Kind::Overflow))?.min(end as u128) as u64;
            if core.regions.iter().any(|r| {
                r.kind == RegionKind::Slave
                    && r.port == first.port
                    && r != region
                    && r.base < next
                    && r.end().is_some_and(|end| end > position as u128)
            }) {
                return Err(error(Kind::Ambiguous));
            }
            position = next;
        }
        let offset = (start & 0xfff) as u16;
        if offset as usize + OTP_WORDS * 2 > 4096 {
            return Err(error(Kind::Aperture));
        }
        Ok(OtpRegion {
            gci_base: base,
            page: start & !0xfff,
            offset,
            words: OTP_WORDS,
        })
    }
}

#[cfg(test)]
#[path = "erom_tests.rs"]
mod tests;
