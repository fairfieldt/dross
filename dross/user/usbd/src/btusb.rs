//! A USB Bluetooth controller's HCI function (Bluetooth Core Specification Vol 4 Part B, "H:2"), for the engines that
//! drive one: which interface it is, and how its packets travel. Commands go out as a class request on the default
//! pipe; events come in on the interrupt IN endpoint and ACL data on the bulk IN endpoint, both in packet-sized pieces
//! that `oscar_hci_link::Reassembler` joins; ACL data goes out on the bulk OUT endpoint, one HCI packet a transfer.
//! Synchronous (SCO) data on interface 1's isochronous endpoints is not carried: interface 1 stays at alternate 0, its
//! endpoints without bandwidth, as Linux's btusb leaves it until a voice link needs it.
//!
//! The function is the first interface of class e0/01/01 (wireless controller, RF, Bluetooth programming interface)
//! with an interrupt IN and a bulk pair, as Linux's btusb matches it (`USB_DEVICE_INFO(0xe0, 0x01, 0x01)` and
//! `USB_INTERFACE_INFO`), and the Alps modules Linux's hci_usb listed by ID ("non-standard id") whatever their class
//! says. The VAIO PCG-C1MSX's module, Alps 044e:3001, reports e0/01/01 on its device and its first two interfaces, and
//! fe/01/00 (DFU) on the third.
use crate::usb_config::{Configuration, EndpointDescriptor};

/// Devices taken whatever their class says: Linux's hci_usb `blacklist_ids`/`bluetooth_ids` entries for Alps.
const BY_ID: &[(u16, u16)] = &[(0x044e, 0x3001), (0x044e, 0x3002)];

/// The class triple of the HCI interface.
pub const CLASS: (u8, u8, u8) = (0xe0, 0x01, 0x01);

/// The HCI interface and its three endpoints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Function {
    pub interface: u8,
    pub events: EndpointDescriptor,
    pub acl_in: EndpointDescriptor,
    pub acl_out: EndpointDescriptor,
}

/// The device's HCI function in its configuration, if it has one.
pub fn find(vendor: u16, product: u16, config: &Configuration) -> Option<Function> {
    let by_id = BY_ID.contains(&(vendor, product));
    config.defaults().find_map(|i| {
        if i.triple() != CLASS && !(by_id && i.number == 0) {
            return None;
        }
        Some(Function { interface: i.number, events: i.interrupt_in()?, acl_in: i.bulk(true)?, acl_out: i.bulk(false)? })
    })
}

/// The setup packet of an HCI command of `len` bytes (Vol 4 Part B §2.2: bmRequestType 0x20, class, host to device;
/// bRequest 0; wValue 0; wIndex 0, as Linux's btusb sends it).
pub fn command_setup(len: usize) -> [u8; 8] {
    let [lo, hi] = (len as u16).to_le_bytes();
    [0x20, 0, 0, 0, 0, 0, lo, hi]
}

/// The smallest and largest HCI command: opcode and length, then up to 255 parameter bytes.
pub const MIN_COMMAND: usize = 3;
pub const MAX_COMMAND: usize = 3 + 255;

/// The controller's open ACL links, as the events passing through show them, so that the bulk IN endpoint is read
/// only while one is open: ACL data comes on nothing else, and the controller holds what it has until it is read.
/// An OHCI controller retries a bulk IN that is answered NAK all through every frame, so an idle radio kept read
/// would keep it reading memory (and the machine out of C3) for nothing; QEMU's OHCI, which has one transfer in
/// flight for the whole controller, would serve no other endpoint while one waits.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Links {
    handles: alloc::vec::Vec<u16>,
}

impl Links {
    /// More links than a controller of this kind can hold: past it, a handle isn't added (and reads go on).
    const MOST: usize = 16;

    pub fn open(&self) -> bool {
        !self.handles.is_empty()
    }

    /// An event from the controller: Connection Complete (ACL) and LE Connection Complete (both forms) open a link,
    /// Disconnection Complete closes it.
    pub fn event(&mut self, packet: &[u8]) {
        let handle = |at: usize| packet.get(at..at + 2).map(|h| u16::from_le_bytes([h[0], h[1]]) & 0x0fff);
        let opened = match packet {
            // Status, handle, address, link type 1 (ACL).
            [0x03, _, 0, ..] if packet.get(11) == Some(&1) => handle(3),
            // LE meta: subevent 0x01 or 0x0a (enhanced), status, handle.
            [0x3e, _, 0x01 | 0x0a, 0, ..] => handle(4),
            [0x05, _, 0, ..] => {
                if let Some(h) = handle(3) {
                    self.handles.retain(|&x| x != h);
                }
                None
            }
            _ => None,
        };
        if let Some(h) = opened
            && !self.handles.contains(&h)
            && self.handles.len() < Self::MOST
        {
            self.handles.push(h);
        }
    }

