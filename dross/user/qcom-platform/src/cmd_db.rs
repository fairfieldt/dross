// SPDX-License-Identifier: GPL-2.0-only
//! Command DB parser over a root-validated bounded snapshot. The stock Android
//! DT references a pointer SRAM pair; mainline's fixed address is not assumed.
use crate::{Error, Result};

const HEADER: usize = 144;
const ENTRY: usize = 24;
pub const ARC: u16 = 3;
pub const VRM: u16 = 4;
pub const BCM: u16 = 5;

fn u16_at(bytes: &[u8], at: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(
        bytes
            .get(at..at.checked_add(2).ok_or(Error::MalformedDb)?)
            .ok_or(Error::MalformedDb)?
            .try_into()
            .map_err(|_| Error::MalformedDb)?,
    ))
}
fn u32_at(bytes: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(
        bytes
            .get(at..at.checked_add(4).ok_or(Error::MalformedDb)?)
            .ok_or(Error::MalformedDb)?
            .try_into()
            .map_err(|_| Error::MalformedDb)?,
    ))
}

#[derive(Clone, Copy, Debug)]
pub struct Resource<'a> {
    pub address: u32,
    pub kind: u16,
    pub auxiliary: &'a [u8],
}

/// BCM metadata shared by scalar bandwidth resources and one-hot enable resources.
/// Only the scalar conversion consumes unit/width; ACV legitimately advertises width0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BcmAux {
    pub unit: u32,
    pub width: u16,
    pub vcd: u8,
}
impl BcmAux {
    /// Retain the unknown inherited APSS scalar floor until all clients synchronize.
    /// Linux ICC starts at INT_MAX and its BCM encoder saturates each 14-bit component.
    pub fn scalar_boot_vote(self) -> Result<u32> {
        if self.unit == 0 || self.width == 0 || self.vcd > 15 {
            return Err(Error::MalformedDb);
        }
        Ok((1 << 29) | (0x3fff << 14) | 0x3fff)
    }
    /// Source-selected one-hot enable resources never use scalar unit/width arithmetic.
    /// A caller must select this path from its board topology, not from zero-valued metadata.
    pub fn enable_vote(self, mask: u16) -> Result<u32> {
        if self.vcd > 15 {
            return Err(Error::MalformedDb);
        }
        if mask == 0 || mask & !0x3fff != 0 {
            return Err(Error::BadCommand);
        }
        Ok((1 << 29) | mask as u32)
    }
}

impl Resource<'_> {
    pub fn require(self, kind: u16) -> Result<Self> {
        if self.kind == kind {
            Ok(self)
        } else {
            Err(Error::WrongResourceType)
        }
    }

    /// Translate a voltage-level request through firmware's ARC mapping; never
    /// assume a corner number is the voltage-level value itself.
    pub fn arc_corner(self, level: u16) -> Result<u32> {
        self.require(ARC)?;
        if self.auxiliary.is_empty() || self.auxiliary.len() % 2 != 0 || self.auxiliary.len() > 32 {
            return Err(Error::MalformedDb);
        }
        let mut previous = 0;
        for (index, value) in self.auxiliary.chunks_exact(2).enumerate() {
            let value = u16::from_le_bytes(value.try_into().map_err(|_| Error::MalformedDb)?);
            if index > 0 && value == 0 {
                break;
            }
            if value < previous {
                return Err(Error::MalformedDb);
            }
            previous = value;
            if value >= level {
                return Ok(index as u32);
            }
        }
        Err(Error::Unsupported)
    }

    /// Linux holds the highest mapped corner until all boot clients have
    /// synchronized. An inherited owner cannot safely lower firmware's APSS
    /// aggregate vote while another boot client may still need that voltage.
    pub fn arc_max_corner(self) -> Result<u32> {
        self.require(ARC)?;
        if self.auxiliary.is_empty() || self.auxiliary.len() % 2 != 0 || self.auxiliary.len() > 32 {
            return Err(Error::MalformedDb);
        }
        let mut previous = 0;
        let mut found = None;
        for (index, bytes) in self.auxiliary.chunks_exact(2).enumerate() {
            let value = u16::from_le_bytes(bytes.try_into().map_err(|_| Error::MalformedDb)?);
            if index > 0 && value == 0 {
                break;
            }
            if value < previous {
                return Err(Error::MalformedDb);
            }
            if value != 0 {
                found = Some(index as u32);
            }
            previous = value;
        }
        found.ok_or(Error::MalformedDb)
    }

    pub fn bcm_aux(self) -> Result<BcmAux> {
        self.require(BCM)?;
        if self.auxiliary.len() != 8 || self.auxiliary[6] > 15 {
            return Err(Error::MalformedDb);
        }
        Ok(BcmAux {
            unit: u32_at(self.auxiliary, 0)?,
            width: u16_at(self.auxiliary, 4)?,
            vcd: self.auxiliary[6],
        })
    }
}

