//! A Service Discovery Protocol server with one record: the Hands-Free Profile Audio Gateway
//! (SDP 1.4 §3; the record's shape from HFP 1.8 §5.2 and the BlueZ constants
//! `lib/bluetooth/sdp.h`).
//!
//! A headset asks this before it opens its RFCOMM channel: which service record advertises the
//! Audio Gateway class, which RFCOMM server channel it uses, what profile version and which
//! features the gateway has. Answering it is the first thing an Apple headset waits for, and an
//! answer that does not name the channel it expects is why a headset goes quiet.
//!
//! Sans-I/O: [`Server::handle`] takes one request PDU and returns one response PDU.
//!
//! Choices, all of them refusing rather than approximating: requests with a continuation state are
//! answered `Invalid Continuation State` (this server never sends one, so it has nothing to
//! continue), a response that would exceed the client's maximum byte count is answered
//! `Insufficient Resources` rather than sent truncated, and a service record handle this server
//! does not have is answered `Invalid Service Record Handle`.

use alloc::vec;
use alloc::vec::Vec;

/// PDU identifiers (SDP 1.4 §4.1; BlueZ `lib/bluetooth/sdp.h`).
pub mod pdu {
    pub const ERROR_RSP: u8 = 0x01;
    pub const SERVICE_SEARCH_REQ: u8 = 0x02;
    pub const SERVICE_SEARCH_RSP: u8 = 0x03;
    pub const SERVICE_ATTRIBUTE_REQ: u8 = 0x04;
    pub const SERVICE_ATTRIBUTE_RSP: u8 = 0x05;
    pub const SERVICE_SEARCH_ATTRIBUTE_REQ: u8 = 0x06;
    pub const SERVICE_SEARCH_ATTRIBUTE_RSP: u8 = 0x07;
}

/// Error codes (SDP 1.4 §4.1).
pub mod error {
    pub const INVALID_SYNTAX: u16 = 0x0003;
    pub const INVALID_PDU_SIZE: u16 = 0x0004;
    pub const INVALID_CONTINUATION_STATE: u16 = 0x0005;
    pub const INSUFFICIENT_RESOURCES: u16 = 0x0006;
    pub const INVALID_SERVICE_RECORD_HANDLE: u16 = 0x0002;
}

/// Attribute identifiers this server has (SDP 1.4 §5.1, HFP 1.8 §5.2).
pub mod attr {
    pub const SERVICE_RECORD_HANDLE: u16 = 0x0000;
    pub const SERVICE_CLASS_ID_LIST: u16 = 0x0001;
    pub const PROTOCOL_DESCRIPTOR_LIST: u16 = 0x0004;
    pub const BROWSE_GROUP_LIST: u16 = 0x0005;
    pub const BLUETOOTH_PROFILE_DESCRIPTOR_LIST: u16 = 0x0009;
    pub const SERVICE_NAME: u16 = 0x0100;
    pub const SUPPORTED_FEATURES: u16 = 0x0311;
    /// Every attribute: what a client asks for when it asks for all of them.
    pub const ALL: u16 = 0xFFFF;
}

/// UUIDs as SDP carries them (Assigned Numbers).
pub mod uuid {
    /// L2CAP protocol.
    pub const L2CAP: u16 = 0x0100;
    /// RFCOMM protocol.
    pub const RFCOMM: u16 = 0x0003;
    /// PublicBrowseGroup, the root every client searches from.
    pub const PUBLIC_BROWSE_GROUP: u16 = 0x1002;
    /// Handsfree profile & Hands-Free Unit service class.
    pub const HANDS_FREE: u16 = 0x111E;
    /// HandsfreeAudioGateway service class.
    pub const HANDS_FREE_AUDIO_GATEWAY: u16 = 0x111F;
    /// GenericAudio service class (HFP 1.8 §5.2 Table 5.2).
    pub const GENERIC_AUDIO: u16 = 0x1203;
    /// The profile's version: 1.8.
    pub const HFP_1_8: u16 = 0x0108;
}

