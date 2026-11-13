//! L2CAP basic frames on LE fixed channels (Vol 3 Part A §3.1, §2.1) and their carriage in HCI
//! ACL packets (Vol 4 Part E §5.4.2), plus the few LE signaling replies a central owes (§4).

use alloc::vec::Vec;

use crate::hci::{self, Boundary};
use crate::{Error, le16};

/// Attribute protocol fixed channel on LE-U (§2.1).
pub const CID_ATT: u16 = 0x0004;
/// LE signaling fixed channel (§2.1).
pub const CID_LE_SIGNALING: u16 = 0x0005;
/// Basic L2CAP header: Length, Channel ID (§3.1).
pub const HEADER_LEN: usize = 4;

/// A basic frame: Length (of the payload), Channel ID, payload (§3.1).
pub fn basic_frame(cid: u16, payload: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(HEADER_LEN + payload.len());
    f.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    f.extend_from_slice(&cid.to_le_bytes());
    f.extend_from_slice(payload);
    f
}

/// Splits a basic frame into HCI ACL packets of at most `max_data` data bytes each (the LE
/// buffer length from LE_Read_Buffer_Size). The first carries boundary 0b00, the rest 0b01
/// (Vol 4 Part E §5.4.2). Each packet costs one controller buffer.
pub fn fragment(handle: u16, cid: u16, payload: &[u8], max_data: u16) -> Vec<Vec<u8>> {
    let frame = basic_frame(cid, payload);
    let step = (max_data as usize).max(1);
    frame
        .chunks(step)
        .enumerate()
        .map(|(i, c)| {
            hci::encode_acl(handle, if i == 0 { Boundary::FirstNonFlushable } else { Boundary::Continuing }, c)
        })
        .collect()
}

/// Rebuilds basic frames from ACL fragments of one connection.
#[derive(Debug)]
pub struct Reassembler {
    buf: Vec<u8>,
    active: bool,
    max_payload: usize,
    /// Partial frames discarded because a new first fragment arrived.
    pub abandoned: u32,
}

impl Reassembler {
    /// `max_payload` bounds the L2CAP payload accepted; longer frames are dropped.
    pub fn new(max_payload: usize) -> Self {
        Reassembler { buf: Vec::new(), active: false, max_payload, abandoned: 0 }
    }

    fn expected(&self) -> Option<usize> {
        (self.buf.len() >= HEADER_LEN).then(|| HEADER_LEN + le16(&self.buf, 0) as usize)
    }

    /// Adds one fragment. Returns the channel and payload when a frame is complete. A continuing
    /// fragment with nothing to continue, a frame longer than its header says, or one above the
    /// bound is an error and is dropped.
    pub fn push(&mut self, boundary: Boundary, data: &[u8]) -> Result<Option<(u16, Vec<u8>)>, Error> {
        match boundary {
            Boundary::FirstNonFlushable | Boundary::FirstFlushable => {
                if self.active {
                    self.abandoned += 1;
                }
                self.buf.clear();
                self.active = true;
            }
            Boundary::Continuing if !self.active => return Err(Error::Malformed),
            Boundary::Continuing => {}
        }
        self.buf.extend_from_slice(data);
        let Some(total) = self.expected() else { return Ok(None) };
        if total - HEADER_LEN > self.max_payload || self.buf.len() > total {
            self.active = false;
            self.buf.clear();
            return Err(Error::Malformed);
        }
        if self.buf.len() < total {
            return Ok(None);
        }
        self.active = false;
        let cid = le16(&self.buf, 2);
        let payload = self.buf.split_off(HEADER_LEN);
        self.buf.clear();
        Ok(Some((cid, payload)))
    }
}

/// LE signaling command codes (§4).
pub mod signal {
    pub const COMMAND_REJECT: u8 = 0x01;
    pub const DISCONNECTION_REQUEST: u8 = 0x06;
    pub const CONNECTION_PARAMETER_UPDATE_REQUEST: u8 = 0x12;
    pub const CONNECTION_PARAMETER_UPDATE_RESPONSE: u8 = 0x13;
    pub const LE_CREDIT_BASED_CONNECTION_REQUEST: u8 = 0x14;
    pub const CREDIT_BASED_CONNECTION_REQUEST: u8 = 0x17;
    pub const CREDIT_BASED_RECONFIGURE_REQUEST: u8 = 0x19;
}

