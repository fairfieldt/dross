//! What the phone says it is. One configuration with one CDC-ECM function, at high speed.
//!
//! ECM over NCM: macOS 27 ships both, `AppleUserECM.dext` and `AppleUSBNCM.kext` (results/oneplus-6t/usb/macos-drivers.txt), Linux's
//! `cdc_ether` is everywhere, and ECM is one frame per bulk transfer, with nothing to aggregate. Its driver matches an interface
//! of class 2/6 and finds the data interface through a union descriptor, so bDeviceClass 2 needs no association descriptor.
use alloc::{string::String, vec::Vec};

/// pid.codes' test PID, for private development. Hosts bind ECM by class, so this only names the device.
pub const VENDOR: u16 = 0x1209;
pub const PRODUCT: u16 = 0x0001;

pub const EP0_PACKET: u32 = 64;
pub const BULK_PACKET: u32 = 512;
pub const NOTIFY_PACKET: u32 = 16;
/// 2^(9-1) microframes, 32 ms, as Linux's f_ecm: notifications are rare.
pub const NOTIFY_INTERVAL: u8 = 9;
pub const CONTROL_INTERFACE: u16 = 0;
pub const DATA_INTERFACE: u16 = 1;
pub const ADDRESS_BULK_OUT: u16 = 0x01;
pub const ADDRESS_BULK_IN: u16 = 0x81;
pub const ADDRESS_NOTIFY: u16 = 0x82;
pub const CONFIGURATION: u16 = 1;
/// The frame size, which excludes the CRC.
const MAX_SEGMENT: u16 = 1514;
const STRING_MANUFACTURER: u8 = 1;
const STRING_PRODUCT: u8 = 2;
const STRING_SERIAL: u8 = 3;
const STRING_MAC: u8 = 4;

pub const DEVICE_MAC: [u8; 6] = [0x02, 0x64, 0x72, 0x6f, 0x73, 0x73];

/// The two ends of the cable. They differ, and stay the same across boots: macOS keeps a network service per adapter, so a
/// new address each boot would lose whatever address the host was given [inference].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Macs {
    pub device: [u8; 6],
    pub host: [u8; 6],
}

impl Macs {
    /// The host's address is the device's with one more locally administered bit set. None unless the device's is unicast and
    /// locally administered with that bit clear.
    pub fn from_device(device: [u8; 6]) -> Option<Macs> {
        if device[0] & 0x07 != 0x02 {
            return None;
        }
        let mut host = device;
        host[0] |= 0x04;
        Some(Macs { device, host })
    }
}

pub struct Identity {
    pub manufacturer: &'static str,
    pub product: &'static str,
    pub macs: Macs,
}

impl Identity {
    pub fn new(macs: Macs) -> Identity {
        Identity { manufacturer: "dross", product: "dross USB Ethernet", macs }
    }
    pub fn device(&self) -> [u8; 18] {
        let word = |value: u16| value.to_le_bytes();
        let (bcd, vendor, product, release) = (word(0x0200), word(VENDOR), word(PRODUCT), word(0x0100));
        [
            18,
            1,
            bcd[0],
            bcd[1],
            2,
            0,
            0,
            EP0_PACKET as u8,
            vendor[0],
            vendor[1],
            product[0],
            product[1],
            release[0],
            release[1],
            STRING_MANUFACTURER,
            STRING_PRODUCT,
            STRING_SERIAL,
            1,
        ]
    }
    pub fn configuration(&self) -> [u8; 80] {
        let bulk = (BULK_PACKET as u16).to_le_bytes();
        let segment = MAX_SEGMENT.to_le_bytes();
        #[rustfmt::skip]
        let bytes = [
            // Bus powered at 500 mA, the limit the bootloader leaves on the charger.
            9, 2, 80, 0, 2, CONFIGURATION as u8, 0, 0x80, 250,
            // Communications interface: CDC, Ethernet Networking Control Model.
            9, 4, CONTROL_INTERFACE as u8, 0, 1, 2, 6, 0, 0,
            5, 0x24, 0, 0x10, 0x01,
            5, 0x24, 6, CONTROL_INTERFACE as u8, DATA_INTERFACE as u8,
            // Ethernet: no statistics, no multicast or power filters. Asking for fewer requests means fewer to answer.
            13, 0x24, 15, STRING_MAC, 0, 0, 0, 0, segment[0], segment[1], 0, 0, 0,
            7, 5, ADDRESS_NOTIFY as u8, 3, NOTIFY_PACKET as u8, 0, NOTIFY_INTERVAL,
            // Data interface: no endpoints by default, the two bulk endpoints in alternate setting 1.
            9, 4, DATA_INTERFACE as u8, 0, 0, 10, 0, 0, 0,
            9, 4, DATA_INTERFACE as u8, 1, 2, 10, 0, 0, 0,
            7, 5, ADDRESS_BULK_IN as u8, 2, bulk[0], bulk[1], 0,
            7, 5, ADDRESS_BULK_OUT as u8, 2, bulk[0], bulk[1], 0,
        ];
        bytes
    }
    /// String `index`, or None if there's no such string. iMACAddress names the host's end, as in Linux's f_ecm.
    pub fn string(&self, index: u8) -> Option<Vec<u8>> {
        let hex = |mac: &[u8; 6]| {
            let mut text = String::new();
            for byte in mac {
                for nibble in [byte >> 4, byte & 15] {
                    text.push(char::from_digit(nibble as u32, 16).unwrap().to_ascii_uppercase());
                }
            }
            text
        };
        let text = match index {
            0 => return Some(alloc::vec![4, 3, 0x09, 0x04]),
            STRING_MANUFACTURER => String::from(self.manufacturer),
            STRING_PRODUCT => String::from(self.product),
            STRING_SERIAL => hex(&self.macs.device),
            STRING_MAC => hex(&self.macs.host),
            _ => return None,
        };
        let mut bytes = alloc::vec![0, 3];
        bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        bytes[0] = bytes.len() as u8;
        Some(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_macs_are_locally_administered_unicast_and_distinct() {
        let macs = Macs::from_device(DEVICE_MAC).unwrap();
        for mac in [macs.device, macs.host] {
            assert_eq!(mac[0] & 3, 2, "{mac:02x?}");
        }
        assert_ne!(macs.device, macs.host);
        assert!(Macs::from_device([0x00, 1, 2, 3, 4, 5]).is_none());
        assert!(Macs::from_device([0x03, 1, 2, 3, 4, 5]).is_none());
        assert!(Macs::from_device([0x06, 1, 2, 3, 4, 5]).is_none());
    }

    #[test]
    fn the_mac_string_is_twelve_hex_digits_of_the_hosts_address() {
        let identity = Identity::new(Macs::from_device(DEVICE_MAC).unwrap());
        let string = identity.string(STRING_MAC).unwrap();
        assert_eq!(string[..2], [26, 3]);
        let text: alloc::vec::Vec<u8> = string[2..].chunks(2).map(|c| c[0]).collect();
        assert_eq!(text, b"066472 6F7373".iter().copied().filter(|c| *c != b' ').collect::<Vec<_>>());
    }
}
