// SPDX-License-Identifier: GPL-2.0-or-later
//! Closed first-compute fixture envelope from mesa/zink/fill-pack.py.
//! These bytes are boot tooling, never a renderer request or memory authority.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Invalid;
#[derive(Clone, Copy, Debug)]
pub struct Section<'a> {
    pub address: u64,
    pub bytes: &'a [u8],
}
#[derive(Clone, Copy, Debug)]
pub struct Payload<'a> {
    pub pattern: u32,
    pub initial: u8,
    pub usc_base: u64,
    pub output: u64,
    pub cdm_end: u64,
    pub sections: [Section<'a>; 4],
}
impl<'a> Payload<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, Invalid> {
        if bytes.len() != 400 || &bytes[..8] != b"AGXFILL1" {
            return Err(Invalid);
        }
        let word = |at| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let wide = |at| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        if word(8) != 256
            || word(12) != 400
            || word(16) != 0xa17e42c5
            || word(20) != 32
            || word(24) != 16
            || word(28) != 0x6b
            || wide(32) != 0x1100000000
            || wide(40) != 0x1500000000
            || wide(48) != 160
            || wide(56) != wide(40) + 16
            || wide(64) != 0x150001002c
            || wide(72) != 0
            || bytes[240..256].iter().any(|&b| b != 0)
        {
            return Err(Invalid);
        }
        let mut sections = [Section {
            address: 0,
            bytes: &[],
        }; 4];
        let mut end = 256;
        for (index, (address, offset, length)) in [
            (0x1100010000, 256, 36),
            (0x1100018000, 304, 24),
            (0x1500008000, 336, 12),
            (0x1500010000, 352, 44),
        ]
        .into_iter()
        .enumerate()
        {
            let at = 80 + index * 32;
            if wide(at) != address
                || word(at + 8) != 16384
                || word(at + 12) as usize != offset
                || word(at + 16) as usize != length
                || word(at + 20) != index as u32 + 1
                || wide(at + 24) != 0
                || bytes[end..offset].iter().any(|&b| b != 0)
            {
                return Err(Invalid);
            }
            sections[index] = Section {
                address,
                bytes: &bytes[offset..offset + length],
            };
            end = offset + length;
        }
        if bytes[end..].iter().any(|&b| b != 0)
            || u64::from_le_bytes(sections[2].bytes[..8].try_into().unwrap()) != wide(56)
            || u32::from_le_bytes(sections[2].bytes[8..].try_into().unwrap()) != word(16)
        {
            return Err(Invalid);
        }
        Ok(Self {
            pattern: word(16),
            initial: word(28) as u8,
            usc_base: wide(32),
            output: wide(40),
            cdm_end: wide(64),
            sections,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const FIXTURE: &[u8] = include_bytes!(env!("DROSS_AGX_FILL_FIXTURE"));
    #[test]
    fn actual_mesa_pack_fixture_projects_without_pointer_guessing() {
        let p = Payload::parse(FIXTURE).unwrap();
        assert_eq!(p.sections.map(|s| s.bytes.len()), [36, 24, 12, 44]);
        assert_eq!(p.cdm_end, p.sections[3].address + 44);
        assert_eq!(p.pattern, 0xa17e42c5);
    }
    #[test]
    fn malformed_extents_addresses_reserved_padding_and_args_are_rejected() {
        for index in [
            0, 8, 12, 16, 20, 24, 28, 32, 40, 48, 56, 64, 72, 80, 88, 92, 96, 100, 104, 112, 144,
            176, 240, 292, 328, 348, 396, 336, 344,
        ] {
            let mut changed = FIXTURE.to_vec();
            changed[index] ^= 1;
            assert!(
                Payload::parse(&changed).is_err(),
                "accepted mutated byte {index}"
            );
        }
        for length in [0, 7, 255, 256, 399] {
            assert!(Payload::parse(&FIXTURE[..length]).is_err());
        }
        let mut appended = FIXTURE.to_vec();
        appended.push(0);
        assert!(Payload::parse(&appended).is_err());
    }
}
