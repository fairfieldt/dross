//! HCI packets between a Bluetooth controller's transport driver and the host (PROTOCOL.md): one message per
//! datagram, no handles. The driver (usbd's USB function) sends Info when a controller is ready, each event and ACL
//! packet it reassembles, and Gone when the controller leaves; the host (btd) sends commands and ACL packets, and
//! Query when it starts.
#![no_std]
extern crate alloc;
use alloc::vec::Vec;

pub const TAG: &[u8; 4] = b"BHCI";
pub const VERSION: u16 = 1;
pub const HEADER: usize = 8;
/// The largest ACL payload carried: what any controller's Read_Buffer_Size gives for BR/EDR (1021 for most).
pub const MAX_ACL_DATA: usize = 1024;
/// Indicator, ACL header and the largest payload.
pub const MAX_PACKET: usize = 1 + 4 + MAX_ACL_DATA;
pub const MAX_MESSAGE: usize = HEADER + MAX_PACKET;

pub const INFO: u16 = 1;
pub const PACKET: u16 = 2;
pub const GONE: u16 = 3;
pub const QUERY: u16 = 4;

/// The packet indicator (Vol 4 Part A §2), as bt-host's `hci::PacketType`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Command = 1,
    Acl = 2,
    Event = 4,
}

impl Kind {
    fn from(byte: u8) -> Option<Kind> {
        match byte {
            1 => Some(Kind::Command),
            2 => Some(Kind::Acl),
            4 => Some(Kind::Event),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bus {
    Usb = 1,
}

/// A controller that is there and ready for HCI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Info {
    pub vendor: u16,
    pub product: u16,
    pub release: u16,
    pub bus: Bus,
    /// 0 unknown, 1 low, 2 full, 3 high, 4 super.
    pub speed: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Message<'a> {
    Info(Info),
    /// A whole HCI packet, without its indicator.
    Packet(Kind, &'a [u8]),
    Gone,
    Query,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Invalid;

/// The length a whole packet of this kind has, from its header, if `bytes` holds at least the header.
pub fn packet_len(kind: Kind, bytes: &[u8]) -> Option<usize> {
    match kind {
        Kind::Command => bytes.get(2).map(|&n| 3 + n as usize),
        Kind::Event => bytes.get(1).map(|&n| 2 + n as usize),
        Kind::Acl => (bytes.len() >= 4).then(|| 4 + u16::from_le_bytes([bytes[2], bytes[3]]) as usize),
    }
}

fn header(op: u16, room: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER + room);
    out.extend_from_slice(TAG);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&op.to_le_bytes());
    out
}

pub fn encode(message: Message<'_>) -> Result<Vec<u8>, Invalid> {
    Ok(match message {
        Message::Info(info) => {
            if info.speed > 4 {
                return Err(Invalid);
            }
            let mut out = header(INFO, 8);
            out.extend_from_slice(&info.vendor.to_le_bytes());
            out.extend_from_slice(&info.product.to_le_bytes());
            out.extend_from_slice(&info.release.to_le_bytes());
            out.push(info.bus as u8);
            out.push(info.speed);
            out
        }
        Message::Packet(kind, packet) => {
            if packet.len() + 1 > MAX_PACKET || packet_len(kind, packet) != Some(packet.len()) {
                return Err(Invalid);
            }
            let mut out = header(PACKET, 1 + packet.len());
            out.push(kind as u8);
            out.extend_from_slice(packet);
            out
        }
        Message::Gone => header(GONE, 0),
        Message::Query => header(QUERY, 0),
    })
}

pub fn decode(bytes: &[u8]) -> Result<Message<'_>, Invalid> {
    if bytes.len() < HEADER || &bytes[..4] != TAG || bytes[4..6] != VERSION.to_le_bytes() {
        return Err(Invalid);
    }
    let op = u16::from_le_bytes([bytes[6], bytes[7]]);
    let body = &bytes[HEADER..];
    match op {
        INFO if body.len() == 8 && body[6] == Bus::Usb as u8 && body[7] <= 4 => Ok(Message::Info(Info {
            vendor: u16::from_le_bytes([body[0], body[1]]),
            product: u16::from_le_bytes([body[2], body[3]]),
            release: u16::from_le_bytes([body[4], body[5]]),
            bus: Bus::Usb,
            speed: body[7],
        })),
        PACKET if !body.is_empty() && body.len() <= MAX_PACKET => {
            let kind = Kind::from(body[0]).ok_or(Invalid)?;
            let packet = &body[1..];
            if packet_len(kind, packet) != Some(packet.len()) {
                return Err(Invalid);
            }
            Ok(Message::Packet(kind, packet))
        }
        GONE if body.is_empty() => Ok(Message::Gone),
        QUERY if body.is_empty() => Ok(Message::Query),
        _ => Err(Invalid),
    }
}

/// Puts whole packets back together from a stream of transfer pieces: an interrupt endpoint's events in packets of
/// its size, or a bulk endpoint's ACL data. A packet longer than `max` is dropped whole (counted), and the stream
/// starts again at the next transfer that could be a header, as Linux's btusb does when a packet doesn't fit.
pub struct Reassembler {
    kind: Kind,
    max: usize,
    buf: Vec<u8>,
    /// Bytes of a packet too long to keep, still to skip.
    skip: usize,
    pub dropped: u32,
}

impl Reassembler {
    pub fn new(kind: Kind, max: usize) -> Self {
        Self { kind, max, buf: Vec::new(), skip: 0, dropped: 0 }
    }

