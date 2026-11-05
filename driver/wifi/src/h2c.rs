// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2018-2019 Realtek Corporation
// Copyright(c) 2026 Tom Fairfield
//! RTL8822C 3081 H2C packet encoding from rtw88/fw.h, fw.c, tx.c, pci.c.
use crate::{Error, Result};
pub const PACKET_SIZE: usize = 32;
pub const DESCRIPTOR_SIZE: usize = 48;
pub const QUEUE_COUNT: u16 = 4;
/// The legacy 8-byte mailbox transport is distinct from packet H2C. Linux
/// writes the extension first, then the low word, and rotates four mailboxes.
pub fn mailbox(io: &mut impl crate::Io, next: &mut u8, command: u8, payload: &[u8], deadline: u64) -> Result<()> {
    if *next >= 4 || payload.len() > 7 || io.now_us() >= deadline {
        return Err(Error::InvalidConfiguration);
    }
    crate::poll8(io, 0x01cc, 1 << *next, 0, 3000, deadline)?;
    let mut bytes = [0; 8];
    bytes[0] = command;
    bytes[1..1 + payload.len()].copy_from_slice(payload);
    io.write32(0x01f0 + *next as u16 * 4, u32::from_le_bytes(bytes[4..8].try_into().unwrap()));
    io.write32(0x01d0 + *next as u16 * 4, u32::from_le_bytes(bytes[..4].try_into().unwrap()));
    *next = (*next + 1) % 4;
    Ok(())
}
pub fn wait_consumed(io: &mut impl crate::Io, producer: u16, deadline: u64) -> Result<()> {
    if producer >= QUEUE_COUNT {
        return Err(Error::InvalidConfiguration);
    }
    crate::poll32(io, 0x132c, 0x0fff0000, (producer as u32) << 16, 50_000, deadline)
}
fn header(command: u16, size: u16, sequence: u16) -> [u8; PACKET_SIZE] {
    let mut packet = [0; PACKET_SIZE];
    packet[0] = 1;
    packet[1] = 0xff;
    packet[2..4].copy_from_slice(&command.to_le_bytes());
    packet[4..6].copy_from_slice(&size.to_le_bytes());
    packet[6..8].copy_from_slice(&sequence.to_le_bytes());
    packet
}
/// Reserved firmware TX buffer delta for the unchanged RTL8822C FIFO layout:
/// 24 H2C info + 8 static info + 8 H2CQ + 0 CPU instruction + 16 driver pages.
pub fn general_info(sequence: u16) -> [u8; PACKET_SIZE] {
    let mut packet = header(0x0d, 12, sequence);
    packet[10] = 56;
    packet
}
pub fn phydm_info(sequence: u16, rfe: u8, cut: u8, paths: u8) -> Result<[u8; PACKET_SIZE]> {
    if rfe > 6 || !(1..=2).contains(&paths) {
        return Err(Error::InvalidConfiguration);
    }
    let mut packet = header(0x11, 16, sequence);
    packet[8] = rfe;
    packet[9] = if paths == 2 { 2 } else { 4 }; // upstream enum FW_RF_2T2R / FW_RF_1T1R
    packet[10] = cut;
    let antennas = (1 << paths) - 1;
    packet[11] = antennas | (antennas << 4);
    Ok(packet)
}
/// H2C is a host-to-firmware packet, not an 802.11 transmission. Match
/// rtw_tx_write_data_h2c_get's size-only packet info and PCI queue selector19.
pub fn descriptors(iova: u64) -> Result<([u8; 16], [u8; DESCRIPTOR_SIZE])> {
    let address = u32::try_from(iova).map_err(|_| Error::InvalidAddress(u32::MAX))?;
    let end = iova.checked_add((DESCRIPTOR_SIZE + PACKET_SIZE) as u64).ok_or(Error::InvalidAddress(address))?;
    if end > 1 << 32 {
        return Err(Error::InvalidAddress(address));
    }
    let mut buffer = [0; 16];
    buffer[0..2].copy_from_slice(&(DESCRIPTOR_SIZE as u16).to_le_bytes());
    buffer[2..4].copy_from_slice(&1u16.to_le_bytes()); // one 128-byte packet segment, no BCN OWN
    buffer[4..8].copy_from_slice(&address.to_le_bytes());
    buffer[8..10].copy_from_slice(&(PACKET_SIZE as u16).to_le_bytes());
    buffer[12..16].copy_from_slice(&(address + DESCRIPTOR_SIZE as u32).to_le_bytes());
    let mut packet = [0; DESCRIPTOR_SIZE];
    packet[..4].copy_from_slice(&(PACKET_SIZE as u32).to_le_bytes());
    packet[4..8].copy_from_slice(&(19u32 << 8).to_le_bytes());
    Ok((buffer, packet))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn startup_h2c_fields_match_deck_layout_and_do_not_request_an_rf_queue() {
        assert_eq!(&general_info(0)[..12], &[1, 255, 13, 0, 12, 0, 0, 0, 0, 0, 56, 0]);
        assert_eq!(&phydm_info(1, 5, 3, 2).unwrap()[..16], &[1, 255, 17, 0, 16, 0, 1, 0, 5, 2, 3, 0x33, 0, 0, 0, 0]);
        let (buffer, packet) = descriptors(0x10_0000).unwrap();
        assert_eq!(&buffer, &[48, 0, 1, 0, 0, 0, 16, 0, 32, 0, 0, 0, 48, 0, 16, 0]);
        assert_eq!(&packet[..8], &[32, 0, 0, 0, 0, 19, 0, 0]);
        assert!(packet[8..].iter().all(|&byte| byte == 0));
        assert!(descriptors(0xffff_fff0).is_err());
        assert!(phydm_info(0, 5, 3, 3).is_err());
    }
    #[test]
    fn queue_completion_is_bounded_and_validates_the_consumer_index() {
        use crate::{test_io::Mock, Io};
        let mut io = Mock::default();
        assert!(wait_consumed(&mut io, 4, 100).is_err());
        assert!(wait_consumed(&mut io, 1, 100).is_err());
        assert!(io.now_us() <= 110);
        io.write32(0x132c, 0x10001);
        assert_eq!(wait_consumed(&mut io, 1, 1000), Ok(()));
    }
}
