// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2018-2019 Realtek Corporation
// Copyright(c) 2026 Tom Fairfield
//! Immutable calibration EEPROM read/decode, from rtw88/efuse.c and rtw8822c.h.
use crate::{Error, Io, Result, poll32};
pub const PHYSICAL_SIZE: usize = 512;
pub const PROTECT_SIZE: usize = 124;
pub const LOGICAL_SIZE: usize = 768;

/// Reads bank zero using read transactions only (EF_FLAG cleared), with the
/// programming LDO off. Restores bank/LDO settings even after a timeout.
pub fn read_physical(io: &mut impl Io, out: &mut [u8; PHYSICAL_SIZE], deadline: u64) -> Result<()> {
    let bank = io.read32(0x34);
    let ldo = io.read8(0x29);
    io.write32(0x34, bank & !(3 << 8));
    io.write8(0x29, ldo & !1);
    let result = (|| {
        for (address, byte) in out.iter_mut().enumerate() {
            if io.now_us() >= deadline {
                return Err(Error::Deadline);
            }
            let control = io.read32(0x30);
            if control == u32::MAX {
                return Err(Error::DeviceGone);
            }
            io.write32(0x30, (control & !(0x3ffff | (1 << 31))) | (address as u32) << 8);
            poll32(io, 0x30, 1 << 31, 1 << 31, 100_000, deadline)?;
            *byte = io.read8(0x30);
        }
        Ok(())
    })();
    io.write8(0x29, ldo);
    io.write32(0x34, bank);
    result
}

/// Decode Realtek's sparse word records. Later records replace earlier words.
/// The final 124 physical bytes are protected and never interpreted as records.
pub fn decode(physical: &[u8], logical: &mut [u8; LOGICAL_SIZE]) -> Result<()> {
    if physical.len() != PHYSICAL_SIZE {
        return Err(Error::Truncated);
    }
    logical.fill(0xff);
    let physical = &physical[..PHYSICAL_SIZE - PROTECT_SIZE];
    let mut pos = 0;
    while pos < physical.len() {
        let header = physical[pos];
        pos += 1;
        if header == 0xff {
            break;
        }
        let (block, words) = if header & 0x1f == 0x0f {
            let second = *physical.get(pos).ok_or(Error::InvalidEfuse)?;
            pos += 1;
            if second == 0xff {
                break;
            }
            ((((second & 0xf0) >> 1) | (header >> 5)) as usize, second & 15)
        } else {
            ((header >> 4) as usize, header & 15)
        };
        for word in 0..4 {
            if words & (1 << word) != 0 {
                continue;
            }
            let target = block * 8 + word * 2;
            let source = physical.get(pos..pos + 2).ok_or(Error::InvalidEfuse)?;
            let dest = logical.get_mut(target..target + 2).ok_or(Error::InvalidEfuse)?;
            dest.copy_from_slice(source);
            pos += 2;
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Calibration {
    pub mac: [u8; 6],
    pub channel_plan: u8,
    pub country: [u8; 2],
    pub rfe_option: u8,
    pub crystal: u8,
    pub board_option: u8,
    pub bluetooth: u8,
    pub thermal: [u8; 2],
}
impl Calibration {
    pub fn parse(logical: &[u8; LOGICAL_SIZE]) -> Result<Self> {
        let mac: [u8; 6] = logical[0x120..0x126].try_into().unwrap();
        if mac == [0; 6] || mac == [0xff; 6] || mac[0] & 1 != 0 {
            return Err(Error::InvalidEfuse);
        }
        Ok(Self {
            mac,
            channel_plan: logical[0xb8],
            country: logical[0xcb..0xcd].try_into().unwrap(),
            rfe_option: logical[0xca],
            crystal: logical[0xb9] & 0x7f,
            board_option: logical[0xc1],
            bluetooth: logical[0xc3],
            thermal: [logical[0xd0], logical[0xd1]],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_io::Mock;
    #[test]
    fn sparse_words_extended_headers_and_last_record_win() {
        let mut p = [0xff; PHYSICAL_SIZE];
        // Block 1 words 0 and 2, then extended block 0x24 containing the MAC.
        p[..18].copy_from_slice(&[
            0x1a, 1, 2, 3, 4, 0x8f, 0x4c, 0x3c, 0x7c, 0x3f, 0x10, 0x2f, 0x4e, 0x11, 0x22, 0x1e, 5, 6,
        ]);
        let mut l = [0; LOGICAL_SIZE];
        decode(&p, &mut l).unwrap();
        assert_eq!(&l[8..10], &[5, 6]);
        assert_eq!(&l[12..14], &[3, 4]);
        assert_eq!(&l[0x120..0x124], &[0x3c, 0x7c, 0x3f, 0x10]);
        assert_eq!(&l[0x108..0x10a], &[0x11, 0x22]);
    }
    #[test]
    fn malformed_record_cannot_overrun_logical_map() {
        let mut p = [0xff; PHYSICAL_SIZE];
        p[..4].copy_from_slice(&[0xef, 0xfe, 1, 2]);
        assert_eq!(decode(&p, &mut [0; LOGICAL_SIZE]), Err(Error::InvalidEfuse));
    }
    #[test]
    fn timeout_restores_bank_and_programming_ldo() {
        let mut io = Mock { stuck: true, ..Default::default() };
        io.write32(0x34, 0x1234);
        io.write8(0x29, 0xa1);
        assert!(read_physical(&mut io, &mut [0; PHYSICAL_SIZE], 100_000).is_err());
        assert_eq!(io.read32(0x34), 0x1234);
        assert_eq!(io.read8(0x29), 0xa1);
        let transactions: std::vec::Vec<_> = io.writes.iter().filter(|&&(r, _, _)| r == 0x30).collect();
        assert!(!transactions.is_empty());
        assert!(transactions.iter().all(|&&(_, v, _)| v & (1 << 31) == 0));
    }
}