/// One attribute: its identifier and its already-encoded value (a data element).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Attribute {
    pub id: u16,
    pub value: Vec<u8>,
}

/// Data element headers (§3.1: type in bits 7:3, size index in bits 2:0).
fn element(element_type: u8, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(5 + body.len());
    if body.len() < 0x100 {
        out.push(element_type | 0x05);
        out.push(body.len() as u8);
    } else {
        out.push(element_type | 0x06);
        out.extend_from_slice(&(body.len() as u16).to_be_bytes());
    }
    out.extend_from_slice(body);
    out
}

/// A sequence of already-encoded elements.
pub fn sequence(items: &[Vec<u8>]) -> Vec<u8> {
    let mut body = Vec::new();
    for item in items {
        body.extend_from_slice(item);
    }
    element(0x30, &body)
}

/// An unsigned integer, in the fewest bytes that hold it.
pub fn uint(value: u32) -> Vec<u8> {
    if value <= 0xFF {
        vec_of(0x08, &[value as u8])
    } else if value <= 0xFFFF {
        vec_of(0x09, &(value as u16).to_be_bytes())
    } else {
        vec_of(0x0A, &value.to_be_bytes())
    }
}

/// A 16-bit UUID.
pub fn uuid16(value: u16) -> Vec<u8> {
    vec_of(0x19, &value.to_be_bytes())
}

/// Text.
pub fn text(value: &str) -> Vec<u8> {
    element(0x20, value.as_bytes())
}

fn vec_of(header: u8, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + body.len());
    out.push(header);
    out.extend_from_slice(body);
    out
}

/// The Hands-Free Profile Audio Gateway record. `features` is what the gateway claims in the
/// profile's own bit map (HFP 1.8 §5.2, the same bits as `+BRSF`'s gateway side), and
/// `rfcomm_channel` is the server channel of the RFCOMM channel it will accept: the headset reads
/// it here and connects to it.
pub fn hands_free_audio_gateway(rfcomm_channel: u8, features: u16) -> Vec<Attribute> {
    let l2cap = sequence(&[uuid16(uuid::L2CAP)]);
    let rfcomm = sequence(&[uuid16(uuid::RFCOMM), vec_of(0x08, &[rfcomm_channel])]);
    let mut attributes = vec![
        Attribute { id: attr::SERVICE_RECORD_HANDLE, value: uint(RECORD_HANDLE) },
        Attribute {
            id: attr::SERVICE_CLASS_ID_LIST,
            value: sequence(&[uuid16(uuid::HANDS_FREE_AUDIO_GATEWAY), uuid16(uuid::GENERIC_AUDIO)]),
        },
        Attribute {
            id: attr::PROTOCOL_DESCRIPTOR_LIST,
            value: sequence(&[l2cap, rfcomm]),
        },
        Attribute {
            id: attr::BROWSE_GROUP_LIST,
            value: sequence(&[uuid16(uuid::PUBLIC_BROWSE_GROUP)]),
        },
        Attribute {
            id: attr::BLUETOOTH_PROFILE_DESCRIPTOR_LIST,
            value: sequence(&[sequence(&[uuid16(uuid::HANDS_FREE), uint(uuid::HFP_1_8 as u32)])]),
        },
        Attribute { id: attr::SERVICE_NAME, value: text("Hands-Free Audio Gateway") },
        Attribute { id: attr::SUPPORTED_FEATURES, value: uint(features as u32) },
    ];
    attributes.sort_by_key(|a| a.id);
    attributes
}

