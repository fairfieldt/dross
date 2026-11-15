//! What the phone says it is: one configuration at high speed with CDC-ACM for the console, CDC-ECM for the network link, or
//! both (`Class`). Two functions make a composite device: each starts with an interface association descriptor and the device
//! class is Miscellaneous/Common/IAD (EF/02/01), which macOS's AppleUSBCDCCompositeDevice matches ("CDCCompositeDevice Misc").
//! The k-th function has interfaces 2k and 2k+1 and endpoints 2k+1 OUT, 2k+1 IN and 2k+2 IN (notifications), so a one-function
//! device is laid out exactly as before.
//!
//! ECM over NCM: macOS 27 ships both, `AppleUserECM.dext` and `AppleUSBNCM.kext` (results/oneplus-6t/usb/macos-drivers.txt), Linux's
//! `cdc_ether` is everywhere, and ECM is one frame per bulk transfer, with nothing to aggregate. Its driver matches an interface
//! of class 2/6 and finds the data interface through a union descriptor, so bDeviceClass 2 needs no association descriptor.
use alloc::{string::String, vec::Vec};

/// pid.codes' test PIDs (0x0001-0x0010), for private development. Hosts bind both functions by class, so these only name the
/// device; the console has its own so a host never takes one function's cached descriptors for the other's.
pub const VENDOR: u16 = 0x1209;
pub const PRODUCT: u16 = 0x0001;
pub const PRODUCT_CONSOLE: u16 = 0x0002;
pub const PRODUCT_CONSOLE_AND_NETWORK: u16 = 0x0003;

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

/// The device's address when the machine has no usable serial number (`usable_serial`).
pub const DEVICE_MAC: [u8; 6] = [0x02, 0x64, 0x72, 0x6f, 0x73, 0x73];

/// A serial number a descriptor can carry: 1 to 32 ASCII letters and digits.
pub fn usable_serial(serial: &str) -> bool {
    (1..=32).contains(&serial.len()) && serial.bytes().all(|b| b.is_ascii_alphanumeric())
}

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
    /// Both ends' addresses from the machine's serial number, so two phones on one host have different ones and each
    /// keeps its own across boots: the device's is 02 and five bytes of the serial's FNV-1a hash, the host's the same with
    /// 06 (`from_device`). The host finds the phone's link-local address from the host address it is given
    /// (dross/phone/usb_host.py `phone_ip6`). None for a serial a descriptor can't carry.
    pub fn from_serial(serial: &str) -> Option<Macs> {
        if !usable_serial(serial) {
            return None;
        }
        let hash = serial.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3));
        let b = hash.to_be_bytes();
        Macs::from_device([0x02, b[0], b[1], b[2], b[3], b[4]])
    }
    /// From the serial number, or the fixed DEVICE_MAC pair without a usable one.
    pub fn for_machine(serial: Option<&str>) -> Macs {
        serial.and_then(Macs::from_serial).unwrap_or_else(|| Macs::from_device(DEVICE_MAC).unwrap())
    }
}

/// A function the configuration carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// CDC Ethernet Networking Control Model: frames to and from netd.
    Ecm,
    /// CDC Abstract Control Model, a serial port: the kernel log as text to the host.
    Acm,
}

/// SET_LINE_CODING's data stage and GET_LINE_CODING's reply (CDC PSTN 1.2 table 17).
pub const LINE_CODING_BYTES: usize = 7;
/// 115200 8N1, Linux f_acm's default line coding (`acm_bind`). A USB serial port has no baud rate; the host only reads it back.
pub const LINE_CODING: [u8; LINE_CODING_BYTES] = [0x00, 0xc2, 0x01, 0x00, 0, 0, 8];

/// Where the k-th function sits: its interfaces and endpoint addresses, and the physical endpoints the controller numbers them by
/// (OUT n is 2n, IN n is 2n + 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ports {
    pub control_interface: u16,
    pub data_interface: u16,
    pub bulk_out_address: u16,
    pub bulk_in_address: u16,
    pub notify_address: u16,
    pub bulk_out: u8,
    pub bulk_in: u8,
    pub notify: u8,
}

pub const fn ports(k: usize) -> Ports {
    let bulk = 2 * k as u16 + 1;
    let notify = bulk + 1;
    Ports {
        control_interface: 2 * k as u16,
        data_interface: 2 * k as u16 + 1,
        bulk_out_address: bulk,
        bulk_in_address: 0x80 | bulk,
        notify_address: 0x80 | notify,
        bulk_out: 2 * bulk as u8,
        bulk_in: 2 * bulk as u8 + 1,
        notify: 2 * notify as u8 + 1,
    }
}

