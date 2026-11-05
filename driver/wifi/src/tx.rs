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
        // The private stop path emits this exact legacy, unprotected reason3
        // station-leaving frame. Do not open other management subtypes/flags.
        0xc0 => fc == 0x00c0 && frame.len() == 26 && frame[24..26] == [3, 0]
            && frame[4..10] == frame[16..22]
            && [4, 10].into_iter().all(|offset| frame[offset] & 1 == 0
                && frame[offset..offset + 6].iter().any(|&byte| byte != 0)),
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
    #[test]
    fn actual_station_leaving_frame_matches_linux_descriptor_oracle() {
        let peer = crate::station::Peer { own: [2, 0, 0, 0, 0, 1], bssid: [2, 0, 0, 0, 0, 2] };
        for sequence in [0, 15, 4095] {
            let mut frame = [0; 26];
            assert_eq!(peer.deauthentication(&mut frame, sequence), Ok(26));
            assert_eq!(&frame[..2], &[0xc0, 0]);
            assert_eq!(&frame[24..], &[3, 0]);
            let descriptor = descriptors(&frame, 0x100000).unwrap();
            let mut oracle = [0; HEADER_SIZE];
            unsafe { deck_tx_descriptor_oracle(oracle.as_mut_ptr(), 26, 0) };
            assert_eq!(descriptor.packet, oracle);
            assert_eq!(&descriptor.buffer[..4], &[48, 0, 1, 0]);
            assert_eq!(&descriptor.buffer[8..10], &[26, 0]);
            assert_eq!(&descriptor.buffer[12..16], &0x100030u32.to_le_bytes());
            assert!(descriptors(&frame, 0xffff_fff0).is_err());
        }
    }
    #[test]
    fn rejects_malformed_or_other_leaving_frames() {
        let peer = crate::station::Peer { own: [2, 0, 0, 0, 0, 1], bssid: [2, 0, 0, 0, 0, 2] };
        let mut frame = [0; 26];
        peer.deauthentication(&mut frame, 42).unwrap();
        for length in 0..26 { assert!(descriptors(&frame[..length], 0x100000).is_err()); }
        let mut extended = [0; 27];
        extended[..26].copy_from_slice(&frame);
        assert!(descriptors(&extended, 0x100000).is_err());
        for control in [0x00c1u16, 0x01c0, 0x02c0, 0x04c0, 0x08c0, 0x10c0, 0x20c0, 0x40c0, 0x80c0, 0x00a0] {
            let mut invalid = frame;
            invalid[..2].copy_from_slice(&control.to_le_bytes());
            assert!(descriptors(&invalid, 0x100000).is_err());
        }
        for reason in [0u16, 2, 0x103] {
            let mut invalid = frame;
            invalid[24..26].copy_from_slice(&reason.to_le_bytes());
            assert!(descriptors(&invalid, 0x100000).is_err());
        }
        let mut invalid = frame; invalid[22] |= 1;
        assert!(descriptors(&invalid, 0x100000).is_err());
        let mut invalid = frame; invalid[16] ^= 4;
        assert!(descriptors(&invalid, 0x100000).is_err());
        let mut invalid = frame; invalid[4] |= 1;
        assert!(descriptors(&invalid, 0x100000).is_err());
        let mut invalid = frame; invalid[10..16].fill(0);
        assert!(descriptors(&invalid, 0x100000).is_err());
    }
}