/// Build an SDP `ServiceSearchAttributeRequest` (PDU 0x06) querying `ProtocolDescriptorList`
/// (`0x0004`) for UUID16 `service_uuid` (e.g. `0x111E` Hands-Free Unit).
pub fn encode_service_search_attr_req(tid: u16, service_uuid: u16) -> Vec<u8> {
    let pattern = sequence(&[uuid16(service_uuid)]);
    // SDP 1.4 §4.7.1: AttributeIDList contains uint16 (0x09) IDs or uint32 (0x0A) ranges.
    let attrs = sequence(&[vec_of(0x09, &attr::PROTOCOL_DESCRIPTOR_LIST.to_be_bytes())]);
    let mut body = Vec::with_capacity(pattern.len() + 2 + attrs.len() + 1);
    body.extend_from_slice(&pattern);
    body.extend_from_slice(&0x0200u16.to_be_bytes()); // MaximumAttributeByteCount
    body.extend_from_slice(&attrs);
    body.push(0x00); // ContinuationState = 0
    let mut pdu = Vec::with_capacity(5 + body.len());
    pdu.push(pdu::SERVICE_SEARCH_ATTRIBUTE_REQ);
    pdu.extend_from_slice(&tid.to_be_bytes());
    pdu.extend_from_slice(&(body.len() as u16).to_be_bytes());
    pdu.extend_from_slice(&body);
    pdu
}

/// Extract the RFCOMM server channel (`1..=30`) from an SDP `ServiceSearchAttributeResponse`
/// (`0x07`) containing `ProtocolDescriptorList` (`UUID16(0x0003)` followed by `uint8(channel)`).
pub fn parse_rfcomm_channel_from_sdp_rsp(pdu: &[u8]) -> Option<u8> {
    if pdu.len() < 7 || pdu[0] != pdu::SERVICE_SEARCH_ATTRIBUTE_RSP {
        return None;
    }
    // Pattern in ProtocolDescriptorList: 0x19 0x00 0x03 (UUID16 RFCOMM) followed by 0x08 <ch>.
    let body = &pdu[5..];
    for w in body.windows(5) {
        if w[0] == 0x19 && w[1] == 0x00 && w[2] == 0x03 && w[3] == 0x08 && (1..=30).contains(&w[4])
        {
            return Some(w[4]);
        }
    }
    None
}

/// The one record this server has.
pub const RECORD_HANDLE: u32 = 0x0001_0000;

/// The server: one record, and the answer to one request at a time.
pub struct Server {
    attributes: Vec<Attribute>,
}

impl Server {
    /// A server whose one record is the Audio Gateway.
    pub fn hands_free(rfcomm_channel: u8, features: u16) -> Self {
        Server { attributes: hands_free_audio_gateway(rfcomm_channel, features) }
    }

    /// The attribute this record has, if it has it.
    pub fn attribute(&self, id: u16) -> Option<&Attribute> {
        self.attributes.iter().find(|a| a.id == id)
    }

    /// Answers one request. `None` means the bytes are too short to carry even a transaction
    /// identifier, so nothing coherent can be said; every other request gets a response, an error
    /// response included.
    pub fn handle(&self, request: &[u8]) -> Option<Vec<u8>> {
        if request.len() < 5 {
            return None;
        }
        let id = request[0];
        let transaction = u16::from_be_bytes([request[1], request[2]]);
        let length = u16::from_be_bytes([request[3], request[4]]) as usize;
        if request.len() - 5 != length {
            return Some(error_response(transaction, error::INVALID_PDU_SIZE));
        }
        let body = &request[5..];
        Some(match id {
            pdu::SERVICE_SEARCH_REQ => match self.search(body) {
                Ok((uuids, max)) => self.search_response(transaction, &uuids, max),
                Err(code) => error_response(transaction, code),
            },
            pdu::SERVICE_ATTRIBUTE_REQ => match self.attributes_request(body) {
                Ok((handle, max, ids)) => self.attribute_response(transaction, handle, &ids, max),
                Err(code) => error_response(transaction, code),
            },
            pdu::SERVICE_SEARCH_ATTRIBUTE_REQ => match self.search_attribute_request(body) {
                Ok((uuids, max, ids)) => self.search_attribute_response(transaction, &uuids, &ids, max),
                Err(code) => error_response(transaction, code),
            },
            _ => error_response(transaction, error::INVALID_SYNTAX),
        })
    }

