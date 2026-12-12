//! A configuration descriptor (USB 2.0 9.6.3) as interfaces and their endpoints, for host engines that set devices up
//! from it (the OHCI engine; xHCI reads its own way in `driver`).
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EndpointDescriptor {
    /// bEndpointAddress: number in bits 0-3, IN if bit 7.
    pub address: u8,
    /// bmAttributes: transfer type in bits 0-1 (2 bulk, 3 interrupt).
    pub attributes: u8,
    pub max_packet: u16,
    pub interval: u8,
}

impl EndpointDescriptor {
    pub fn number(&self) -> u8 {
        self.address & 0xf
    }
    pub fn input(&self) -> bool {
        self.address & 0x80 != 0
    }
    pub fn bulk(&self) -> bool {
        self.attributes & 3 == 2
    }
    pub fn interrupt(&self) -> bool {
        self.attributes & 3 == 3
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InterfaceDescriptor {
    pub number: u8,
    pub alternate: u8,
    pub class: u8,
    pub subclass: u8,
    pub protocol: u8,
    /// The length of its HID report descriptor, from its HID descriptor, if it has one.
    pub report_length: Option<u16>,
    pub endpoints: Vec<EndpointDescriptor>,
}

impl InterfaceDescriptor {
    pub fn triple(&self) -> (u8, u8, u8) {
        (self.class, self.subclass, self.protocol)
    }
    pub fn bulk(&self, input: bool) -> Option<EndpointDescriptor> {
        self.endpoints.iter().copied().find(|e| e.bulk() && e.input() == input)
    }
    pub fn interrupt_in(&self) -> Option<EndpointDescriptor> {
        self.endpoints.iter().copied().find(|e| e.interrupt() && e.input())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Configuration {
    pub value: u8,
    pub interfaces: Vec<InterfaceDescriptor>,
}

impl Configuration {
    /// The interfaces of `cfg`, a whole configuration descriptor, in the order they come. Descriptors that run past
    /// the end, or claim less than two bytes, end the walk.
    pub fn parse(cfg: &[u8]) -> Option<Configuration> {
        if cfg.len() < 9 || cfg[1] != 2 {
            return None;
        }
        let mut interfaces: Vec<InterfaceDescriptor> = Vec::new();
        let mut i = 0;
        while i + 2 <= cfg.len() && cfg[i] >= 2 && i + cfg[i] as usize <= cfg.len() {
            let d = &cfg[i..i + cfg[i] as usize];
            match d[1] {
                4 if d.len() >= 9 => interfaces.push(InterfaceDescriptor {
                    number: d[2],
                    alternate: d[3],
                    class: d[5],
                    subclass: d[6],
                    protocol: d[7],
                    report_length: None,
                    endpoints: Vec::new(),
                }),
                // HID: the first descriptor it lists is the report's.
                0x21 if d.len() >= 9 && d[6] == 0x22 => {
                    if let Some(last) = interfaces.last_mut() {
                        last.report_length = Some(u16::from_le_bytes([d[7], d[8]]));
                    }
                }
                5 if d.len() >= 7 => {
                    if let Some(last) = interfaces.last_mut() {
                        last.endpoints.push(EndpointDescriptor {
                            address: d[2],
                            attributes: d[3],
                            max_packet: u16::from_le_bytes([d[4], d[5]]) & 0x7ff,
                            interval: d[6],
                        });
                    }
                }
                _ => {}
            }
            i += d.len();
        }
        Some(Configuration { value: cfg[5], interfaces })
    }

    /// The default setting (alternate 0) of each interface.
    pub fn defaults(&self) -> impl Iterator<Item = &InterfaceDescriptor> {
        self.interfaces.iter().filter(|i| i.alternate == 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// QEMU's usb-kbd (hw/usb/dev-hid.c): one interface, HID boot keyboard, report descriptor 63 bytes, EP 1 IN.
    const KEYBOARD: &[u8] = &[
        9, 2, 34, 0, 1, 1, 4, 0xa0, 50,
        9, 4, 0, 0, 1, 3, 1, 1, 0,
        9, 0x21, 0x01, 0x01, 0, 1, 0x22, 63, 0,
        7, 5, 0x81, 3, 8, 0, 7,
    ];

    /// A bulk-only stick: interface 0 class 8/6/0x50, bulk IN 1 and OUT 2, 64 bytes.
    const STICK: &[u8] = &[
        9, 2, 32, 0, 1, 1, 0, 0xc0, 50,
        9, 4, 0, 0, 2, 8, 6, 0x50, 0,
        7, 5, 0x81, 2, 64, 0, 0,
        7, 5, 0x02, 2, 64, 0, 0,
    ];

    #[test]
    fn keyboard_interface_endpoint_and_report_length() {
        let c = Configuration::parse(KEYBOARD).unwrap();
        assert_eq!(c.value, 1);
        assert_eq!(c.interfaces.len(), 1);
        let i = &c.interfaces[0];
        assert_eq!(i.triple(), (3, 1, 1));
        assert_eq!(i.report_length, Some(63));
        let e = i.interrupt_in().unwrap();
        assert_eq!((e.number(), e.max_packet, e.interval), (1, 8, 7));
    }

    #[test]
    fn storage_bulk_pair() {
        let c = Configuration::parse(STICK).unwrap();
        let i = &c.interfaces[0];
        assert_eq!(i.triple(), (8, 6, 0x50));
        assert_eq!(i.bulk(true).map(|e| e.number()), Some(1));
        assert_eq!(i.bulk(false).map(|e| e.number()), Some(2));
        assert!(i.interrupt_in().is_none());
    }

    #[test]
    fn truncated_or_degenerate_descriptors_end_the_walk() {
        let mut short = KEYBOARD.to_vec();
        short.truncate(KEYBOARD.len() - 3);
        let c = Configuration::parse(&short).unwrap();
        assert!(c.interfaces[0].endpoints.is_empty());
        let mut zero = STICK.to_vec();
        zero[18] = 0;
        let c = Configuration::parse(&zero).unwrap();
        assert!(c.interfaces[0].endpoints.is_empty());
        assert!(Configuration::parse(&[9, 4, 0, 0, 0, 0, 0, 0, 0]).is_none());
        assert!(Configuration::parse(&[9, 2]).is_none());
    }

    #[test]
    fn alternates_are_kept_apart() {
        let mut two = STICK.to_vec();
        two.extend_from_slice(&[9, 4, 0, 1, 1, 8, 6, 0x62, 0, 7, 5, 0x83, 2, 64, 0, 0]);
        let c = Configuration::parse(&two).unwrap();
        assert_eq!(c.interfaces.len(), 2);
        assert_eq!(c.defaults().count(), 1);
        assert_eq!(c.interfaces[1].endpoints[0].number(), 3);
    }
}