pub struct Database<'a> {
    bytes: &'a [u8],
}
impl<'a> Database<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self> {
        if bytes.len() < HEADER
            || bytes.len() > 2 << 20
            || bytes.get(4..8) != Some(&[0xdb, 0x30, 3, 0x0c])
        {
            return Err(Error::MalformedDb);
        }
        // Version 1 is the fixed header/entry format implemented here.
        if u32_at(bytes, 0)? != 1 {
            return Err(Error::Unsupported);
        }
        let db = Self { bytes };
        for index in 0..8 {
            let h = 8 + index * 16;
            let kind = u16_at(bytes, h)?;
            if kind == 0 {
                break;
            }
            if !(ARC..=BCM).contains(&kind) {
                return Err(Error::WrongResourceType);
            }
            let count = u16_at(bytes, h + 6)? as usize;
            let offset = HEADER + u16_at(bytes, h + 2)? as usize;
            let length = count.checked_mul(ENTRY).ok_or(Error::MalformedDb)?;
            bytes
                .get(offset..offset.checked_add(length).ok_or(Error::MalformedDb)?)
                .ok_or(Error::MalformedDb)?;
            for entry in 0..count {
                db.entry(h, offset + entry * ENTRY)?;
            }
        }
        Ok(db)
    }

    fn entry(&self, header: usize, at: usize) -> Result<Resource<'a>> {
        let kind = u16_at(self.bytes, header)?;
        let address = u32_at(self.bytes, at + 16)?;
        if address == 0 || ((address >> 16) & 7) != kind as u32 {
            return Err(Error::MalformedDb);
        }
        let length = u16_at(self.bytes, at + 20)? as usize;
        let offset = HEADER
            + u16_at(self.bytes, header + 4)? as usize
            + u16_at(self.bytes, at + 22)? as usize;
        let auxiliary = self
            .bytes
            .get(offset..offset.checked_add(length).ok_or(Error::MalformedDb)?)
            .ok_or(Error::MalformedDb)?;
        Ok(Resource {
            address,
            kind,
            auxiliary,
        })
    }

    pub fn find(&self, name: &str) -> Result<Resource<'a>> {
        if name.is_empty() || name.len() > 8 || !name.is_ascii() {
            return Err(Error::MissingResource);
        }
        let mut key = [0; 8];
        key[..name.len()].copy_from_slice(name.as_bytes());
        let mut found = None;
        for index in 0..8 {
            let h = 8 + index * 16;
            if u16_at(self.bytes, h)? == 0 {
                break;
            }
            let count = u16_at(self.bytes, h + 6)? as usize;
            let offset = HEADER + u16_at(self.bytes, h + 2)? as usize;
            for entry in 0..count {
                let at = offset + entry * ENTRY;
                if self.bytes.get(at..at + 8) == Some(&key) {
                    if found.is_some() {
                        return Err(Error::MalformedDb);
                    }
                    found = Some(self.entry(h, at)?);
                }
            }
        }
        found.ok_or(Error::MissingResource)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn database() -> [u8; 256] {
        let mut b = [0; 256];
        b[..4].copy_from_slice(&1u32.to_le_bytes());
        b[4..8].copy_from_slice(&[0xdb, 0x30, 3, 12]);
        b[8..10].copy_from_slice(&3u16.to_le_bytes());
        b[12..14].copy_from_slice(&24u16.to_le_bytes());
        b[14..16].copy_from_slice(&1u16.to_le_bytes());
        b[144..150].copy_from_slice(b"cx.lvl");
        b[160..164].copy_from_slice(&0x30010u32.to_le_bytes());
        b[164..166].copy_from_slice(&8u16.to_le_bytes());
        for (index, level) in [0u16, 48, 128, 256].iter().enumerate() {
            b[168 + index * 2..170 + index * 2].copy_from_slice(&level.to_le_bytes());
        }
        b
    }
    #[test]
    fn lookup_translates_firmware_levels_without_address_assumptions() {
        let b = database();
        let d = Database::parse(&b).unwrap();
        let r = d.find("cx.lvl").unwrap();
        assert_eq!(r.address, 0x30010);
        assert_eq!(r.arc_corner(256), Ok(3));
        assert_eq!(r.arc_corner(100), Ok(2));
        assert_eq!(r.arc_corner(512), Err(Error::Unsupported));
    }
    #[test]
    fn truncated_header_entry_or_auxiliary_is_refused() {
        let b = database();
        for end in 0..176 {
            assert!(Database::parse(&b[..end]).is_err(), "{end}");
        }
        let mut b = database();
        b[10..12].copy_from_slice(&u16::MAX.to_le_bytes());
        assert!(Database::parse(&b).is_err());
        let mut b = database();
        b[164..166].copy_from_slice(&u16::MAX.to_le_bytes());
        assert!(Database::parse(&b).is_err());
    }
    #[test]
    fn invalid_magic_version_and_resource_type_are_refused() {
        let mut b = database();
        b[4] = 0;
        assert!(Database::parse(&b).is_err());
        let mut b = database();
        b[0] = 2;
        assert!(Database::parse(&b).is_err());
        let mut b = database();
        b[8] = 4;
        assert!(Database::parse(&b).is_err());
    }
    #[test]
    fn physical_acv_is_an_enable_mask_while_cn0_remains_scalar() {
        // Read-only cohort1 frame016: ACV unit000f4240, packed VCD/width000b0000.
        let acv_bytes = [0x40, 0x42, 0x0f, 0, 0, 0, 11, 0];
        let acv = Resource {
            address: 0x5000c,
            kind: BCM,
            auxiliary: &acv_bytes,
        }
        .bcm_aux()
        .unwrap();
        assert_eq!(
            acv,
            BcmAux {
                unit: 1_000_000,
                width: 0,
                vcd: 11
            }
        );
        assert_eq!(acv.scalar_boot_vote(), Err(Error::MalformedDb));
        assert_eq!(acv.enable_vote(1 << 3), Ok(0x2000_0008));
        let cn0_bytes = [0, 0x80, 0, 0, 4, 0, 5, 0];
        let cn0 = Resource {
            address: 0x500a8,
            kind: BCM,
            auxiliary: &cn0_bytes,
        }
        .bcm_aux()
        .unwrap();
        assert_eq!(
            cn0,
            BcmAux {
                unit: 32768,
                width: 4,
                vcd: 5
            }
        );
        assert_eq!(cn0.scalar_boot_vote(), Ok(0x2fff_ffff));
    }
    #[test]
    fn bcm_structure_scalar_dimensions_and_mask_bounds_are_independently_validated() {
        for len in 0..8 {
            let bytes = [0u8; 8];
            assert_eq!(
                Resource {
                    address: 0x50000,
                    kind: BCM,
                    auxiliary: &bytes[..len]
                }
                .bcm_aux(),
                Err(Error::MalformedDb)
            );
        }
        let bytes = [0, 0, 0, 0, 0, 0, 16, 0];
        assert_eq!(
            Resource {
                address: 0x50000,
                kind: BCM,
                auxiliary: &bytes
            }
            .bcm_aux(),
            Err(Error::MalformedDb)
        );
        let bytes = [0, 0, 0, 0, 0, 0, 11, 0];
        let aux = Resource {
            address: 0x5000c,
            kind: BCM,
            auxiliary: &bytes,
        }
        .bcm_aux()
        .unwrap();
        assert_eq!(aux.enable_vote(8), Ok(0x2000_0008));
        assert_eq!(aux.scalar_boot_vote(), Err(Error::MalformedDb));
        assert_eq!(
            BcmAux {
                unit: 0,
                width: 4,
                vcd: 5
            }
            .scalar_boot_vote(),
            Err(Error::MalformedDb)
        );
        assert_eq!(
            BcmAux {
                unit: 1,
                width: 0,
                vcd: 5
            }
            .scalar_boot_vote(),
            Err(Error::MalformedDb)
        );
        assert_eq!(aux.enable_vote(0), Err(Error::BadCommand));
        assert_eq!(aux.enable_vote(1 << 14), Err(Error::BadCommand));
    }
}
