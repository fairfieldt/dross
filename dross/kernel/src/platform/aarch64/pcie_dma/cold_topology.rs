// SPDX-License-Identifier: GPL-2.0-or-later
//! Bounded AI/DMP inventory and the exact supported BCM4387 core selection.
//! No allocation, MMIO, or authority to access the selected apertures.
//! Descriptor rules mirror pcid's erom.rs; core selection mirrors its
//! retained_topology.rs (pinned brcmfmac get_regaddr / BCMA scanner rules).

pub const MAX_WORDS: usize = 1024;
pub const MAX_COMPONENTS: usize = 64;
pub const CHIP: u32 = 0x10074387;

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
    Unsupported,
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoreInventory {
    pub cia: u32,
    pub cib: u32,
    pub source_index: usize,
    pub register: Region,
    pub wrapper: Region,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Qualified {
    pub cc: CoreInventory,
    pub pcie: CoreInventory,
    pub cr4: CoreInventory,
    pub d11: [CoreInventory; 3],
    /// Includes the contextual, exact EROM end marker.
    pub words: usize,
}
impl Qualified {
    /// Compare every captured word, including unrelated metadata and payloads.
    pub fn reread_matches(&self, chip: u32, original: &[u32], reread: &[u32]) -> bool {
        chip == CHIP && original.len() == self.words && original == reread
    }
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
        if let Some(word) = self.peek {
            return Ok(word);
        }
        let word = (self.read)(self.index).map_err(|kind| self.error(kind))?;
        if word == u32::MAX {
            return Err(self.error(Kind::Descriptor));
        }
        self.peek = Some(word);
        Ok(word)
    }
    fn next(&mut self) -> Result<u32, Error> {
        let word = self.peek()?;
        self.peek = None;
        self.index += 1;
        Ok(word)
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
                let low = self.next()?;
                let high = if low & 8 != 0 { self.next()? } else { 0 };
                ((high as u64) << 32) | (low & 0xfffff000) as u64
            }
        };
        // An exclusive endpoint of 2^64 is valid for upper-half metadata.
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

fn expected(id: u16, ordinal: usize) -> Option<(u32, u32, u64, u64)> {
    Some(match (id, ordinal) {
        (0x800, 0) => (0x4bf80001, 0x45084411, 0x18000000, 0x18100000),
        (0x83c, 0) => (0x4bf83c01, 0x47084411, 0x18001000, 0x18101000),
        (0x83e, 0) => (0x4bf83e01, 0x12084411, 0x18030000, 0x18130000),
        (0x812, 0) => (0x4bf81201, 0x5508c431, 0x18031000, 0x18131000),
        (0x812, 1) => (0x4bf81201, 0x5508c431, 0x18032000, 0x18132000),
        (0x812, 2) => (0x4bf81201, 0x55084411, 0x18033000, 0x18133000),
        _ => return None,
    })
}