    /// A service search pattern: the UUIDs a record must carry, a maximum record count and a
    /// continuation state.
    fn search(&self, body: &[u8]) -> Result<(Vec<u16>, u16), u16> {
        let (uuids, rest) = parse_uuid_sequence(body)?;
        if rest.len() < 3 {
            return Err(error::INVALID_PDU_SIZE);
        }
        let max = u16::from_be_bytes([rest[0], rest[1]]);
        parse_continuation(&rest[2..])?;
        Ok((uuids, max))
    }

    fn attributes_request(&self, body: &[u8]) -> Result<(u32, u16, Vec<(u16, u16)>), u16> {
        if body.len() < 6 {
            return Err(error::INVALID_PDU_SIZE);
        }
        let handle = u32::from_be_bytes([body[0], body[1], body[2], body[3]]);
        let max = u16::from_be_bytes([body[4], body[5]]);
        let (ids, rest) = parse_attribute_ids(&body[6..])?;
        parse_continuation(rest)?;
        Ok((handle, max, ids))
    }

    fn search_attribute_request(&self, body: &[u8]) -> Result<(Vec<u16>, u16, Vec<(u16, u16)>), u16> {
        let (uuids, rest) = parse_uuid_sequence(body)?;
        if rest.len() < 2 {
            return Err(error::INVALID_PDU_SIZE);
        }
        let max = u16::from_be_bytes([rest[0], rest[1]]);
        let (ids, rest) = parse_attribute_ids(&rest[2..])?;
        parse_continuation(rest)?;
        Ok((uuids, max, ids))
    }

    /// Whether the record carries every UUID in the pattern. This server has one record, and it
    /// matches only if every UUID asked for is one the record lists.
    fn matches(&self, pattern: &[u16]) -> bool {
        let class = self.attribute(attr::SERVICE_CLASS_ID_LIST).map(|a| &a.value[..]).unwrap_or(&[]);
        let browse = self.attribute(attr::BROWSE_GROUP_LIST).map(|a| &a.value[..]).unwrap_or(&[]);
        pattern.iter().all(|uuid| lists_uuid(class, *uuid) || lists_uuid(browse, *uuid))
    }

    fn search_response(&self, transaction: u16, pattern: &[u16], max: u16) -> Vec<u8> {
        let mut records = Vec::new();
        if self.matches(pattern) && max > 0 {
            records.extend_from_slice(&RECORD_HANDLE.to_be_bytes());
        }
        let count = (records.len() / 4) as u16;
        let mut body = Vec::with_capacity(6 + records.len());
        body.extend_from_slice(&count.to_be_bytes());
        body.extend_from_slice(&count.to_be_bytes());
        body.extend_from_slice(&records);
        body.push(0); // ContinuationState: 0 bytes, there is nothing more
        response(pdu::SERVICE_SEARCH_RSP, transaction, &body)
    }

    /// The attributes selected by `ids`, in ascending order.
    fn selected(&self, ids: &[(u16, u16)]) -> Vec<&Attribute> {
        self.attributes
            .iter()
            .filter(|a| ids.iter().any(|(lo, hi)| (*lo == attr::ALL) || (a.id >= *lo && a.id <= *hi)))
            .collect()
    }

    /// An attribute list DES (SDP 1.4 §4.6.2): Data Element Sequence of `uint16(id), value` pairs.
    fn attribute_list(attributes: &[&Attribute]) -> Vec<u8> {
        let mut items = Vec::with_capacity(attributes.len() * 2);
        for attribute in attributes {
            items.push(vec_of(0x09, &attribute.id.to_be_bytes()));
            items.push(attribute.value.clone());
        }
        sequence(&items)
    }

    fn attribute_response(&self, transaction: u16, handle: u32, ids: &[(u16, u16)], max: u16) -> Vec<u8> {
        if handle != RECORD_HANDLE {
            return error_response(transaction, error::INVALID_SERVICE_RECORD_HANDLE);
        }
        let list = Self::attribute_list(&self.selected(ids));
        if list.len() > max as usize {
            return error_response(transaction, error::INSUFFICIENT_RESOURCES);
        }
        let mut body = Vec::with_capacity(3 + list.len());
        body.extend_from_slice(&(list.len() as u16).to_be_bytes());
        body.extend_from_slice(&list);
        body.push(0);
        response(pdu::SERVICE_ATTRIBUTE_RSP, transaction, &body)
    }