/// The reply a central sends to one LE signaling packet, or `None` for packets that need none
/// (responses, credit indications, identifier 0). A Connection Parameter Update Request is
/// rejected (§4.20, result 0x0001): this host does not change connection parameters. Other
/// requests get Command Reject, reason "command not understood" (§4.1, 0x0000).
pub fn signaling_reply(packet: &[u8]) -> Result<Option<Vec<u8>>, Error> {
    if packet.len() < 4 || le16(packet, 2) as usize != packet.len() - 4 {
        return Err(Error::Malformed);
    }
    let (code, id) = (packet[0], packet[1]);
    if id == 0 {
        return Ok(None);
    }
    let reply = |code: u8, word: u16| {
        let mut r = Vec::with_capacity(6);
        r.extend_from_slice(&[code, id, 2, 0]);
        r.extend_from_slice(&word.to_le_bytes());
        r
    };
    Ok(match code {
        signal::CONNECTION_PARAMETER_UPDATE_REQUEST => Some(reply(signal::CONNECTION_PARAMETER_UPDATE_RESPONSE, 1)),
        signal::DISCONNECTION_REQUEST
        | signal::LE_CREDIT_BASED_CONNECTION_REQUEST
        | signal::CREDIT_BASED_CONNECTION_REQUEST
        | signal::CREDIT_BASED_RECONFIGURE_REQUEST => Some(reply(signal::COMMAND_REJECT, 0)),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    // §3.1 basic frame inside §5.4.2 ACL packets: 60-byte payload over 27-byte LE buffers makes
    // 64 bytes of frame in three fragments, boundary 00 then 01, 01.
    #[test]
    fn fragments_by_buffer_length() {
        let payload: Vec<u8> = (0..60).collect();
        let f = fragment(0x0040, CID_ATT, &payload, 27);
        assert_eq!(f.len(), 3);
        assert_eq!(&f[0][..8], &[0x40, 0x00, 27, 0, 60, 0, 0x04, 0x00]);
        assert_eq!(&f[1][..4], &[0x40, 0x10, 27, 0]);
        assert_eq!(&f[2][..4], &[0x40, 0x10, 10, 0]);
        let mut r = Reassembler::new(100);
        let mut out = None;
        for p in &f {
            let (h, d) = hci::parse_acl(p).unwrap();
            assert_eq!(h.handle, 0x40);
            out = r.push(h.boundary, d).unwrap();
        }
        assert_eq!(out, Some((CID_ATT, payload)));
    }

    #[test]
    fn reassembly_errors() {
        let mut r = Reassembler::new(10);
        // Continuing fragment with no first fragment.
        assert_eq!(r.push(Boundary::Continuing, &[1, 2]), Err(Error::Malformed));
        // Header split across fragments still works.
        assert_eq!(r.push(Boundary::FirstFlushable, &[3, 0]), Ok(None));
        assert_eq!(r.push(Boundary::Continuing, &[4, 0, 9]), Ok(None));
        // A new first fragment abandons the partial frame.
        assert_eq!(r.push(Boundary::FirstFlushable, &[1, 0, 4, 0, 7]), Ok(Some((4, vec![7]))));
        assert_eq!(r.abandoned, 1);
        // Above the payload bound.
        assert_eq!(r.push(Boundary::FirstFlushable, &[11, 0, 4, 0]), Err(Error::Malformed));
        // More bytes than the header says.
        assert_eq!(r.push(Boundary::FirstFlushable, &[1, 0, 4, 0, 7, 8]), Err(Error::Malformed));
        assert_eq!(r.push(Boundary::Continuing, &[0]), Err(Error::Malformed));
    }

    // §4.20 reject a parameter update; §4.1 Command Reject 0x0000 for other requests; nothing
    // for responses.
    #[test]
    fn signaling_replies() {
        let upd = [0x12, 0x07, 8, 0, 6, 0, 12, 0, 0, 0, 0xC8, 0];
        assert_eq!(signaling_reply(&upd), Ok(Some(vec![0x13, 0x07, 2, 0, 1, 0])));
        let disc = [0x06, 0x02, 4, 0, 0x40, 0, 0x40, 0];
        assert_eq!(signaling_reply(&disc), Ok(Some(vec![0x01, 0x02, 2, 0, 0, 0])));
        assert_eq!(signaling_reply(&[0x13, 0x01, 2, 0, 0, 0]), Ok(None));
        assert_eq!(signaling_reply(&[0x12, 0x00, 0, 0]), Ok(None));
        assert_eq!(signaling_reply(&[0x12, 0x01, 8, 0]), Err(Error::Malformed));
    }
}
