// SPDX-License-Identifier: GPL-2.0-or-later
//! Bounded DockChannel framing. Protocol: Asahi Linux Contributors, m1n1 cf37927d and Linux fc0a0695.
#![no_std]
extern crate alloc;
use alloc::vec::Vec;
pub const MAX_FRAME: usize = 8 + 0xfffc + 4;
pub struct Frame<'a> {
    pub channel: u8,
    pub seq: u8,
    pub iface: u8,
    pub flags: u8,
    pub retcode: u32,
    pub payload: &'a [u8],
}

/// J413 report 1 adds an Eject/Fn byte after the standard eight keyboard bytes.
/// Descriptor evidence: results/apple-m2/20261110-preflight/full-native-5/kernel.log.
pub fn keyboard_report(data: &[u8]) -> Option<[u8; 8]> {
    if data.len() != 10 || data[0] != 1 {
        return None;
    }
    data[1..9].try_into().ok()
}
pub fn frame_size(header: &[u8]) -> Option<usize> {
    if header.len() < 8 || header[0] != 8 {
        return None;
    }
    let body = u16::from_le_bytes(header[2..4].try_into().ok()?) as usize;
    (body % 4 == 0).then_some(8 + body + 4)
}
pub fn decode(bytes: &[u8]) -> Option<Frame<'_>> {
    if frame_size(bytes)? != bytes.len() || bytes.len() < 20 || bytes[5] >= 16 {
        return None;
    }
    if bytes.chunks_exact(4).fold(0u32, |s, b| {
        s.wrapping_add(u32::from_le_bytes(b.try_into().unwrap()))
    }) != u32::MAX
    {
        return None;
    }
    let length = u16::from_le_bytes(bytes[10..12].try_into().ok()?) as usize;
    if length > bytes.len() - 20 {
        return None;
    }
    Some(Frame {
        channel: bytes[1],
        seq: bytes[4],
        iface: bytes[5],
        flags: bytes[8],
        retcode: u32::from_le_bytes(bytes[12..16].try_into().ok()?),
        payload: &bytes[16..16 + length],
    })
}
pub fn encode(iface: u8, seq: u8, flags: u8, payload: &[u8]) -> Option<Vec<u8>> {
    let body = 8 + payload.len().checked_next_multiple_of(4)?;
    if body > 0xfffc || iface >= 16 {
        return None;
    }
    let mut bytes = alloc::vec![0; 8 + body + 4];
    bytes[..2].copy_from_slice(&[8, 0x11]);
    bytes[2..4].copy_from_slice(&(body as u16).to_le_bytes());
    bytes[4] = seq;
    bytes[5] = iface;
    bytes[8] = flags;
    bytes[10..12].copy_from_slice(&(payload.len() as u16).to_le_bytes());
    bytes[16..16 + payload.len()].copy_from_slice(payload);
    let end = bytes.len() - 4;
    let sum = bytes[..end].chunks_exact(4).fold(0u32, |s, b| {
        s.wrapping_add(u32::from_le_bytes(b.try_into().unwrap()))
    });
    bytes[end..].copy_from_slice(&(!sum).to_le_bytes());
    Some(bytes)
}

/// Local HIDF firmware has a bounded payload and one optional CBOR interface byte to personalize.
pub fn firmware_payload(data: &[u8], iface: u8) -> Option<Vec<u8>> {
    if data.len() < 20 || &data[..4] != b"HIDF" || !(1..16).contains(&iface) {
        return None;
    }
    let word = |at| Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?) as usize);
    if word(4)? != 1 {
        return None;
    }
    let header = word(8)?;
    let length = word(12)?;
    let offset = word(16)?;
    if header < 20 || header > data.len() || length > 1 << 20 || offset >= length {
        return None;
    }
    let mut payload = data.get(header..header.checked_add(length)?)?.to_vec();
    if offset != 0 {
        payload[offset] = iface;
    }
    Some(payload)
}

