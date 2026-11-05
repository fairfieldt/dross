// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2018-2019 Realtek Corporation
// Copyright(c) 2026 Tom Fairfield
//! RTL8822C receive descriptors and bounded passive beacon decoding.
use crate::{Error, Result};
#[derive(Debug)]
pub struct Packet<'a> {
    pub bytes: &'a [u8],
    pub phy: &'a [u8],
    pub rate: u8,
    pub bandwidth: u8,
    pub firmware: bool,
    pub decrypted: bool,
    pub channel: Option<u8>,
    pub signal_dbm: Option<i8>,
}
fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}
pub fn packet(buffer: &[u8]) -> Result<Packet<'_>> {
    if buffer.len() < 24 {
        return Err(Error::Truncated);
    }
    let w0 = word(buffer, 0);
    if w0 & 0xc000 != 0 {
        return Err(Error::Checksum);
    }
    let length = (w0 & 0x3fff) as usize;
    let driver = ((w0 >> 16) & 15) as usize * 8;
    let shift = ((w0 >> 24) & 3) as usize;
    let start = 24 + shift;
    let phy = buffer.get(start..start + driver).ok_or(Error::Truncated)?;
    let bytes = buffer.get(start + driver..start + driver + length).ok_or(Error::Truncated)?;
    Ok(Packet {
        bytes,
        phy,
        rate: (word(buffer, 12) & 0x7f) as u8,
        bandwidth: ((word(buffer, 16) >> 4) & 3) as u8,
        firmware: word(buffer, 8) & (1 << 28) != 0,
        decrypted: w0 & (1 << 27) == 0 && w0 & (7 << 20) != 0,
        channel: if w0 & (1 << 26) != 0 && phy.first().is_some_and(|page| page & 15 <= 1) {
            phy.get(6).copied().filter(|channel| *channel != 0)
        } else {
            None
        },
        signal_dbm: if w0 & (1 << 26) != 0 && phy.len() >= 3 && phy[0] & 15 == 1 {
            let signal = (phy[1].max(phy[2]) as i16 - 110).max(-120);
            if signal <= 0 {
                Some(signal as i8)
            } else {
                None
            }
        } else {
            None
        },
    })
}
#[derive(Debug)]
pub struct Beacon<'a> {
    pub bssid: [u8; 6],
    pub ssid: &'a [u8],
    pub channel: Option<u8>,
    pub interval: u16,
    pub capability: u16,
    pub rsn: Option<&'a [u8]>,
    pub rsnxe: Option<&'a [u8]>,
    pub rates: &'a [u8],
    pub extended_rates: &'a [u8],
}
/// A received MPDU without FCS. Reject malformed/truncated information elements
/// instead of letting an AP-provided length cross the received packet boundary.
pub fn beacon(bytes: &[u8]) -> Result<Option<Beacon<'_>>> {
    if bytes.len() < 24 {
        return Err(Error::Truncated);
    }
    let control = u16::from_le_bytes(bytes[..2].try_into().unwrap());
    if control & 0x00fc != 0x0080 && control & 0x00fc != 0x0050 {
        return Ok(None);
    }
    if control & 0xc703 != 0 || bytes.len() < 36 {
        return Err(Error::Truncated);
    }
    if bytes[22] & 15 != 0 || bytes[10..16] != bytes[16..22] {
        return Err(Error::InvalidFrame);
    }
    let mut ssid = None;
    let mut channel = None;
    let mut rsn = None;
    let mut rsnxe = None;
    let mut rates = None;
    let mut extended_rates = None;
    let mut pos = 36;
    while pos < bytes.len() {
        let id = *bytes.get(pos).ok_or(Error::Truncated)?;
        let length = *bytes.get(pos + 1).ok_or(Error::Truncated)? as usize;
        let value = bytes.get(pos + 2..pos + 2 + length).ok_or(Error::Truncated)?;
        match id {
            0 => {
                if length > 32 || ssid.is_some() {
                    return Err(Error::InvalidFrame);
                }
                ssid = Some(value)
            }
            3 if length == 1 => channel = Some(value[0]),
            1 => {
                if !(1..=8).contains(&length) || rates.is_some() {
                    return Err(Error::InvalidFrame);
                }
                rates = Some(value);
            }
            50 => {
                if extended_rates.is_some() {
                    return Err(Error::InvalidFrame);
                }
                extended_rates = Some(value);
            }
            48 => {
                if rsn.is_some() {
                    return Err(Error::InvalidFrame);
                }
                rsn = Some(value);
            }
            244 => {
                if value.is_empty() || rsnxe.is_some() {
                    return Err(Error::InvalidFrame);
                }
                rsnxe = Some(value);
            }
            61 if length >= 1 && channel.is_none() => channel = Some(value[0]),
            _ => {}
        }
        pos += 2 + length;
    }
    Ok(Some(Beacon {
        bssid: bytes[16..22].try_into().unwrap(),
        ssid: ssid.unwrap_or(&[]),
        channel,
        interval: u16::from_le_bytes(bytes[32..34].try_into().unwrap()),
        capability: u16::from_le_bytes(bytes[34..36].try_into().unwrap()),
        rsn,
        rsnxe,
        rates: rates.unwrap_or(&[]),
        extended_rates: extended_rates.unwrap_or(&[]),
    }))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn descriptor_offsets_are_checked_before_slicing() {
        let mut b = [0u8; 128];
        b[..4].copy_from_slice(&(32u32 | (4 << 16) | (2 << 24)).to_le_bytes());
        b[3] |= 4; // PHYST
        b[26] = 1;
        b[27] = 60;
        b[28] = 55;
        b[32] = 48;
        b[58] = 0x80;
        let p = packet(&b).unwrap();
        assert_eq!(p.channel, Some(48));
        assert_eq!(p.signal_dbm, Some(-50));
        assert_eq!(p.phy.len(), 32);
        assert_eq!(p.bytes.len(), 32);
        assert_eq!(p.bytes[0], 0x80);
        assert!(packet(&b[..89]).is_err());
        b[1] |= 0x40;
        assert_eq!(packet(&b).unwrap_err(), Error::Checksum);
    }
    #[test]
    fn beacon_information_elements_are_bounded() {
        let mut b = std::vec![0u8;36];
        b[0] = 0x80;
        b[16..22].copy_from_slice(&[2, 3, 4, 5, 6, 7]);
        b[10..16].copy_from_slice(&[2, 3, 4, 5, 6, 7]);
        b[32] = 100;
        b.extend_from_slice(&[0, 4, b'd', b'e', b'c', b'k', 3, 1, 48, 48, 2, 1, 0]);
        let result = beacon(&b).unwrap().unwrap();
        assert_eq!(result.ssid, b"deck");
        assert_eq!(result.channel, Some(48));
        assert_eq!(result.interval, 100);
        assert!(result.rsn.is_some());
        b.push(0);
        assert!(beacon(&b).is_err());
    }
}
