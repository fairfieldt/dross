// SPDX-License-Identifier: GPL-2.0-only
//! What a USB-C port controller's registers say about the cable, and the PHY calibration tables.
use alloc::vec::Vec;

/// What a port's cable means for its USB controller.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Cable {
    pub present: bool,
    /// The plug is upside down: the SuperSpeed lanes swap.
    pub flipped: bool,
    /// We are the USB host of what is plugged in.
    pub host: bool,
    /// A lane pair carries USB 3: the lanes are not all DisplayPort, Thunderbolt or USB4.
    pub superspeed: bool,
}

impl Cable {
    /// From a CD3217's status (0x1a) and data status (0x5f) registers, as Linux's tipd reads them.
    pub fn decode(status: u32, data: u32) -> Self {
        let present = status & 1 != 0;
        let usb = data & (1 << 4 | 1 << 5) != 0;
        let host = present && usb && data & 1 << 7 == 0;
        Self {
            present,
            flipped: present && status & 1 << 4 != 0,
            host,
            // DisplayPort pin assignment D leaves one lane pair to USB 3, as a dock with a display output asks.
            superspeed: host && data & 1 != 0 && data & (1 << 16 | 1 << 23) == 0
                && (data & 1 << 8 == 0 || (data >> 10 & 3, data >> 5 & 1) == (1, 1)),
        }
    }
    pub fn encode(self) -> [u8; 1] {
        [self.present as u8 | (self.flipped as u8) << 1 | (self.host as u8) << 2 | (self.superspeed as u8) << 3]
    }
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let &[b] = bytes else { return None; };
        if b >> 4 != 0 { return None; }
        Some(Self { present: b & 1 != 0, flipped: b & 2 != 0, host: b & 4 != 0, superspeed: b & 8 != 0 })
    }
}

/// Offset, mask and value for each register a table adjusts.
pub type Table = Vec<(u32, u32, u32)>;

/// A table as the kernel passes it: the device tree property's big-endian words in hexadecimal.
/// Every offset must lie in a register window of `size` bytes.
pub fn table(text: &str, size: u64) -> Option<Table> {
    let text = text.as_bytes();
    if text.is_empty() || text.len() % 24 != 0 { return None; }
    let word = |digits: &[u8]| u32::from_str_radix(core::str::from_utf8(digits).ok()?, 16).ok();
    let mut out = Vec::new();
    for entry in text.chunks_exact(24) {
        let (offset, mask, value) = (word(&entry[..8])?, word(&entry[8..16])?, word(&entry[16..])?);
        if offset % 4 != 0 || offset as u64 + 4 > size { return None; }
        out.push((offset, mask, value));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cables() {
        let none = Cable::default();
        assert_eq!(Cable::decode(0, 0), none);
        // A stale orientation or data bit without a plug means nothing.
        assert_eq!(Cable::decode(1 << 4, 0x31), none);
        let hub = Cable { present: true, flipped: false, host: true, superspeed: true };
        assert_eq!(Cable::decode(1, 0x31), hub);
        assert_eq!(Cable::decode(1 | 1 << 4, 0x31), Cable { flipped: true, ..hub });
        // USB 2 only: host, with the lanes still set up for USB as Linux does.
        assert_eq!(Cable::decode(1, 0x11), hub);
        // Plugged into another host.
        assert_eq!(Cable::decode(1, 0x31 | 1 << 7), Cable { present: true, ..none });
        // Power only.
        assert_eq!(Cable::decode(1, 0), Cable { present: true, ..none });
        // DisplayPort, Thunderbolt or USB4 on the lanes: USB 2 remains.
        // hallow's Anker hub, as read on 2026-11-12: DisplayPort on two lanes (pin assignment D), USB 3 on two.
        assert_eq!(Cable::decode(0x108282ef, 0x80000571), hub);
        // The development host's cable on the other port: we are the device.
        assert_eq!(Cable::decode(0x1000b61d, 0x90000093), Cable { present: true, flipped: true, ..none });
        // DisplayPort on all four lanes (pin assignment C).
        assert_eq!(Cable::decode(1, 0x511), Cable { superspeed: false, ..hub });
        for bit in [8, 16, 23] {
            assert_eq!(Cable::decode(1, 0x31 | 1 << bit), Cable { superspeed: false, ..hub });
        }
        for byte in 0..16u8 {
            let cable = Cable::parse(&[byte]).unwrap();
            assert_eq!(cable.encode(), [byte]);
        }
        assert_eq!(Cable::parse(&[16]), None);
        assert_eq!(Cable::parse(&[]), None);
        assert_eq!(Cable::parse(&[1, 0]), None);
    }

    #[test]
    fn tables() {
        assert_eq!(table("00000a040000007c0000004000003ffcffffffff00000001", 0x4000),
            Some(alloc::vec![(0xa04, 0x7c, 0x40), (0x3ffc, !0, 1)]));
        assert_eq!(table("", 0x4000), None);
        assert_eq!(table("00000a040000007c000000", 0x4000), None);
        assert_eq!(table("000040000000007c00000040", 0x4000), None);
        assert_eq!(table("00000a050000007c00000040", 0x4000), None);
        assert_eq!(table("0000zz040000007c00000040", 0x4000), None);
    }
}