/// T8112 report 0x75, matching Linux hid-magicmouse's 38-byte header and 30-byte contacts.
pub fn trackpad(data: &[u8]) -> Option<(u8, Vec<(i32, i32)>)> {
    if data.len() < 38 || data[0] != 0x75 || (data.len() - 38) % 30 != 0 {
        return None;
    }
    let records = (data.len() - 38) / 30;
    let count = data[22] as usize;
    if records > 16 || count > records {
        return None;
    }
    let mut contacts = Vec::new();
    for record in data[38..].chunks_exact(30).take(count) {
        let word = |at| i16::from_le_bytes(record[at..at + 2].try_into().unwrap()) as i32;
        if word(18) > 0 {
            contacts.push((word(4), -word(6)));
        }
    }
    Some((data[23] & 1, contacts))
}
#[derive(Default)]
pub struct Pointer {
    last: Option<(usize, i32, i32)>,
    x: i32,
    y: i32,
    scroll: i32,
}
impl Pointer {
    /// Relative pointer motion for one contact, vertical scrolling for two; lifts reset the anchor.
    pub fn update(&mut self, contacts: &[(i32, i32)]) -> (i32, i32, i32) {
        if contacts.is_empty() || contacts.len() > 2 {
            self.last = None;
            self.x = 0;
            self.y = 0;
            self.scroll = 0;
            return (0, 0, 0);
        }
        let count = contacts.len();
        let x = contacts.iter().map(|p| p.0).sum::<i32>() / count as i32;
        let y = contacts.iter().map(|p| p.1).sum::<i32>() / count as i32;
        let old = self.last.replace((count, x, y));
        let Some((old_count, old_x, old_y)) = old.filter(|p| p.0 == count) else {
            self.x = 0;
            self.y = 0;
            self.scroll = 0;
            return (0, 0, 0);
        };
        let _ = old_count;
        if count == 1 {
            self.x += x - old_x;
            self.y += y - old_y;
            let motion = (self.x / 8, self.y / 8, 0);
            self.x %= 8;
            self.y %= 8;
            motion
        } else {
            self.scroll += y - old_y;
            let wheel = -self.scroll / 120;
            self.scroll %= 120;
            (0, 0, wheel)
        }
    }
}

/// One of the MTP's HID interfaces, as its init report described it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Interface {
    pub name: alloc::string::String,
    /// The sequence number of the next command to it.
    pub seq: u8,
    pub enabled: bool,
    pub ready: bool,
    pub descriptor: Vec<u8>,
    /// The firmware's GPIO id and the SMC pin it pulses.
    pub gpio: Option<(u8, u8)>,
}

/// Which handoff layout this build writes and reads.
pub const HANDOFF: u64 = 1;
/// The interfaces an MTP may have.
pub const INTERFACES: usize = 16;

/// What a running MTP session is, beyond its RTKit state: each interface, and where the trackpad firmware's working
/// storage is. A restarted owner carries on with it (DRIVER-RESTART.md): the coprocessor keeps running, nothing is
/// sent to it again, and the seat's input goes on through the same channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub interfaces: Vec<Interface>,
    /// The trackpad firmware upload, which the MTP keeps using: its device address and length.
    pub firmware: Option<(u64, u64)>,
}

impl Session {
    pub fn new() -> Self {
        Self { interfaces: alloc::vec![Interface::default(); INTERFACES], firmware: None }
    }
    /// As the handoff carries it: for each interface its name and descriptor (a u16 length each, then the bytes),
    /// sequence number, enabled, ready and GPIO; then the firmware upload's address and length, or none.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let field = |out: &mut Vec<u8>, bytes: &[u8]| {
            out.extend_from_slice(&(bytes.len().min(u16::MAX as usize) as u16).to_le_bytes());
            out.extend_from_slice(&bytes[..bytes.len().min(u16::MAX as usize)]);
        };
        out.push(self.interfaces.len() as u8);
        for iface in &self.interfaces {
            field(&mut out, iface.name.as_bytes());
            field(&mut out, &iface.descriptor);
            let (has, id, pin) = iface.gpio.map_or((0, 0, 0), |(id, pin)| (1, id, pin));
            out.extend_from_slice(&[iface.seq, iface.enabled as u8, iface.ready as u8, has, id, pin]);
        }
        match self.firmware {
            Some((iova, len)) => {
                out.push(1);
                out.extend_from_slice(&iova.to_le_bytes());
                out.extend_from_slice(&len.to_le_bytes());
            }
            None => out.push(0),
        }
        out
    }
    /// None for bytes this build doesn't read.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut at = 0usize;
        let mut take = |n: usize| -> Option<&[u8]> {
            let part = bytes.get(at..at.checked_add(n)?)?;
            at += n;
            Some(part)
        };
        if take(1)?[0] as usize != INTERFACES {
            return None;
        }
        let mut interfaces = Vec::with_capacity(INTERFACES);
        for _ in 0..INTERFACES {
            let n = u16::from_le_bytes(take(2)?.try_into().ok()?) as usize;
            let name = alloc::string::String::from(core::str::from_utf8(take(n)?).ok()?);
            let n = u16::from_le_bytes(take(2)?.try_into().ok()?) as usize;
            let descriptor = take(n)?.to_vec();
            let w = take(6)?;
            if w[1] > 1 || w[2] > 1 || w[3] > 1 {
                return None;
            }
            let gpio = (w[3] == 1).then_some((w[4], w[5]));
            interfaces.push(Interface { name, seq: w[0], enabled: w[1] == 1, ready: w[2] == 1, descriptor, gpio });
        }
        let firmware = match take(1)?[0] {
            0 => None,
            1 => Some((u64::from_le_bytes(take(8)?.try_into().ok()?), u64::from_le_bytes(take(8)?.try_into().ok()?))),
            _ => return None,
        };
        (at == bytes.len()).then_some(Self { interfaces, firmware })
    }
    /// The interface of this name, enabled.
    pub fn enabled(&self, name: &str) -> Option<usize> {
        self.interfaces.iter().position(|iface| iface.enabled && iface.name == name)
    }
}