    fn search_attribute_response(&self, transaction: u16, pattern: &[u16], ids: &[(u16, u16)], max: u16) -> Vec<u8> {
        // SDP 1.4 §4.7.2: AttributeLists is a DES of AttributeList DESs (empty DES `35 00` if no match).
        let lists = if self.matches(pattern) {
            let record = Self::attribute_list(&self.selected(ids));
            sequence(&[record])
        } else {
            sequence(&[])
        };
        if lists.len() > max as usize {
            return error_response(transaction, error::INSUFFICIENT_RESOURCES);
        }
        let mut body = Vec::with_capacity(3 + lists.len());
        body.extend_from_slice(&(lists.len() as u16).to_be_bytes());
        body.extend_from_slice(&lists);
        body.push(0);
        response(pdu::SERVICE_SEARCH_ATTRIBUTE_RSP, transaction, &body)
    }
}

/// A response PDU: identifier, transaction, parameter length, parameters.
fn response(id: u8, transaction: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(5 + body.len());
    out.push(id);
    out.extend_from_slice(&transaction.to_be_bytes());
    out.extend_from_slice(&(body.len() as u16).to_be_bytes());
    out.extend_from_slice(body);
    out
}

/// An error response: the error code as a 16-bit integer, then no continuation state.
pub fn error_response(transaction: u16, code: u16) -> Vec<u8> {
    response(pdu::ERROR_RSP, transaction, &code.to_be_bytes())
}

/// Reads one data element's header: type (bits 7:3) and the body, or `Invalid Syntax`.
fn element_at(bytes: &[u8], at: usize) -> Result<(u8, usize, usize), u16> {
    let header = *bytes.get(at).ok_or(error::INVALID_SYNTAX)?;
    let element_type = header & 0xF8;
    let (length, body) = match header & 0x07 {
        0 => (0, at + 1),
        1 => (2, at + 1),
        2 => (4, at + 1),
        3 => (8, at + 1),
        4 => (16, at + 1),
        5 => (*bytes.get(at + 1).ok_or(error::INVALID_SYNTAX)? as usize, at + 2),
        6 => {
            let a = *bytes.get(at + 1).ok_or(error::INVALID_SYNTAX)? as usize;
            let b = *bytes.get(at + 2).ok_or(error::INVALID_SYNTAX)? as usize;
            (a << 8 | b, at + 3)
        }
        7 => {
            let mut n = 0usize;
            for i in 0..4 {
                n = n << 8 | *bytes.get(at + 1 + i).ok_or(error::INVALID_SYNTAX)? as usize;
            }
            (n, at + 5)
        }
        _ => return Err(error::INVALID_SYNTAX),
    };
    if body + length > bytes.len() {
        return Err(error::INVALID_SYNTAX);
    }
    Ok((element_type, body, length))
}

/// A service search pattern: a sequence of 16-bit UUIDs. A 128-bit UUID can never match this
/// server's record, so it parses and matches nothing.
fn parse_uuid_sequence(bytes: &[u8]) -> Result<(Vec<u16>, &[u8]), u16> {
    let (element_type, body, length) = element_at(bytes, 0)?;
    if element_type != 0x30 {
        return Err(error::INVALID_SYNTAX);
    }
    let sequence = &bytes[body..body + length];
    let mut uuids = Vec::new();
    let mut at = 0;
    while at < sequence.len() {
        let (kind, start, len) = element_at(sequence, at)?;
        let value = &sequence[start..start + len];
        match (kind, len) {
            (0x18, 2) => uuids.push(u16::from_be_bytes([value[0], value[1]])),
            (0x18, 4) | (0x18, 16) => {
                // A UUID wider than 16 bits is not in this record. Keep it as an impossible value
                // so that the pattern cannot match.
                uuids.push(0x0000);
            }
            _ => return Err(error::INVALID_SYNTAX),
        }
        at = start + len;
    }
    Ok((uuids, &bytes[body + length..]))
}