    /// A command to the controller: HCI_Reset ends every link.
    pub fn command(&mut self, packet: &[u8]) {
        if packet.starts_with(&[0x03, 0x0c]) {
            self.handles.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oscar_hci_link::{Kind, Reassembler};

    #[test]
    fn acl_links_follow_the_events_and_reset() {
        let mut l = Links::default();
        assert!(!l.open());
        // Connection Complete: a failed one, a SCO link, then an ACL link on handle 0x002a (flags bits ignored).
        let complete = |status: u8, handle: u16, link: u8| {
            alloc::vec![0x03, 11, status, handle as u8, (handle >> 8) as u8, 1, 2, 3, 4, 5, 6, link, 0]
        };
        l.event(&complete(0x04, 0x2a, 1));
        l.event(&complete(0, 0x2b, 0));
        assert!(!l.open());
        l.event(&complete(0, 0x102a, 1));
        assert!(l.open());
        // LE Connection Complete and LE Enhanced Connection Complete.
        l.event(&[0x3e, 19, 0x01, 0, 0x40, 0x00, 0, 0, 1, 2, 3, 4, 5, 6, 0x18, 0, 0, 0, 0x48, 0, 0]);
        l.event(&[0x3e, 31, 0x0a, 0, 0x41, 0x00]);
        // A failed disconnection leaves it; each success closes one.
        l.event(&[0x05, 4, 0x0c, 0x2a, 0, 0x13]);
        for h in [0x2a, 0x40, 0x41] {
            assert!(l.open());
            l.event(&[0x05, 4, 0, h, 0, 0x13]);
        }
        assert!(!l.open());
        // A SCO handle's disconnection and short events change nothing.
        l.event(&complete(0, 0x2c, 1));
        l.event(&[0x05, 4, 0, 0x2b, 0, 0x13]);
        l.event(&[0x03, 1, 0]);
        l.event(&[0x05]);
        assert!(l.open());
        // HCI_Reset ends them; other commands don't.
        l.command(&[0x01, 0x04, 5, 0x33, 0x8b, 0x9e, 8, 0]);
        assert!(l.open());
        l.command(&[0x03, 0x0c, 0]);
        assert!(!l.open());
    }

    /// A CSR BlueCore module as Linux's lsusb shows them: interface 0 with the interrupt IN (16 bytes, every 1 ms) and
    /// the bulk pair (64 bytes), interface 1 with two of its isochronous settings, and a DFU interface.
    const CSR: &[u8] = &[
        9, 2, 0, 0, 3, 1, 0, 0xc0, 0,
        9, 4, 0, 0, 3, 0xe0, 1, 1, 0,
        7, 5, 0x81, 3, 16, 0, 1,
        7, 5, 0x02, 2, 64, 0, 1,
        7, 5, 0x82, 2, 64, 0, 1,
        9, 4, 1, 0, 2, 0xe0, 1, 1, 0,
        7, 5, 0x03, 1, 0, 0, 1,
        7, 5, 0x83, 1, 0, 0, 1,
        9, 4, 1, 1, 2, 0xe0, 1, 1, 0,
        7, 5, 0x03, 1, 9, 0, 1,
        7, 5, 0x83, 1, 9, 0, 1,
        9, 4, 2, 0, 0, 0xfe, 1, 0, 0,
    ];

    #[test]
    fn the_hci_interface_and_its_endpoints() {
        let c = Configuration::parse(CSR).unwrap();
        let f = find(0x044e, 0x3001, &c).unwrap();
        assert_eq!(f.interface, 0);
        assert_eq!((f.events.address, f.events.max_packet, f.events.interval), (0x81, 16, 1));
        assert_eq!((f.acl_in.address, f.acl_out.address, f.acl_in.max_packet), (0x82, 0x02, 64));
        // Any vendor's, by class.
        assert_eq!(find(0x0a12, 0x0001, &c), Some(f));
    }

    #[test]
    fn other_devices_and_incomplete_functions_are_not_taken() {
        let mut other = CSR.to_vec();
        other[14] = 0xff;
        other[44] = 0xff;
        let c = Configuration::parse(&other).unwrap();
        assert_eq!(find(0x0a12, 0x0001, &c), None);
        // The Alps modules are taken by ID even with a vendor class.
        assert_eq!(find(0x044e, 0x3001, &c).map(|f| f.interface), Some(0));
        // No bulk IN: nothing to take.
        let mut short = CSR.to_vec();
        short[35] = 3;
        assert_eq!(find(0x044e, 0x3001, &Configuration::parse(&short).unwrap()), None);
        // A keyboard is no Bluetooth controller.
        let keyboard: &[u8] = &[9, 2, 25, 0, 1, 1, 4, 0xa0, 50, 9, 4, 0, 0, 1, 3, 1, 1, 0, 7, 5, 0x81, 3, 8, 0, 7];
        assert_eq!(find(0x0627, 0x0001, &Configuration::parse(keyboard).unwrap()), None);
    }

    #[test]
    fn commands_go_as_the_class_request() {
        // HCI_Reset: 03 0c 00.
        assert_eq!(command_setup(3), [0x20, 0, 0, 0, 0, 0, 3, 0]);
        assert_eq!(command_setup(MAX_COMMAND), [0x20, 0, 0, 0, 0, 0, 2, 1]);
    }

    #[test]
    fn events_and_acl_come_back_whole_from_packet_sized_transfers() {
        // Read_Local_Version_Information's Command Complete (14 bytes) in one 16-byte packet, then a 40-byte Inquiry
        // Result-sized event in 16-byte pieces.
        let mut events = Reassembler::new(Kind::Event, 2 + 255);
        let mut got = alloc::vec::Vec::new();
        events.push(&[0x0e, 12, 1, 1, 0x10, 0, 1, 0xbb, 1, 1, 0x0a, 0, 0xbb, 1], |p| got.push(p.to_vec()));
        let mut long = alloc::vec![0x2f, 38];
        long.extend((0..38).map(|n| n as u8));
        for piece in long.chunks(16) {
            events.push(piece, |p| got.push(p.to_vec()));
        }
        assert_eq!(got.len(), 2);
        assert_eq!(got[1], long);
        // ACL: a 4-byte header and 70 bytes, in a 64-byte packet and a short one.
        let mut acl = Reassembler::new(Kind::Acl, 4 + 1024);
        let mut packet = alloc::vec![0x2a, 0x20, 70, 0];
        packet.extend([7u8; 70]);
        let mut whole = alloc::vec::Vec::new();
        for piece in packet.chunks(64) {
            acl.push(piece, |p| whole.push(p.to_vec()));
        }
        assert_eq!(whole, [packet]);
    }
}
