//! A controller and one LE mouse behind it, for tests of [`crate::host::HostBackend`] without a radio:
//! start-up, a discovery that finds the mouse, LE legacy pairing (Just Works) with key distribution,
//! encryption with the stored key, the mouse's GATT (boot protocol), its reports, and connections to
//! the accept list that wait while it is away. Host tests and the VM's bluetooth-reconnect-check use it.
use crate::host::Link;
use alloc::{collections::VecDeque, vec::Vec};
use bt_host::{
    crypto::{c1, reversed},
    hci::PacketType,
};

pub const MOUSE: [u8; 6] = [2, 0, 0, 0, 0, 0xC0];
/// This host's address, which pairing and connections use: the controller's public one (READ_BD_ADDR below).
pub const PUBLIC: [u8; 6] = [1, 2, 3, 4, 5, 6];
const REQUEST: [u8; 7] = [0x01, 0x00, 0x00, 0x05, 16, 0x00, 0x03];
const RESPONSE: [u8; 7] = [0x02, 0x03, 0x00, 0x01, 16, 0x00, 0x03];
const SRAND: [u8; 16] = [0x11; 16];

#[derive(Default)]
pub struct Air {
    pub to_host: VecDeque<(PacketType, Vec<u8>)>,
    pub linked: bool,
    /// The peer refuses pairing.
    pub refuse: bool,
    /// The mouse's GATT: Protocol Mode at 0x11, Boot Mouse Input at 0x13 with its configuration at 0x14.
    pub mode: Option<u8>,
    pub notifying: bool,
    /// The mouse is out of range: a connection to the accept list waits (`waiting`) until it is back.
    pub away: bool,
    pub waiting: bool,
    /// Connections to the accept list asked for.
    pub accept_list_connects: u32,
}
impl Air {
    fn event(&mut self, e: Vec<u8>) {
        self.to_host.push_back((PacketType::Event, e));
    }
    fn smp(&mut self, pdu: &[u8]) {
        self.l2cap(6, pdu);
    }
    fn att(&mut self, pdu: &[u8]) {
        self.l2cap(4, pdu);
    }
    fn l2cap(&mut self, cid: u16, pdu: &[u8]) {
        let mut p = alloc::vec![0x40, 0x20];
        p.extend_from_slice(&((pdu.len() + 4) as u16).to_le_bytes());
        p.extend_from_slice(&(pdu.len() as u16).to_le_bytes());
        p.extend_from_slice(&cid.to_le_bytes());
        p.extend_from_slice(pdu);
        self.to_host.push_back((PacketType::Acl, p));
    }
    /// The mouse is in range again: a wait for it connects.
    pub fn come_back(&mut self) {
        self.away = false;
        if core::mem::take(&mut self.waiting) {
            let mut e = alloc::vec![0x3E, 19, 0x01, 0x00, 0x40, 0x00, 0x00, 0x01];
            e.extend_from_slice(&MOUSE);
            e.extend_from_slice(&[0x18, 0x00, 0x00, 0x00, 0xC8, 0x00, 0x00]);
            self.event(e);
            self.linked = true;
        }
    }
    /// The mouse moves out of range: its link drops (Connection Timeout, 0x08).
    pub fn go_away(&mut self) {
        self.away = true;
        if core::mem::take(&mut self.linked) {
            self.notifying = false;
            self.event(alloc::vec![0x05, 4, 0x00, 0x40, 0x00, 0x08]);
        }
    }
    /// The mouse moves: a notification, if the host turned them on.
    pub fn report(&mut self, report: &[u8]) {
        if self.notifying {
            let mut pdu = alloc::vec![0x1B, 0x13, 0x00];
            pdu.extend_from_slice(report);
            self.att(&pdu);
        }
    }
    fn gatt(&mut self, pdu: &[u8]) {
        let start = || u16::from_le_bytes([pdu[1], pdu[2]]);
        match pdu[0] {
            // Read By Type, characteristic declarations.
            0x08 if start() <= 0x15 => self.att(&[
                0x09, 7, 0x10, 0x00, 0x06, 0x11, 0x00, 0x4E, 0x2A, 0x12, 0x00, 0x12, 0x13, 0x00, 0x33, 0x2A,
                0x15, 0x00, 0x02, 0x16, 0x00, 0x4B, 0x2A,
            ]),
            0x08 => self.att(&[0x01, 0x08, pdu[1], pdu[2], 0x0A]),
            // Find Information: the input report's configuration.
            0x04 if start() == 0x14 => self.att(&[0x05, 1, 0x14, 0x00, 0x02, 0x29]),
            0x04 => self.att(&[0x01, 0x04, pdu[1], pdu[2], 0x0A]),
            0x12 if pdu[1..] == [0x14, 0x00, 1, 0] => {
                self.notifying = true;
                self.att(&[0x13]);
            }
            0x52 if pdu[1..3] == [0x11, 0x00] => self.mode = Some(pdu[3]),
            _ => {}
        }
    }
}
impl Link for Air {
    fn send(&mut self, kind: PacketType, p: &[u8]) -> bool {
        if kind == PacketType::Acl {
            // Every packet's buffer comes back at once (E §7.7.19).
            self.event(alloc::vec![0x13, 5, 1, 0x40, 0x00, 1, 0]);
            let (cid, pdu) = (u16::from_le_bytes([p[6], p[7]]), &p[8..]);
            if cid == 4 {
                let pdu = pdu.to_vec();
                self.gatt(&pdu);
                return true;
            }
            assert_eq!(cid, 6, "SMP or ATT only on this link");
            match pdu[0] {
                0x01 if self.refuse => self.smp(&[0x05, 0x05]),
                0x01 => {
                    assert_eq!(pdu, REQUEST);
                    self.smp(&RESPONSE)
                }
                0x03 => {
                    let confirm = reversed(c1(&[0; 16], &reversed(SRAND), &reversed(RESPONSE), &reversed(REQUEST), 0,
                        &reversed(PUBLIC), 1, &reversed(MOUSE)));
                    let mut v = alloc::vec![0x03];
                    v.extend_from_slice(&confirm);
                    self.smp(&v);
                }
                0x04 => {
                    let mut v = alloc::vec![0x04];
                    v.extend_from_slice(&SRAND);
                    self.smp(&v);
                }
                _ => {}
            }
            return true;
        }
        let opcode = u16::from_le_bytes([p[0], p[1]]);
        let complete = |ret: &[u8]| {
            let mut e = alloc::vec![0x0E, 3 + ret.len() as u8, 1, p[0], p[1]];
            e.extend_from_slice(ret);
            e
        };
        let status = alloc::vec![0x0F, 4, 0, 1, p[0], p[1]];
        match opcode {
            0x1001 => self.event(complete(&[0, 0x0C, 0, 0, 0x0C, 0x0F, 0, 0, 0])),
            0x1009 => self.event(complete(&[0, 1, 2, 3, 4, 5, 6])),
            0x1005 => self.event(complete(&[0, 0xFD, 0x03, 0x40, 0x08, 0, 0x01, 0])),
            0x2002 => self.event(complete(&[0, 0xFB, 0, 0x0F])),
            0x200C if p[3] == 1 => {
                self.event(complete(&[0]));
                let mut r = alloc::vec![0x02, 1, 0, 1];
                r.extend_from_slice(&MOUSE);
                let data = [6, 0x09, b'M', b'o', b'u', b's', b'e', 3, 0x19, 0xC2, 0x03];
                r.push(data.len() as u8);
                r.extend_from_slice(&data);
                r.push(0xC8);
                let mut e = alloc::vec![0x3E, r.len() as u8];
                e.extend(r);
                self.event(e);
            }
            0x0401 => {
                self.event(status);
                self.event(alloc::vec![0x01, 1, 0]);
            }
            0x200D if p[7] == 1 => {
                self.accept_list_connects += 1;
                self.event(status);
                self.waiting = true;
                if !self.away {
                    self.come_back();
                }
            }
            // A cancelled wait completes with Unknown Connection Identifier (E §7.8.13).
            0x200E => {
                self.event(complete(&[0]));
                if core::mem::take(&mut self.waiting) {
                    self.event(alloc::vec![0x3E, 19, 0x01, 0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
                }
            }
            0x200D => {
                self.event(status);
                let mut e = alloc::vec![0x3E, 19, 0x01, 0x00, 0x40, 0x00, 0x00, 0x01];
                e.extend_from_slice(&MOUSE);
                e.extend_from_slice(&[0x18, 0x00, 0x00, 0x00, 0xC8, 0x00, 0x00]);
                self.event(e);
                self.linked = true;
            }
            0x2019 => {
                self.event(status);
                self.event(alloc::vec![0x08, 4, 0x00, 0x40, 0x00, 0x01]);
                // Key distribution once the link is encrypted, unless this is a reconnection.
                if p[5..13] == [0; 8] {
                    let mut ltk = alloc::vec![0x06];
                    ltk.extend_from_slice(&[0x5A; 16]);
                    self.smp(&ltk);
                    self.smp(&[0x07, 0x34, 0x12, 1, 2, 3, 4, 5, 6, 7, 8]);
                    let mut irk = alloc::vec![0x08];
                    irk.extend_from_slice(&[0x99; 16]);
                    self.smp(&irk);
                    let mut id = alloc::vec![0x09, 0x01];
                    id.extend_from_slice(&MOUSE);
                    self.smp(&id);
                }
            }
            0x0406 => {
                self.event(status);
                self.event(alloc::vec![0x05, 4, 0x00, 0x40, 0x00, 0x16]);
                self.linked = false;
            }
            _ => self.event(complete(&[0])),
        }
        true
    }
    fn recv(&mut self) -> Option<(PacketType, Vec<u8>)> {
        self.to_host.pop_front()
    }
    fn random(&mut self, out: &mut [u8]) {
        out.fill(0x5A);
    }
}

