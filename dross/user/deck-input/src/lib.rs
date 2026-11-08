//! LCD Deck FTS3528 HID-over-I2C packets. Coordinates are the inverse of the
//! compositor's clockwise output rotation. Descriptor captured from SteamOS:
//! results/deck-20261104/hardware-input-pm.json.
#![no_std]

pub const REPORT_DESCRIPTOR: &[u8] = include_bytes!("../tests/data/fts3528.hid");
pub const CONTROLLER_DESCRIPTOR: &[u8] = b"\x06\xff\xff\x09\x01\xa1\x01\x15\x00\x26\xff\x00\x75\x08\x95\x40\x09\x01\x81\x02\x09\x01\xb1\x02\xc0";

/// Normalized gamepad buttons and axes. See desktop protocol for button order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Controller {
    pub buttons: u32,
    pub axes: [i16; 6],
}
impl Controller {
    /// Valve's 64-byte Deck state, as documented in Linux hid-steam.c.
    pub fn report(bytes: &[u8]) -> Option<Self> {
        // This Deck's firmware reports length 0x40; older protocol references
        // use 0x38. Both carry the same 64-byte packet and known fields.
        if bytes.len() != 64 || bytes[..3] != [1, 0, 9] || !matches!(bytes[3], 56 | 64) {
            return None;
        }
        let mut buttons = 0;
        let bits = [
            (8, 7),
            (8, 5),
            (8, 6),
            (8, 4),
            (8, 3),
            (8, 2),
            (9, 4),
            (9, 6),
            (9, 5),
            (14, 2),
            (10, 6),
            (11, 2),
            (9, 0),
            (9, 1),
            (9, 3),
            (9, 2),
            (13, 1),
            (9, 7),
            (13, 2),
            (10, 0),
            (10, 1),
            (10, 2),
            (8, 1),
            (8, 0),
        ];
        for (i, (byte, bit)) in bits.iter().enumerate() {
            if bytes[*byte] & (1 << bit) != 0 {
                buttons |= 1 << i;
            }
        }
        let signed = |i| i16::from_le_bytes([bytes[i], bytes[i + 1]]).max(-32767);
        let trigger = |i| u16::from_le_bytes([bytes[i], bytes[i + 1]]).min(32767) as i16;
        Some(Self {
            buttons,
            axes: [
                signed(48),
                -signed(50),
                signed(52),
                -signed(54),
                trigger(44),
                trigger(46),
            ],
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Contact {
    pub id: u8,
    pub x: u16,
    pub y: u16,
    pub down: bool,
}

/// Report1: four14-byte finger collections, scan time and count (60 bytes).
/// Repeated X/Y are position then tool-center; width/height remain16-bit.
/// A nonzero count starts a frame; zero continues it at the same scan time.
#[derive(Default)]
pub struct Touch {
    active: Option<u8>,
    last: (u16, u16),
    frame: Option<Frame>,
    contacts: [Option<Contact>; 16],
    completed: bool,
}

struct Frame {
    scan: u16,
    expected: usize,
    received: usize,
    contacts: [Option<(u8, u16, u16)>; 16],
}
impl Touch {
    /// End the followed contact and discard partial frames at a power boundary.
    pub fn has_contacts(&self) -> bool {
        self.contacts.iter().any(Option::is_some)
    }
    /// Each completed scan includes every active contact, independent of the legacy primary pointer.
    pub fn take_frame(&mut self) -> Option<[Option<Contact>; 16]> {
        core::mem::take(&mut self.completed).then_some(self.contacts)
    }
    pub fn release(&mut self) -> Option<Contact> {
        self.frame = None;
        self.contacts = [None; 16];
        self.completed = false;
        self.active.take().map(|id| Contact {
            id,
            x: self.last.0,
            y: self.last.1,
            down: false,
        })
    }
    pub fn report(&mut self, bytes: &[u8]) -> Option<Contact> {
        if bytes.len() != 60 || bytes[0] != 1 || bytes[59] > 16 {
            return None;
        }
        let count = bytes[59] as usize;
        let scan = u16::from_le_bytes([bytes[57], bytes[58]]);
        if count != 0 {
            self.frame = Some(Frame {
                scan,
                expected: count,
                received: 0,
                contacts: [None; 16],
            });
        } else if self.frame.as_ref().is_some_and(|frame| frame.scan != scan) {
            // A lost continuation is not part of this new empty scan.
            self.frame = None;
        }
        if let Some(frame) = self.frame.as_mut() {
            let take = (frame.expected - frame.received).min(4);
            for f in bytes[1..57].chunks_exact(14).take(take) {
                let slot = frame.received;
                frame.received += 1;
                if f[0] & 1 == 0 {
                    continue;
                }
                let x = u16::from_le_bytes([f[2], f[3]]);
                let y = u16::from_le_bytes([f[6], f[7]]);
                if x > 800
                    || y > 1280
                    || frame.contacts[..slot].iter().flatten().any(|c| c.0 == f[1])
                {
                    self.frame = None;
                    return None;
                }
                frame.contacts[slot] = Some((f[1], x.min(799), y.min(1279)));
            }
            if frame.received < frame.expected {
                return None;
            }
        }
        let frame = self.frame.take();
        self.contacts = core::array::from_fn(|i| {
            frame
                .as_ref()
                .and_then(|f| f.contacts[i])
                .map(|(id, x, y)| Contact {
                    id,
                    x: y,
                    y: 799 - x,
                    down: true,
                })
        });
        self.completed = true;
        let selected = frame
            .as_ref()
            .and_then(|frame| {
                frame
                    .contacts
                    .iter()
                    .flatten()
                    .find(|c| self.active.is_none() || self.active == Some(c.0))
            })
            .copied();
        if let Some((id, x, y)) = selected {
            self.active = Some(id);
            self.last = (y, 799 - x);
            Some(Contact {
                id,
                x: self.last.0,
                y: self.last.1,
                down: true,
            })
        } else {
            self.active.take().map(|id| Contact {
                id,
                x: self.last.0,
                y: self.last.1,
                down: false,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn packet(id: u8, x: u16, y: u16) -> [u8; 60] {
        let mut p = [0; 60];
        p[0] = 1;
        p[1] = 1;
        p[2] = id;
        p[3..5].copy_from_slice(&x.to_le_bytes());
        p[7..9].copy_from_slice(&y.to_le_bytes());
        p[59] = 1;
        p
    }
    #[test]
    fn complete_frames_keep_both_fingers_and_empty_or_power_release_clears_all() {
        let mut t = Touch::default();
        let mut p = packet(7, 200, 300);
        p[15] = 1;
        p[16] = 8;
        p[17..19].copy_from_slice(&400u16.to_le_bytes());
        p[21..23].copy_from_slice(&500u16.to_le_bytes());
        p[59] = 2;
        t.report(&p);
        let frame = t.take_frame().unwrap();
        assert_eq!(frame.iter().flatten().count(), 2);
        assert_eq!(
            frame[0],
            Some(Contact {
                id: 7,
                x: 300,
                y: 599,
                down: true
            })
        );
        assert_eq!(
            frame[1],
            Some(Contact {
                id: 8,
                x: 500,
                y: 399,
                down: true
            })
        );
        assert!(t.take_frame().is_none());
        assert!(t.has_contacts());
        t.release();
        assert!(!t.has_contacts());
        assert!(t.take_frame().is_none());
        t.report(&p);
        let mut empty = [0; 60];
        empty[0] = 1;
        empty[57] = 1;
        t.report(&empty);
        assert!(t.take_frame().unwrap().iter().all(Option::is_none));
        assert!(!t.has_contacts());
    }
    #[test]
    fn inverse_clockwise_and_release() {
        let mut t = Touch::default();
        assert_eq!(
            t.report(&packet(7, 0, 1280)),
            Some(Contact {
                id: 7,
                x: 1279,
                y: 799,
                down: true
            })
        );
        assert_eq!(
            t.report(&packet(7, 800, 0)),
            Some(Contact {
                id: 7,
                x: 0,
                y: 0,
                down: true
            })
        );
        let mut p = [0; 60];
        p[0] = 1;
        assert_eq!(
            t.report(&p),
            Some(Contact {
                id: 7,
                x: 0,
                y: 0,
                down: false
            })
        );
        assert_eq!(t.report(&p), None);
    }
    #[test]
    fn rejects_other_reports_and_invalid_coordinates() {
        let mut t = Touch::default();
        assert_eq!(t.report(&[0; 60]), None);
        assert_eq!(t.report(&packet(1, 801, 2)), None);
        assert_eq!(t.report(&packet(1, 1, 1281)), None);
    }
    #[test]
    fn second_finger_cannot_steal_drag() {
        let mut t = Touch::default();
        t.report(&packet(1, 200, 300));
        assert_eq!(
            t.report(&packet(2, 400, 500)),
            Some(Contact {
                id: 1,
                x: 300,
                y: 599,
                down: false
            })
        );
    }
    #[test]
    fn power_boundary_releases_contact_once_and_drops_incomplete_frame() {
        let mut t = Touch::default();
        t.report(&packet(7, 200, 300));
        assert_eq!(
            t.release(),
            Some(Contact {
                id: 7,
                x: 300,
                y: 599,
                down: false
            })
        );
        assert_eq!(t.release(), None);
        let mut partial = packet(2, 100, 200);
        partial[59] = 5;
        assert_eq!(t.report(&partial), None);
        assert_eq!(t.release(), None);
        let mut continuation = packet(7, 200, 300);
        continuation[59] = 0;
        assert_eq!(t.report(&continuation), None);
        assert_eq!(t.report(&packet(1, 200, 300)).unwrap().id, 1);
    }
    #[test]
    fn controller_buttons_and_signed_axes() {
        let mut p = [0; 64];
        p[..4].copy_from_slice(&[1, 0, 9, 64]);
        p[8] = 0x80;
        p[14] = 4;
        p[9] = 1;
        p[50..52].copy_from_slice(&i16::MIN.to_le_bytes());
        p[44..46].copy_from_slice(&32768u16.to_le_bytes());
        let c = Controller::report(&p).unwrap();
        assert_eq!(c.buttons, (1 << 0) | (1 << 9) | (1 << 12));
        assert_eq!(c.axes, [0, 32767, 0, 0, 32767, 0]);
        p[3] = 56;
        assert_eq!(Controller::report(&p), Some(c));
        p[2] = 1;
        assert_eq!(Controller::report(&p), None);
        assert_eq!(Controller::report(&p[..63]), None);
    }
}

#[cfg(any(feature = "native", test))]
pub mod witness;

#[cfg(test)]
mod descriptor_tests;

pub mod i2c_hid;

pub mod power;