/// Whether an encoded sequence of 16-bit UUIDs names this one.
fn lists_uuid(sequence: &[u8], uuid: u16) -> bool {
    sequence.windows(3).any(|w| w[0] == 0x19 && w[1..] == uuid.to_be_bytes() && true)
}

/// An attribute ID list: a sequence of 16-bit identifiers and of 32-bit ranges.
fn parse_attribute_ids(bytes: &[u8]) -> Result<(Vec<(u16, u16)>, &[u8]), u16> {
    let (element_type, body, length) = element_at(bytes, 0)?;
    if element_type != 0x30 {
        return Err(error::INVALID_SYNTAX);
    }
    let list = &bytes[body..body + length];
    let mut ids = Vec::new();
    let mut at = 0;
    while at < list.len() {
        let (kind, start, len) = element_at(list, at)?;
        let value = &list[start..start + len];
        match (kind, len) {
            // Both are unsigned integers: a 2-byte one names a single attribute, a 4-byte one a range.
            (0x08, 2) => ids.push((u16::from_be_bytes([value[0], value[1]]), u16::from_be_bytes([value[0], value[1]]))),
            (0x08, 4) => ids.push((
                u16::from_be_bytes([value[0], value[1]]),
                u16::from_be_bytes([value[2], value[3]]),
            )),
            _ => return Err(error::INVALID_SYNTAX),
        }
        at = start + len;
    }
    Ok((ids, &bytes[body + length..]))
}

/// A continuation state must be empty: this server never hands one out, so a request that carries
/// one is asking for a page it was never given.
fn parse_continuation(bytes: &[u8]) -> Result<(), u16> {
    match bytes.split_first() {
        Some((&0, _)) => Ok(()),
        _ => Err(error::INVALID_CONTINUATION_STATE),
    }
}

