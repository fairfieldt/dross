// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2018-2019 Realtek Corporation
// Copyright(c) 2026 Tom Fairfield
//! Fixed6Mbps legacy TX descriptors from Linux rtw88 tx.c/tx.h and pci.c.
use crate::{Error, Result};
pub const HEADER_SIZE: usize = 48;
pub const QUEUE_COUNT: u16 = 8;
pub struct Descriptors {
    pub buffer: [u8; 16],
    pub packet: [u8; HEADER_SIZE],
}
/// Frames have no FCS. Software CCMP has already sealed protected data; the
/// security descriptor stays0 so the device cannot encrypt it a second time.
/// All frames use management queue18, fixed6Mbps/20MHz and hardware sequence0.
/// CCMP authenticates only Frag# from SequenceControl, so HW sequence assignment
/// preserves its MIC and supplies one sequence space for legacy data/management.
pub fn descriptors(frame: &[u8], iova: u64) -> Result<Descriptors> {
    if !(24..=2304).contains(&frame.len()) {
        return Err(Error::InvalidFrame);
    }
    let fc = u16::from_le_bytes(frame[..2].try_into().unwrap());
    if fc & 3 != 0 || fc & 0x8400 != 0 || frame[22] & 15 != 0 {
        return Err(Error::InvalidFrame);
    }
    let subtype = fc & 0x00fc;
    let valid = match subtype {
        0 | 0x40 | 0xb0 => fc & 0x4300 == 0,
        8 => fc & 0x0300 == 0x0100,
        _ => false,
    };
    if !valid {
        return Err(Error::InvalidFrame);
    }
    let address = u32::try_from(iova).map_err(|_| Error::InvalidAddress(u32::MAX))?;
    if iova.checked_add((HEADER_SIZE + frame.len()) as u64).is_none_or(|end| end > 1 << 32) {
        return Err(Error::InvalidAddress(address));
    }
    let size = frame.len() as u16;
    let mut packet = [0; HEADER_SIZE];
    let words = [
        size as u32 | (48 << 16) | (1 << 26) | (1 << 31) | (((frame[4] & 1 != 0) as u32) << 24),
        (18 << 8) | (7 << 16),
        0,
        (1 << 8) | (1 << 10),
        4,
        0,
        0,
        0,
        1 << 15,
        0,
        0,
        0,
    ];
    for (out, word) in packet.chunks_exact_mut(4).zip(words) {
        out.copy_from_slice(&word.to_le_bytes());
    }
    let mut buffer = [0; 16];
    buffer[..2].copy_from_slice(&(HEADER_SIZE as u16).to_le_bytes());
    buffer[2..4].copy_from_slice(&((HEADER_SIZE + frame.len()).div_ceil(128) as u16).to_le_bytes());
    buffer[4..8].copy_from_slice(&address.to_le_bytes());
    buffer[8..10].copy_from_slice(&size.to_le_bytes());
    buffer[12..16].copy_from_slice(&(address + HEADER_SIZE as u32).to_le_bytes());
    Ok(Descriptors { buffer, packet })
}
#[cfg(test)]
mod tests {
    use super::*;
    unsafe extern "C" {
        fn deck_tx_descriptor_oracle(out: *mut u8, len: u16, multicast: u8);
    }
    #[test]
    fn descriptors_match_the_unchanged_linux_writer_and_bound_dma() {
        for control in [0x0000u16, 0x0040, 0x00b0, 0x0108, 0x4108] {
            for group in [false, true] {
                for length in [24usize, 80, 81, 128, 1500, 2304] {
                    let mut frame = alloc::vec![0;length];
                    frame[..2].copy_from_slice(&control.to_le_bytes());
                    frame[4] = if group { 255 } else { 2 };
                    let desc = descriptors(&frame, 0x100000).unwrap();
                    let mut oracle = [0; 48];
                    unsafe { deck_tx_descriptor_oracle(oracle.as_mut_ptr(), length as u16, group as u8) };
                    assert_eq!(desc.packet, oracle);
                    assert_eq!(
                        u16::from_le_bytes(desc.buffer[2..4].try_into().unwrap()) as usize,
                        (48 + length).div_ceil(128)
                    );
                    assert_eq!(&desc.buffer[4..8], &0x100000u32.to_le_bytes());
                    assert_eq!(&desc.buffer[12..16], &0x100030u32.to_le_bytes());
                    assert!(descriptors(&frame, 0xffff_fff0).is_err());
                }
            }
        }
        let mut frame = [0; 30];
        frame[0] = 0xb0;
        frame[1] = 0x40;
        assert!(descriptors(&frame, 0x100000).is_err());
        frame[1] = 0;
        frame[22] = 1;
        assert!(descriptors(&frame, 0x100000).is_err());
    }
}