pub struct Identity {
    pub functions: Vec<Class>,
    pub manufacturer: &'static str,
    pub product: &'static str,
    pub macs: Macs,
    /// The machine's own serial number, if it has one: the serial string then, so a host can tell two of these
    /// apart. Without one the string is the device address, which every phone shares.
    pub serial: Option<String>,
}

impl Identity {
    pub fn new(macs: Macs) -> Identity {
        Identity { functions: alloc::vec![Class::Ecm], manufacturer: "dross", product: "dross USB Ethernet", macs, serial: None }
    }
    /// The serial console. The MACs only name it: the serial number is the device address, as for the network function.
    pub fn console(macs: Macs) -> Identity {
        Identity { functions: alloc::vec![Class::Acm], manufacturer: "dross", product: "dross console", macs, serial: None }
    }
    /// The console at interfaces 0 and 1, as it is alone, and the network at 2 and 3.
    pub fn console_and_network(macs: Macs) -> Identity {
        Identity {
            functions: alloc::vec![Class::Acm, Class::Ecm],
            manufacturer: "dross",
            product: "dross console and network",
            macs,
            serial: None,
        }
    }
    /// With the machine's serial number as the serial string, if it is one a descriptor can carry: 1 to 32 ASCII
    /// letters and digits. Anything else leaves the device address there.
    pub fn with_serial(mut self, serial: Option<&str>) -> Identity {
        self.serial = serial.filter(|s| usable_serial(s)).map(String::from);
        self
    }
    pub fn product_id(&self) -> u16 {
        match self.functions.as_slice() {
            [Class::Acm] => PRODUCT_CONSOLE,
            [Class::Ecm] => PRODUCT,
            _ => PRODUCT_CONSOLE_AND_NETWORK,
        }
    }
    pub fn interfaces(&self) -> u16 {
        2 * self.functions.len() as u16
    }
    pub fn device(&self) -> [u8; 18] {
        let word = |value: u16| value.to_le_bytes();
        let (bcd, vendor, product, release) = (word(0x0200), word(VENDOR), word(self.product_id()), word(0x0100));
        // One function: the CDC class at the device. More: IADs, so Miscellaneous/Common/IAD.
        let (class, subclass, protocol) = if self.functions.len() > 1 { (0xef, 2, 1) } else { (2, 0, 0) };
        [
            18,
            1,
            bcd[0],
            bcd[1],
            class,
            subclass,
            protocol,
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
    pub fn configuration(&self) -> Vec<u8> {
        // Bus powered at 500 mA, the limit the bootloader leaves on the charger.
        let mut bytes = alloc::vec![9, 2, 0, 0, self.interfaces() as u8, CONFIGURATION as u8, 0, 0x80, 250];
        let composite = self.functions.len() > 1;
        for (k, class) in self.functions.iter().enumerate() {
            let p = ports(k);
            if composite {
                // Linux f_acm's and f_ecm's association descriptors: the function's class, subclass and protocol.
                let (subclass, protocol) = match class {
                    Class::Acm => (2, 1),
                    Class::Ecm => (6, 0),
                };
                bytes.extend_from_slice(&[8, 0x0b, p.control_interface as u8, 2, 2, subclass, protocol, 0]);
            }
            match class {
                Class::Acm => bytes.extend_from_slice(&acm(p)),
                Class::Ecm => bytes.extend_from_slice(&ecm(p)),
            }
        }
        let total = (bytes.len() as u16).to_le_bytes();
        bytes[2..4].copy_from_slice(&total);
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
            STRING_SERIAL => self.serial.clone().unwrap_or_else(|| hex(&self.macs.device)),
            STRING_MAC if self.functions.contains(&Class::Ecm) => hex(&self.macs.host),
            _ => return None,
        };
        let mut bytes = alloc::vec![0, 3];
        bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        bytes[0] = bytes.len() as u8;
        Some(bytes)
    }
}

/// Linux f_acm's descriptors (`acm_control_interface_desc` through `acm_hs_out_desc`). AppleUSBACM's AppleUSBACMControl1 matches
/// interface class 2/2/1 and AppleUSBACMData0 class 10/0.
fn acm(p: Ports) -> [u8; 58] {
    let bulk = (BULK_PACKET as u16).to_le_bytes();
    let (control, data) = (p.control_interface as u8, p.data_interface as u8);
    #[rustfmt::skip]
    let bytes = [
        // Communications interface: CDC, Abstract Control Model, AT commands (V.250), as f_acm.
        9, 4, control, 0, 1, 2, 2, 1, 0,
        5, 0x24, 0, 0x10, 0x01,
        // Call management: none by the device, and the data interface.
        5, 0x24, 1, 0, data,
        // ACM: line coding and serial state requests (USB_CDC_CAP_LINE), as f_acm.
        4, 0x24, 2, 0x02,
        5, 0x24, 6, control, data,
        7, 5, p.notify_address as u8, 3, NOTIFY_PACKET as u8, 0, NOTIFY_INTERVAL,
        // Data interface: the two bulk endpoints, with no alternate setting.
        9, 4, data, 0, 2, 10, 0, 0, 0,
        7, 5, p.bulk_in_address as u8, 2, bulk[0], bulk[1], 0,
        7, 5, p.bulk_out_address as u8, 2, bulk[0], bulk[1], 0,
    ];
    bytes
}

/// Linux f_ecm's descriptors. AppleUserECM matches interface class 2/6 and finds the data interface through the union.
fn ecm(p: Ports) -> [u8; 71] {
    let bulk = (BULK_PACKET as u16).to_le_bytes();
    let segment = MAX_SEGMENT.to_le_bytes();
    let (control, data) = (p.control_interface as u8, p.data_interface as u8);
    #[rustfmt::skip]
    let bytes = [
        // Communications interface: CDC, Ethernet Networking Control Model.
        9, 4, control, 0, 1, 2, 6, 0, 0,
        5, 0x24, 0, 0x10, 0x01,
        5, 0x24, 6, control, data,
        // Ethernet: no statistics, no multicast or power filters. Asking for fewer requests means fewer to answer.
        13, 0x24, 15, STRING_MAC, 0, 0, 0, 0, segment[0], segment[1], 0, 0, 0,
        7, 5, p.notify_address as u8, 3, NOTIFY_PACKET as u8, 0, NOTIFY_INTERVAL,
        // Data interface: no endpoints by default, the two bulk endpoints in alternate setting 1.
        9, 4, data, 0, 0, 10, 0, 0, 0,
        9, 4, data, 1, 2, 10, 0, 0, 0,
        7, 5, p.bulk_in_address as u8, 2, bulk[0], bulk[1], 0,
        7, 5, p.bulk_out_address as u8, 2, bulk[0], bulk[1], 0,
    ];
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_machines_serial_number_is_the_serial_string_and_anything_else_leaves_the_address() {
        let text = |identity: &Identity| -> String {
            let bytes = identity.string(STRING_SERIAL).unwrap();
            char::decode_utf16(bytes[2..].chunks(2).map(|p| u16::from_le_bytes([p[0], p[1]]))).map(Result::unwrap).collect()
        };
        let macs = || Macs::from_device(DEVICE_MAC).unwrap();
        let address = text(&Identity::console(macs()));
        assert_eq!(text(&Identity::console(macs()).with_serial(Some("3563e30d"))), "3563e30d");
        assert_eq!(text(&Identity::console_and_network(macs()).with_serial(Some("26f89353"))), "26f89353");
        for refused in [None, Some(""), Some("has space"), Some("semi;colon"), Some("0123456789012345678901234567890123")] {
            assert_eq!(text(&Identity::console(macs()).with_serial(refused)), address, "{refused:?}");
        }
    }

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
        // Each phone its own pair, the same at every boot, the fixed pair only without a usable serial.
        let six = Macs::for_machine(Some("3563e30d"));
        let six_t = Macs::for_machine(Some("26f89353"));
        assert_ne!(six.device, six_t.device);
        assert_ne!(six.host, six_t.host);
        assert_eq!(six, Macs::for_machine(Some("3563e30d")));
        assert_eq!((six.device[0], six.host[0]), (0x02, 0x06));
        assert_eq!(six.device[1..], six.host[1..]);
        assert_eq!(Macs::for_machine(None), Macs::from_device(DEVICE_MAC).unwrap());
        assert_eq!(Macs::for_machine(Some("not a serial")), Macs::from_device(DEVICE_MAC).unwrap());
        // dross/phone/test_usb_host.py checks the host side derives the same address.
        assert_eq!(six.device, [0x02, 0xba, 0x00, 0x4d, 0x7b, 0x61]);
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