/// Reads each word exactly once through the real end marker. Extended address
/// and size payloads are never treated as descriptors or table terminators.
pub fn scan(chip: u32, read: impl FnMut(usize) -> Result<u32, Kind>) -> Result<Qualified, Error> {
    if chip != CHIP {
        return Err(Error {
            kind: Kind::Unsupported,
            index: 0,
        });
    }
    let mut cursor = Cursor {
        read,
        index: 0,
        peek: None,
    };
    let mut selected = [None; 6];
    let mut d11_count = 0;
    let mut components = 0;
    loop {
        let value = cursor.peek()?;
        if value == 0x0f {
            cursor.next()?;
            let missing = cursor.error(Kind::Missing);
            return Ok(Qualified {
                cc: selected[0].ok_or(missing)?,
                pcie: selected[1].ok_or(missing)?,
                cr4: selected[2].ok_or(missing)?,
                d11: [
                    selected[3].ok_or(missing)?,
                    selected[4].ok_or(missing)?,
                    selected[5].ok_or(missing)?,
                ],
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
        if components >= MAX_COMPONENTS {
            return Err(cursor.error(Kind::Limit));
        }
        components += 1;
        let source_index = cursor.index;
        let cia = cursor.next()?;
        let cib = cursor.next()?;
        if cib & 15 != 1 {
            return Err(cursor.error(Kind::Descriptor));
        }
        let id = ((cia >> 8) & 0xfff) as u16;
        if matches!(id, 0x82a | 0x847) {
            return Err(cursor.error(Kind::Unsupported));
        }
        let slot = match id {
            0x800 => Some(0),
            0x83c => Some(1),
            0x83e => Some(2),
            0x812 => {
                if d11_count >= 3 {
                    return Err(cursor.error(Kind::Ambiguous));
                }
                d11_count += 1;
                Some(2 + d11_count)
            }
            _ => None,
        };
        let identity = if let Some(slot) = slot {
            if selected[slot].is_some() {
                return Err(cursor.error(Kind::Ambiguous));
            }
            let identity = expected(id, if id == 0x812 { d11_count - 1 } else { 0 }).unwrap();
            if (cia, cib) != (identity.0, identity.1) {
                return Err(cursor.error(Kind::Unsupported));
            }
            Some(identity)
        } else {
            None
        };
        let master_ports = ((cib >> 4) & 31) as u8;
        let slave_ports = ((cib >> 9) & 31) as u8;
        let master_wrappers = ((cib >> 14) & 31) as u8;
        let slave_wrappers = ((cib >> 19) & 31) as u8;
        for _ in 0..master_ports {
            if cursor.next()? & 15 != 3 {
                return Err(cursor.error(Kind::Descriptor));
            }
        }
        let mut register = None;
        let mut registers = 0;
        let mut wrapper = None;
        // The two five-bit advertised wrapper counts bound this local array.
        let mut wrappers = [None::<Region>; 62];
        let mut wrapper_count = 0;
        let mut masters = 0;
        let mut slaves = 0;
        loop {
            let next = cursor.peek()?;
            if next == 0x0f || next & 15 == 1 {
                break;
            }
            if next == 0 {
                cursor.next()?;
                continue;
            }
            let region = cursor.region()?;
            let (first, count) = match region.kind {
                RegionKind::Slave | RegionKind::Bridge => (0, slave_ports),
                RegionKind::MasterWrapper => (0, master_wrappers),
                RegionKind::SlaveWrapper => (u8::from(slave_ports > 1), slave_wrappers),
            };
            if region.port < first || region.port as u16 >= first as u16 + count as u16 {
                return Err(cursor.error(Kind::Descriptor));
            }
            if identity.is_none() {
                continue;
            }
            if region.kind == RegionKind::Slave
                && matches!(region.size_kind, SizeKind::Inline4K | SizeKind::Inline8K)
                && (if matches!(id, 0x800 | 0x83c) {
                    region.base != 0
                } else {
                    region.port == 0
                })
            {
                registers += 1;
                if register.is_none() {
                    register = Some(region);
                }
            }
            if matches!(
                region.kind,
                RegionKind::MasterWrapper | RegionKind::SlaveWrapper
            ) {
                if region.bytes != 4096
                    || region.size_kind != SizeKind::Inline4K
                    || wrapper_count >= wrappers.len()
                    || wrappers[..wrapper_count].iter().flatten().any(|other| {
                        other.base == region.base
                            || (other.kind == region.kind && other.port == region.port)
                    })
                {
                    return Err(cursor.error(Kind::Aperture));
                }
                wrappers[wrapper_count] = Some(region);
                wrapper_count += 1;
                if region.kind == RegionKind::MasterWrapper {
                    masters += 1;
                    if wrapper.is_none() {
                        wrapper = Some(region);
                    }
                } else {
                    slaves += 1;
                }
            }
        }
        if let (Some(slot), Some((_, _, base, wrap))) = (slot, identity) {
            let register = register.ok_or(cursor.error(Kind::Missing))?;
            let wrapper = wrapper.ok_or(cursor.error(Kind::Missing))?;
            if (!matches!(id, 0x800 | 0x83c) && registers != 1)
                || masters != master_wrappers
                || slaves != slave_wrappers
                || register.base != base
                || register.bytes != 4096
                || register.port != 0
                || wrapper.base != wrap
                || wrapper.bytes != 4096
                || wrapper.port != 0
            {
                return Err(cursor.error(Kind::Aperture));
            }
            selected[slot] = Some(CoreInventory {
                cia,
                cib,
                source_index,
                register,
                wrapper,
            });
        }
    }
}

/// Require a bounded, complete table with no trailing words.
pub fn qualify(chip: u32, words: &[u32]) -> Result<Qualified, Error> {
    if words.len() > MAX_WORDS {
        return Err(Error {
            kind: Kind::Limit,
            index: MAX_WORDS,
        });
    }
    let result = scan(chip, |index| {
        words.get(index).copied().ok_or(Kind::Truncated)
    })?;
    if result.words != words.len() {
        return Err(Error {
            kind: Kind::Descriptor,
            index: result.words,
        });
    }
    Ok(result)
}

// Complete captured public EROM descriptor fixture, never a completed prefix.
// results/apple-m2/20261110-preflight/wifi-otp/native-3/acceptance.json.
#[cfg(test)]
pub(crate) fn fixture() -> std::vec::Vec<u32> {
    const WORDS: &[u32] = &[
        0x4bf80001, 0x45084411, 0x00000003, 0x18000005, 0x1c000135, 0x04000000, 0x181000c5,
        0x18103185, 0x4bf83c01, 0x47084411, 0x00000103, 0x18001005, 0x18002005, 0x18003005,
        0x08000135, 0x08000000, 0x0000013d, 0x80000000, 0x00000008, 0x80000000, 0x181010c5,
        0x18102185, 0x4bf83e01, 0x12084411, 0x00000203, 0x18030005, 0x18034025, 0x00000135,
        0x0059b000, 0x00740135, 0x001f9000, 0x181300c5, 0x1813c185, 0x4bf81201, 0x5508c431,
        0x00000303, 0x00000413, 0x00000523, 0x18031005, 0xe8800135, 0x00800000, 0x181310c5,
        0x181341c5, 0x181352c5, 0x18136185, 0x4bf81201, 0x5508c431, 0x00000603, 0x00000713,
        0x00000823, 0x18032005, 0xe8000135, 0x00800000, 0x181320c5, 0x181371c5, 0x181382c5,
        0x18139185, 0x4bf81201, 0x55084411, 0x00000903, 0x18033005, 0xe9000135, 0x00800000,
        0x181330c5, 0x1813a185, 0x4bf85701, 0x02084211, 0x00000a03, 0x19000035, 0x01000000,
        0x181080c5, 0x18109085, 0x4bf85501, 0x03000201, 0x18004005, 0x4bf85501, 0x03000201,
        0x18005005, 0x4bf85c01, 0x00000201, 0x18006005, 0x4bf84101, 0x09000201, 0x18007005,
        0x4bf84001, 0x13000201, 0x18010015, 0x4bf82701, 0x27000201, 0x18012005, 0x4bf84101,
        0x09000201, 0x18013005, 0x4bf84101, 0x09000201, 0x18014005, 0x4bf84a01, 0x0c000201,
        0x18015005, 0x18016005, 0x18017005, 0x1801c005, 0x4bf84a01, 0x0e000201, 0x18018005,
        0x1801d005, 0x4bf84a01, 0x0d000201, 0x18019005, 0x1801a005, 0x1801b005, 0x1801e005,
        0x4bf84101, 0x09000201, 0x1801f005, 0x4bf84101, 0x09000201, 0x18020005, 0x43b13501,
        0x00080201, 0x18000075, 0x00006000, 0x18106085, 0x43b13501, 0x00080201, 0x18010075,
        0x00010000, 0x18020055, 0x18107085, 0x43b13501, 0x00080201, 0x18030075, 0x00008000,
        0x1813d085, 0x43b36601, 0x00000201, 0x18105005, 0x43b36601, 0x00000201, 0x18140005,
        0x43b30101, 0x00000201, 0x18200035, 0x00100000, 0x43b30101, 0x00000201, 0x18300035,
        0x00100000, 0x43b03101, 0x00080011, 0x00000b03, 0x1810a085, 0x43b03101, 0x00084011,
        0x00000c03, 0x1810b0c5, 0x1813e085, 0x43b03101, 0x00084011, 0x00000d03, 0x1810c0c5,
        0x1813f085, 0x43bfff01, 0x00080201, 0x0059b035, 0x001a5000, 0x00939035, 0x076c7000,
        0x10000035, 0x08000000, 0x18008035, 0x00008000, 0x18021035, 0x0000f000, 0x18038035,
        0x000c8000, 0x1810d035, 0x00023000, 0x18141035, 0x000bf000, 0x18400035, 0x00c00000,
        0x1a000035, 0x02000000, 0x20000035, 0xc8000000, 0xe9800035, 0x16800000, 0x18104085,
        0x0000000f,
    ];
    WORDS.to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn complete_source_table_selects_exact_supported_cores() {
        let raw = fixture();
        let q = qualify(CHIP, &raw).unwrap();
        assert_eq!(q.words, raw.len());
        assert_eq!(
            (q.cc.cib >> 24, q.pcie.cib >> 24, q.cr4.cib >> 24),
            (69, 71, 18)
        );
        assert_eq!(q.d11.map(|c| c.cib >> 24), [85; 3]);
        assert_eq!(q.cr4.wrapper.base, 0x18130000);
        assert_eq!(
            q.d11.map(|c| c.wrapper.base),
            [0x18131000, 0x18132000, 0x18133000]
        );
        assert!(q.reread_matches(CHIP, &raw, &raw));
        for index in 0..raw.len() {
            let mut changed = raw.clone();
            changed[index] ^= 1;
            assert!(!q.reread_matches(CHIP, &raw, &changed));
        }
        assert!(!q.reread_matches(CHIP ^ (1 << 16), &raw, &raw));
    }

    #[test]
    fn every_prefix_and_invalid_terminator_is_refused() {
        let raw = fixture();
        for end in 0..raw.len() {
            assert!(qualify(CHIP, &raw[..end]).is_err(), "prefix {end}");
        }
        for end in [0x1f, u32::MAX, 0x0e] {
            let mut raw = fixture();
            *raw.last_mut().unwrap() = end;
            assert!(qualify(CHIP, &raw).is_err());
        }
        let mut raw = fixture();
        raw.push(0);
        assert_eq!(qualify(CHIP, &raw).unwrap_err().kind, Kind::Descriptor);
    }

    #[test]
    fn selected_identity_aperture_and_wrapper_ambiguities_are_refused() {
        for mode in 0..17 {
            let mut raw = fixture();
            match mode {
                0 => raw[0] ^= 1 << 20,
                1 => raw[1] ^= 1 << 24,
                2 => raw[9] ^= 1 << 24,
                3 => raw[23] ^= 1 << 24,
                4 => raw[34] ^= 1 << 24,
                5 => raw[3] += 0x1000,
                6 => raw[11] += 0x1000,
                7 => raw[25] += 0x1000,
                8 => raw[31] += 0x1000,
                9 => raw[38] += 0x1000,
                10 => {
                    let copy = raw[22..33].to_vec();
                    raw.splice(22..22, copy);
                }
                11 => {
                    raw.drain(33..45);
                }
                12 => {
                    let copy = raw[33..45].to_vec();
                    raw.splice(33..33, copy);
                }
                13 => raw.insert(32, 0x181300c5),
                14 => raw.insert(26, 0x18030005),
                15 => raw[0] = 0x4bf84701,
                _ => {
                    raw.remove(42);
                }
            }
            assert!(qualify(CHIP, &raw).is_err(), "mode {mode}");
        }
        assert_eq!(
            qualify(CHIP ^ 1, &fixture()).unwrap_err().kind,
            Kind::Unsupported
        );
    }

    #[test]
    fn contextual_payload_end_tags_are_not_terminators_and_reads_are_sequential() {
        let mut raw = fixture();
        raw.pop();
        raw.extend_from_slice(&[0x4bf85601, 0x00000201, 0x1885003d, 0x0f, 0x3000, 0x0f]);
        let mut reads = std::vec::Vec::new();
        let q = scan(CHIP, |i| {
            reads.push(i);
            raw.get(i).copied().ok_or(Kind::Truncated)
        })
        .unwrap();
        assert_eq!(q.words, raw.len());
        assert_eq!(reads, (0..raw.len()).collect::<std::vec::Vec<_>>());
    }

    #[test]
    fn word_component_and_fault_bounds_stop_without_followup_reads() {
        let mut reads = 0;
        assert_eq!(
            scan(CHIP, |_| {
                reads += 1;
                Ok(0)
            })
            .unwrap_err(),
            Error {
                kind: Kind::Limit,
                index: MAX_WORDS
            }
        );
        assert_eq!(reads, MAX_WORDS);
        assert_eq!(
            qualify(CHIP, &std::vec![0; MAX_WORDS + 1])
                .unwrap_err()
                .kind,
            Kind::Limit
        );
        let mut raw = std::vec::Vec::new();
        for _ in 0..MAX_COMPONENTS + 1 {
            raw.extend_from_slice(&[0x43b03101, 1]);
        }
        raw.push(0xf);
        assert_eq!(qualify(CHIP, &raw).unwrap_err().kind, Kind::Limit);
        let raw = fixture();
        for fail in 0..raw.len() {
            let mut reads = 0;
            let error = scan(CHIP, |index| {
                reads += 1;
                if index == fail {
                    Err(Kind::Io)
                } else {
                    Ok(raw[index])
                }
            })
            .unwrap_err();
            assert_eq!(
                error,
                Error {
                    kind: Kind::Io,
                    index: fail
                }
            );
            assert_eq!(reads, fail + 1);
        }
    }

    #[test]
    fn metadata_ports_extents_and_zero_slave_wrappers_keep_source_rules() {
        let mut raw = fixture();
        raw.pop();
        raw.extend_from_slice(&[0x43b03101, 0x00080011, 0x00000b03, 0x1810a085, 0x0f]);
        assert!(qualify(CHIP, &raw).is_ok());
        let last_region = raw.len() - 2;
        raw[last_region] |= 1 << 8;
        assert!(qualify(CHIP, &raw).is_err());
        for (low, high, valid) in [
            (8, 0x80000000, true),
            (0x1008, 0x80000000, false),
            (0, 0, false),
        ] {
            let mut raw = fixture();
            raw.pop();
            raw.extend_from_slice(&[0x4bf85601, 0x00000201, 0x3d, 0x80000000, low, high, 0x0f]);
            assert_eq!(qualify(CHIP, &raw).is_ok(), valid);
        }
    }
}