    /// Forgets a partial packet (a transfer was lost: the stream can no longer be trusted).
    pub fn clear(&mut self) {
        self.buf.clear();
        self.skip = 0;
    }

    /// Takes one transfer's bytes; calls `out` with each packet it completes.
    pub fn push(&mut self, mut data: &[u8], mut out: impl FnMut(&[u8])) {
        while !data.is_empty() {
            if self.skip > 0 {
                let n = self.skip.min(data.len());
                self.skip -= n;
                data = &data[n..];
                continue;
            }
            self.buf.extend_from_slice(data);
            data = &[];
            loop {
                let Some(total) = packet_len(self.kind, &self.buf) else { break };
                if total > self.max {
                    self.dropped += 1;
                    let have = self.buf.len();
                    if have < total {
                        self.buf.clear();
                        self.skip = total - have;
                        break;
                    }
                    // What came after the dropped packet is the next one's.
                    self.buf.drain(..total);
                    continue;
                }
                if self.buf.len() < total {
                    break;
                }
                out(&self.buf[..total]);
                self.buf.drain(..total);
            }
        }
    }

    pub fn pending(&self) -> usize {
        self.buf.len()
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec;

    #[test]
    fn messages_round_trip_and_bad_ones_are_refused() {
        let info = Info { vendor: 0x044e, product: 0x3001, release: 0x0525, bus: Bus::Usb, speed: 2 };
        let bytes = encode(Message::Info(info)).unwrap();
        assert_eq!(bytes, b"BHCI\x01\x00\x01\x00\x4e\x04\x01\x30\x25\x05\x01\x02");
        assert_eq!(decode(&bytes), Ok(Message::Info(info)));
        let reset = [0x03, 0x0c, 0x00];
        let bytes = encode(Message::Packet(Kind::Command, &reset)).unwrap();
        assert_eq!(&bytes[..9], b"BHCI\x01\x00\x02\x00\x01");
        assert_eq!(decode(&bytes), Ok(Message::Packet(Kind::Command, &reset[..])));
        let complete = [0x0e, 0x04, 0x01, 0x03, 0x0c, 0x00];
        assert_eq!(decode(&encode(Message::Packet(Kind::Event, &complete)).unwrap()), Ok(Message::Packet(Kind::Event, &complete[..])));
        let acl = [0x01, 0x20, 0x02, 0x00, 0xaa, 0xbb];
        assert_eq!(decode(&encode(Message::Packet(Kind::Acl, &acl)).unwrap()), Ok(Message::Packet(Kind::Acl, &acl[..])));
        assert_eq!(decode(&encode(Message::Gone).unwrap()), Ok(Message::Gone));
        assert_eq!(decode(&encode(Message::Query).unwrap()), Ok(Message::Query));
        // A length field that disagrees, an unknown indicator, a SCO packet, extra bytes, another version.
        assert_eq!(encode(Message::Packet(Kind::Event, &complete[..5])), Err(Invalid));
        assert_eq!(decode(b"BHCI\x01\x00\x02\x00\x03\x01\x00\x00"), Err(Invalid));
        assert_eq!(decode(b"BHCI\x01\x00\x02\x00\x07\x0e\x00"), Err(Invalid));
        assert_eq!(decode(b"BHCI\x01\x00\x03\x00\x00"), Err(Invalid));
        assert_eq!(decode(b"BHCI\x02\x00\x03\x00"), Err(Invalid));
        assert_eq!(decode(b"BHCI\x01\x00\x05\x00"), Err(Invalid));
        let mut long = vec![0x02, 0x01, 0x20];
        long.extend_from_slice(&((MAX_ACL_DATA + 1) as u16).to_le_bytes());
        long.resize(5 + MAX_ACL_DATA + 1, 0);
        let mut message = b"BHCI\x01\x00\x02\x00".to_vec();
        message.extend_from_slice(&long);
        assert_eq!(decode(&message), Err(Invalid));
    }

    #[test]
    fn events_come_back_whole_from_interrupt_packets_of_sixteen_bytes() {
        // Read_Local_Version_Information's Command Complete (14 bytes) then Read_BD_ADDR's (12), as a CSR module's
        // 16-byte interrupt packets carry them: the second starts inside the first packet's room.
        let version = [0x0e, 0x0c, 0x01, 0x01, 0x10, 0x00, 0x01, 0x6c, 0x08, 0x01, 0x0a, 0x00, 0x6c, 0x08];
        let address = [0x0e, 0x0a, 0x01, 0x09, 0x10, 0x00, 1, 2, 3, 4, 5, 6];
        let mut stream = version.to_vec();
        stream.extend_from_slice(&address);
        let mut r = Reassembler::new(Kind::Event, 2 + 255);
        let mut got = vec![];
        for piece in stream.chunks(16) {
            r.push(piece, |p| got.push(p.to_vec()));
        }
        assert_eq!(got, vec![version.to_vec(), address.to_vec()]);
        assert_eq!((r.pending(), r.dropped), (0, 0));
    }

    #[test]
    fn acl_data_split_and_joined_is_cut_at_each_packet() {
        let first = [0x01, 0x20, 0x05, 0x00, 1, 2, 3, 4, 5];
        let second = [0x01, 0x10, 0x03, 0x00, 6, 7, 8];
        let mut stream = first.to_vec();
        stream.extend_from_slice(&second);
        let mut r = Reassembler::new(Kind::Acl, 4 + 64);
        let mut got = vec![];
        r.push(&stream[..3], |p| got.push(p.to_vec()));
        r.push(&stream[3..11], |p| got.push(p.to_vec()));
        r.push(&stream[11..], |p| got.push(p.to_vec()));
        assert_eq!(got, vec![first.to_vec(), second.to_vec()]);
    }

    #[test]
    fn a_packet_over_the_bound_is_skipped_and_the_next_one_kept() {
        let mut r = Reassembler::new(Kind::Acl, 4 + 8);
        let mut got = vec![];
        let mut big = vec![0x01, 0x20, 20, 0];
        big.resize(24, 0x55);
        let small = [0x01, 0x20, 1, 0, 9];
        r.push(&big[..10], |p| got.push(p.to_vec()));
        r.push(&big[10..], |p| got.push(p.to_vec()));
        r.push(&small, |p| got.push(p.to_vec()));
        assert_eq!(got, vec![small.to_vec()]);
        assert_eq!(r.dropped, 1);
    }
}
