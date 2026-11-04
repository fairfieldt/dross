//! Conservative eligibility and ordering for reset-resume of a USB2 HID leaf.
extern crate alloc;
use alloc::vec::Vec;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Interface {
    pub number: u8,
    pub keyboard: bool,
    pub endpoint: u8,
    pub max_packet: u16,
    pub interval: u8,
    pub report_length: u16,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub value: u8,
    pub interfaces: Vec<Interface>,
}

impl Config {
    /// Every interface must be owned boot HID, alt0, with exactly one interrupt
    /// IN endpoint. BOS, other configurations, class functions, alternate
    /// settings, OUT endpoints and unknown descriptors are outside this path.
    pub fn parse(device: &[u8; 18], speed: u32, bytes: &[u8]) -> Option<Self> {
        let bcd = u16::from_le_bytes([device[2], device[3]]);
        if device[0] != 18
            || device[1] != 1
            || device[4..7] != [0, 0, 0]
            || device[16] != 0
            || device[17] != 1
            || !(0x0100..=0x0200).contains(&bcd)
            || match speed {
                2 => device[7] != 8,
                3 => device[7] != 64,
                _ => !matches!(device[7], 8 | 16 | 32 | 64),
            }
            || !(1..=3).contains(&speed)
            || bytes.len() < 9
            || bytes[0] != 9
            || bytes[1] != 2
            || u16::from_le_bytes([bytes[2], bytes[3]]) as usize != bytes.len()
            || !(1..=8).contains(&bytes[4])
            || bytes[5] == 0
        {
            return None;
        }
        let max_packet = if speed == 2 { 8 } else { 64 };
        let mut interfaces: Vec<Interface> = Vec::new();
        let mut at = 9;
        while at < bytes.len() {
            let len = *bytes.get(at)? as usize;
            if len < 2 || at + len > bytes.len() {
                return None;
            }
            let d = &bytes[at..at + len];
            match d[1] {
                4 => {
                    if len != 9
                        || interfaces.len() >= bytes[4] as usize
                        || d[3] != 0
                        || d[4] != 1
                        || d[5] != 3
                        || d[6] != 1
                        || !matches!(d[7], 1 | 2)
                        || interfaces.iter().any(|i| i.number == d[2])
                    {
                        return None;
                    }
                    interfaces.push(Interface {
                        number: d[2],
                        keyboard: d[7] == 1,
                        endpoint: 0,
                        max_packet: 0,
                        interval: 0,
                        report_length: 0,
                    });
                }
                0x21 => {
                    let i = interfaces.last_mut()?;
                    if len != 9 || i.report_length != 0 || d[5] != 1 || d[6] != 0x22 {
                        return None;
                    }
                    i.report_length = u16::from_le_bytes([d[7], d[8]]);
                    if !(1..=1024).contains(&i.report_length) {
                        return None;
                    }
                }
                5 => {
                    let address = *d.get(2)?;
                    let packet = u16::from_le_bytes([*d.get(4)?, *d.get(5)?]);
                    if len != 7
                        || d[3] != 3
                        || address & 0xf0 != 0x80
                        || address & 15 == 0
                        || packet == 0
                        || packet > max_packet
                        || d[6] == 0
                        || interfaces.iter().any(|i| i.endpoint == address & 15)
                    {
                        return None;
                    }
                    let i = interfaces.last_mut()?;
                    if i.endpoint != 0 || i.report_length == 0 {
                        return None;
                    }
                    i.endpoint = address & 15;
                    i.max_packet = packet;
                    i.interval = d[6];
                }
                _ => return None,
            }
            at += len;
        }
        if interfaces.len() != bytes[4] as usize
            || interfaces
                .iter()
                .any(|i| i.endpoint == 0 || i.report_length == 0)
        {
            return None;
        }
        Some(Self {
            value: bytes[5],
            interfaces,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Quiescent,
    PortReset,
    SlotReset,
    Address,
    Identity,
    Configuration,
    Reports,
    ClassState,
    Endpoints,
    Status,
    Release,
}
pub trait Host {
    /// One retained deadline applies to every stage. Implementations must not
    /// retire DMA/rings until SlotReset proves all old endpoints disabled.
    fn step(&mut self, stage: Stage) -> bool;
}
/// No new input TD can be published by this graph. The caller refills only
/// after this AND every other hub-tree identity proof have succeeded.
pub fn reset_and_verify(host: &mut impl Host) -> Result<(), Stage> {
    for stage in [
        Stage::Quiescent,
        Stage::PortReset,
        Stage::SlotReset,
        Stage::Address,
        Stage::Identity,
        Stage::Configuration,
        Stage::Reports,
        Stage::ClassState,
        Stage::Endpoints,
        Stage::Status,
        Stage::Release,
    ] {
        if !host.step(stage) {
            return Err(stage);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{vec, vec::Vec};
    fn fixture() -> ([u8; 18], Vec<u8>) {
        let device = [
            18, 1, 0x10, 1, 0, 0, 0, 8, 0xd9, 4, 0x13, 0x20, 0, 1, 1, 2, 0, 1,
        ];
        let mut c = vec![9, 2, 0, 0, 2, 1, 0, 0xa0, 50];
        for (number, protocol, endpoint) in [(0, 1, 0x81), (1, 2, 0x82)] {
            c.extend_from_slice(&[9, 4, number, 0, 1, 3, 1, protocol, 0]);
            c.extend_from_slice(&[9, 0x21, 0x11, 1, 0, 1, 0x22, 63, 0]);
            c.extend_from_slice(&[7, 5, endpoint, 3, 8, 0, 10]);
        }
        let length = c.len() as u16;
        c[2..4].copy_from_slice(&length.to_le_bytes());
        (device, c)
    }
    #[test]
    fn complete_hid_leaf_only_with_every_interface_and_endpoint_bound() {
        let (d, c) = fixture();
        let p = Config::parse(&d, 2, &c).unwrap();
        assert_eq!(p.interfaces.len(), 2);
        assert_eq!(p.interfaces[0].keyboard, true);
        assert_eq!(p.interfaces[1].keyboard, false);
        assert_eq!(p.interfaces[1].endpoint, 2);
        for n in 0..c.len() {
            assert!(Config::parse(&d, 2, &c[..n]).is_none());
        }
        for (at, value) in [
            (4, 3),
            (12, 1),
            (13, 2),
            (14, 8),
            (15, 6),
            (16, 0x50),
            (23, 2),
            (24, 0x23),
            (25, 0),
            (29, 1),
            (30, 2),
            (31, 9),
            (33, 0),
        ] {
            let mut b = c.clone();
            b[at] = value;
            assert!(Config::parse(&d, 2, &b).is_none(), "offset{at}");
        }
    }
    #[test]
    fn hubs_media_other_configs_bos_and_unknown_endpoint_modes_refuse() {
        let (d, c) = fixture();
        for (at, value) in [(4, 9), (16, 1), (17, 2), (7, 64), (3, 3)] {
            let mut b = d;
            b[at] = value;
            assert!(Config::parse(&b, 2, &c).is_none());
        }
        assert!(Config::parse(&d, 4, &c).is_none());
        let mut bos = d;
        bos[2..4].copy_from_slice(&0x0201u16.to_le_bytes());
        assert!(Config::parse(&bos, 2, &c).is_none());
        let mut b = c.clone();
        b[54] = 0x81;
        assert!(Config::parse(&d, 2, &b).is_none());
        let mut b = c.clone();
        b.extend_from_slice(&[2, 0x30]);
        let n = b.len() as u16;
        b[2..4].copy_from_slice(&n.to_le_bytes());
        assert!(Config::parse(&d, 2, &b).is_none());
    }
    #[test]
    fn captured_keyboard_configuration_and_cached_reports_are_complete() {
        // Cached SteamOS bytes, not a layout rebuilt from this parser.
        let usb = include_bytes!("../tests/data/keyboard-04d9-2013-usb.bin");
        let device: &[u8; 18] = usb[..18].try_into().unwrap();
        let config = Config::parse(device, 2, &usb[18..]).unwrap();
        assert_eq!(u16::from_le_bytes([device[8], device[9]]), 0x04d9);
        assert_eq!(u16::from_le_bytes([device[10], device[11]]), 0x2013);
        assert_eq!(config.value, 1);
        assert_eq!(
            config
                .interfaces
                .iter()
                .map(|i| (
                    i.number,
                    i.keyboard,
                    i.endpoint,
                    i.max_packet,
                    i.interval,
                    i.report_length
                ))
                .collect::<Vec<_>>(),
            [(0, true, 1, 8, 10, 62), (1, false, 2, 8, 10, 166)]
        );
        let keyboard = include_bytes!("../tests/data/keyboard-04d9-2013-interface0-report.bin");
        let other = include_bytes!("../tests/data/keyboard-04d9-2013-interface1-report.bin");
        assert_eq!(keyboard.len(), config.interfaces[0].report_length as usize);
        assert_eq!(other.len(), config.interfaces[1].report_length as usize);
        // The secondary boot-mouse interface has consumer reports in report
        // protocol. Its accepted SET_PROTOCOL0 must be restored, not guessed
        // from the cached HID node's enumeration order.
        assert_eq!(&keyboard[..4], &[5, 1, 9, 6]);
        assert_eq!(&other[..4], &[5, 0x0c, 9, 1]);
    }
    #[test]
    fn each_failed_proof_prevents_later_configuration_and_release() {
        struct Fake {
            fail: Option<Stage>,
            calls: Vec<Stage>,
        }
        impl Host for Fake {
            fn step(&mut self, s: Stage) -> bool {
                self.calls.push(s);
                self.fail != Some(s)
            }
        }
        let mut pass = Fake {
            fail: None,
            calls: Vec::new(),
        };
        assert_eq!(reset_and_verify(&mut pass), Ok(()));
        assert!(
            pass.calls.iter().position(|s| *s == Stage::SlotReset)
                < pass.calls.iter().position(|s| *s == Stage::Endpoints)
        );
        assert!(
            pass.calls.iter().position(|s| *s == Stage::Reports)
                < pass.calls.iter().position(|s| *s == Stage::Status)
        );
        for (index, stage) in pass.calls.iter().copied().enumerate() {
            let mut h = Fake {
                fail: Some(stage),
                calls: Vec::new(),
            };
            assert_eq!(reset_and_verify(&mut h), Err(stage));
            assert_eq!(h.calls, &pass.calls[..=index]);
        }
    }
}