/// Parsing a request the way a client builds it, for tests and for the fake headset.
pub fn request(id: u8, transaction: u16, body: &[u8]) -> Vec<u8> {
    response(id, transaction, body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn search(receiver: &[u16]) -> Vec<u8> {
        let pattern = sequence(&receiver.iter().map(|u| uuid16(*u)).collect::<Vec<_>>());
        let mut body = pattern;
        body.extend_from_slice(&0x0100u16.to_be_bytes());
        body.push(0);
        request(pdu::SERVICE_SEARCH_REQ, 0x1234, &body)
    }

    #[test]
    fn the_gateway_record_is_found_by_its_class_and_names_its_channel() {
        let server = Server::hands_free(1, 0x0304);
        let response = server.handle(&search(&[uuid::HANDS_FREE_AUDIO_GATEWAY])).expect("a response");
        assert_eq!(response[0], pdu::SERVICE_SEARCH_RSP);
        assert_eq!(&response[1..3], &0x1234u16.to_be_bytes());
        let body = &response[5..];
        assert_eq!(u16::from_be_bytes([body[0], body[1]]), 1, "one record in all");
        assert_eq!(u16::from_be_bytes([body[2], body[3]]), 1, "one in this page");
        assert_eq!(&body[4..8], &RECORD_HANDLE.to_be_bytes());
        assert_eq!(body[8], 0, "no continuation state");
        // Another profile's class is not this record.
        let none = server.handle(&search(&[0x1108])).expect("a response");
        assert_eq!(u16::from_be_bytes([none[5], none[6]]), 0);
        // A pattern of two UUIDs matches only if both are in the record: the browse group is.
        let both = server.handle(&search(&[uuid::HANDS_FREE_AUDIO_GATEWAY, uuid::PUBLIC_BROWSE_GROUP])).unwrap();
        assert_eq!(u16::from_be_bytes([both[5], both[6]]), 1);
        let mixed = server.handle(&search(&[uuid::HANDS_FREE_AUDIO_GATEWAY, 0x1108])).unwrap();
        assert_eq!(u16::from_be_bytes([mixed[5], mixed[6]]), 0);
    }

    #[test]
    fn the_protocol_descriptor_list_is_l2cap_psm_3_and_the_rfcomm_channel() {
        let server = Server::hands_free(1, 0x0304);
        let ids = sequence(&[vec_of(0x09, &0x0004u16.to_be_bytes())]);
        let mut body = RECORD_HANDLE.to_be_bytes().to_vec();
        body.extend_from_slice(&0x0100u16.to_be_bytes());
        body.extend_from_slice(&ids);
        body.push(0);
        let response = server.handle(&request(pdu::SERVICE_ATTRIBUTE_REQ, 7, &body)).expect("a response");
        assert_eq!(response[0], pdu::SERVICE_ATTRIBUTE_RSP);
        // The one attribute is uint16(0x0004) inside an AttributeList DES, naming L2CAP + RFCOMM ch 1.
        let list = &response[7..];
        assert_eq!(list[0], 0x35, "AttributeList DES");
        assert_eq!(&list[2..5], &[0x09, 0x00, 0x04]);
        // L2CAP, then RFCOMM (channel 1), each as its own sequence per HFP 1.8 Table 5.2.
        let l2cap = [0x35, 0x03, 0x19, 0x01, 0x00];
        let rfcomm = [0x19, 0x00, 0x03, 0x08, 0x01];
        assert!(list.windows(l2cap.len()).any(|w| w == l2cap), "{list:02x?}");
        assert!(list.windows(rfcomm.len()).any(|w| w == rfcomm), "{list:02x?}");
    }

    #[test]
    fn asking_for_every_attribute_returns_the_handle_and_the_features() {
        let server = Server::hands_free(1, 0x0304);
        let ids = sequence(&[vec_of(0x09, &attr::ALL.to_be_bytes())]);
        let mut body = RECORD_HANDLE.to_be_bytes().to_vec();
        body.extend_from_slice(&0xFFFFu16.to_be_bytes());
        body.extend_from_slice(&ids);
        body.push(0);
        let response = server.handle(&request(pdu::SERVICE_ATTRIBUTE_REQ, 7, &body)).expect("a response");
        let count = u16::from_be_bytes([response[5], response[6]]) as usize;
        let list = &response[7..7 + count];
        // AttributeList DES starts with 0x35 <len>, then uint16(0x0000) + handle value.
        assert_eq!(list[0], 0x35);
        assert_eq!(&list[2..5], &[0x09, 0x00, 0x00]);
        assert_eq!(&list[5..10], &[0x0A, 0x00, 0x01, 0x00, 0x00]);
        // Attribute uint16(0x0311) with the gateway's features.
        let features = [0x09, 0x03, 0x11, 0x09, 0x03, 0x04];
        assert!(list.windows(features.len()).any(|w| w == features), "{list:02x?}");
        // And the profile descriptor names the Hands-Free Profile (0x111E) at version 1.8.
        let version = [0x19, 0x11, 0x1E, 0x09, 0x01, 0x08];
        assert!(list.windows(version.len()).any(|w| w == version), "{list:02x?}");
        assert_eq!(response[7 + count], 0);
    }

    #[test]
    fn a_search_for_attributes_answers_one_sequence_per_matching_record() {
        let server = Server::hands_free(1, 0x0304);
        let mut body = sequence(&[uuid16(uuid::HANDS_FREE_AUDIO_GATEWAY)]);
        body.extend_from_slice(&0xFFFFu16.to_be_bytes());
        body.extend_from_slice(&sequence(&[vec_of(0x0A, &(0x0000_0004u32).to_be_bytes())]));
        body.push(0);
        let response = server.handle(&request(pdu::SERVICE_SEARCH_ATTRIBUTE_REQ, 9, &body)).expect("a response");
        assert_eq!(response[0], pdu::SERVICE_SEARCH_ATTRIBUTE_RSP);
        let count = u16::from_be_bytes([response[5], response[6]]) as usize;
        assert!(count > 0);
        assert_eq!(response[7], 0x35, "a sequence of attributes");
        assert_eq!(response[7 + count], 0, "no continuation state");
    }

    #[test]
    fn an_unknown_record_handle_is_refused() {
        let server = Server::hands_free(1, 0x0304);
        let mut body = 0x0002_0000u32.to_be_bytes().to_vec();
        body.extend_from_slice(&0x0100u16.to_be_bytes());
        body.extend_from_slice(&sequence(&[vec_of(0x09, &0x0004u16.to_be_bytes())]));
        body.push(0);
        let response = server.handle(&request(pdu::SERVICE_ATTRIBUTE_REQ, 3, &body)).expect("a response");
        assert_eq!(response[0], pdu::ERROR_RSP);
        assert_eq!(&response[5..7], &error::INVALID_SERVICE_RECORD_HANDLE.to_be_bytes());
        assert_eq!(response.len(), 7, "no continuation state in an error");
    }

    #[test]
    fn a_continuation_state_nobody_handed_out_is_refused() {
        let server = Server::hands_free(1, 0x0304);
        let mut request_bytes = search(&[uuid::HANDS_FREE_AUDIO_GATEWAY]);
        *request_bytes.last_mut().unwrap() = 4;
        request_bytes.push(0xDE);
        request_bytes.push(0xAD);
        request_bytes.push(0xBE);
        request_bytes.push(0xEF);
        // Its length field still says what it said: the extra bytes make the PDU malformed, which
        // is its own refusal, so fix the length to isolate the continuation state.
        let length = (request_bytes.len() - 5) as u16;
        request_bytes[3..5].copy_from_slice(&length.to_be_bytes());
        let response = server.handle(&request_bytes).expect("a response");
        assert_eq!(response[0], pdu::ERROR_RSP);
        assert_eq!(&response[5..7], &error::INVALID_CONTINUATION_STATE.to_be_bytes());
    }

    #[test]
    fn a_maximum_that_cannot_hold_the_answer_is_refused_not_truncated() {
        let server = Server::hands_free(1, 0x0304);
        let mut body = RECORD_HANDLE.to_be_bytes().to_vec();
        body.extend_from_slice(&8u16.to_be_bytes());
        body.extend_from_slice(&sequence(&[vec_of(0x09, &attr::ALL.to_be_bytes())]));
        body.push(0);
        let response = server.handle(&request(pdu::SERVICE_ATTRIBUTE_REQ, 3, &body)).expect("a response");
        assert_eq!(response[0], pdu::ERROR_RSP);
        assert_eq!(&response[5..7], &error::INSUFFICIENT_RESOURCES.to_be_bytes());
    }

    #[test]
    fn malformed_requests_are_answered_or_dropped() {
        let server = Server::hands_free(1, 0x0304);
        assert_eq!(server.handle(&[0x02, 0x00]), None, "too short for a transaction identifier");
        // A length that does not match the bytes present.
        let mut short = search(&[uuid::HANDS_FREE_AUDIO_GATEWAY]);
        short.push(0);
        assert_eq!(
            server.handle(&short).map(|r| r[5..7].to_vec()),
            Some(error::INVALID_PDU_SIZE.to_be_bytes().to_vec())
        );
        // A pattern that is not a sequence.
        let mut body = vec_of(0x09, &0x111Fu16.to_be_bytes());
        body.extend_from_slice(&0x0100u16.to_be_bytes());
        body.push(0);
        let response = server.handle(&request(pdu::SERVICE_SEARCH_REQ, 1, &body)).expect("a response");
        assert_eq!(response[0], pdu::ERROR_RSP);
        // An unknown PDU identifier.
        let response = server.handle(&request(0x7F, 1, &[])).expect("a response");
        assert_eq!(&response[5..7], &error::INVALID_SYNTAX.to_be_bytes());
    }
}