impl Default for Session {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keyboard_extension_is_not_a_pressed_usage() {
        let report = [1, 8, 0, 4, 5, 0, 0, 0, 0, 0x80];
        assert_eq!(keyboard_report(&report).unwrap(), [8, 0, 4, 5, 0, 0, 0, 0]);
        assert!(keyboard_report(&report[..9]).is_none());
        let mut other = report;
        other[0] = 0x52;
        assert!(keyboard_report(&other).is_none());
    }
    #[test]
    fn unaligned_payload_and_opaque_padding() {
        let b = encode(2, 255, 0x80, &[0xb4, 2, 3]).unwrap();
        let f = decode(&b).unwrap();
        assert_eq!((f.iface, f.seq, f.flags), (2, 255, 0x80));
        assert_eq!(f.payload, &[0xb4, 2, 3]);
        let mut bad = b.clone();
        bad[7] = 1;
        assert!(decode(&bad).is_none());
        for n in 0..b.len() {
            assert!(decode(&b[..n]).is_none());
        }
    }
    #[test]
    fn invalid_lengths_and_checksum() {
        assert!(encode(16, 0, 0, &[]).is_none());
        assert!(encode(0, 0, 0, &alloc::vec![0;65525]).is_none());
        let mut b = encode(0, 0, 0, &[]).unwrap();
        b[2] |= 1;
        assert!(frame_size(&b).is_none());
        let mut b = encode(0, 0, 0, &[]).unwrap();
        b[10] = 4;
        assert!(decode(&b).is_none());
    }
    #[test]
    fn firmware_bounds_and_interface_personalization() {
        let mut data = alloc::vec![0;36];
        data[..4].copy_from_slice(b"HIDF");
        for (offset, value) in [(4, 1u32), (8, 32), (12, 4), (16, 2)] {
            data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        assert_eq!(firmware_payload(&data, 3).unwrap(), [0, 0, 3, 0]);
        for n in 0..36 {
            assert!(firmware_payload(&data[..n], 3).is_none());
        }
        data[16..20].copy_from_slice(&4u32.to_le_bytes());
        assert!(firmware_payload(&data, 3).is_none());
        data[16..20].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(firmware_payload(&data, 3).unwrap(), [0; 4]);
        assert!(firmware_payload(&data, 16).is_none());
        data[4] = 2;
        assert!(firmware_payload(&data, 3).is_none());
    }
    #[test]
    fn trackpad_bounds_contacts_and_lifts() {
        let mut bytes = alloc::vec![0;68];
        bytes[0] = 0x75;
        bytes[22] = 1;
        bytes[42..44].copy_from_slice(&120i16.to_le_bytes());
        bytes[44..46].copy_from_slice(&(-60i16).to_le_bytes());
        bytes[56] = 5;
        assert_eq!(trackpad(&bytes).unwrap(), (0, alloc::vec![(120, 60)]));
        bytes[22] = 2;
        assert!(trackpad(&bytes).is_none());
        bytes[22] = 1;
        assert!(trackpad(&bytes[..67]).is_none());
        let mut pointer = Pointer::default();
        assert_eq!(pointer.update(&[(100, 100)]), (0, 0, 0));
        assert_eq!(pointer.update(&[(103, 103)]), (0, 0, 0));
        assert_eq!(pointer.update(&[(108, 108)]), (1, 1, 0));
        pointer.update(&[]);
        assert_eq!(pointer.update(&[(2000, 2000)]), (0, 0, 0));
        assert_eq!(pointer.update(&[(2000, 2000), (2200, 2000)]), (0, 0, 0));
        assert_eq!(pointer.update(&[(2000, 1880), (2200, 1880)]), (0, 0, 1));
    }

    #[test]
    fn a_session_hands_over_and_reads_back_whole() {
        let mut session = Session::new();
        session.interfaces[1] = Interface { name: "keyboard".into(), seq: 3, enabled: true, ready: true, descriptor: alloc::vec![5, 1, 9], gpio: None };
        session.interfaces[2] = Interface { name: "multi-touch".into(), seq: 255, enabled: true, ready: false, descriptor: alloc::vec![], gpio: Some((7, 8)) };
        session.firmware = Some((0xffff_ffae_0004_0000, 0x1_2000));
        let bytes = session.encode();
        let back = Session::decode(&bytes).unwrap();
        assert_eq!(back, session);
        assert_eq!((back.enabled("keyboard"), back.enabled("multi-touch"), back.enabled("stm")), (Some(1), Some(2), None));
        // Short, long or foreign bytes are refused.
        assert_eq!(Session::decode(&bytes[..bytes.len() - 1]), None);
        let mut long = bytes.clone();
        long.push(0);
        assert_eq!(Session::decode(&long), None);
        let mut foreign = bytes.clone();
        foreign[0] = 8;
        assert_eq!(Session::decode(&foreign), None);
        assert_eq!(Session::decode(&Session::new().encode()), Some(Session::new()));
    }
}
