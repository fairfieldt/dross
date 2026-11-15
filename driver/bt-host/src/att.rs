//! Attribute protocol PDUs for a client (Vol 3 Part F §3.4).

use alloc::vec::Vec;

use crate::{Error, le16};

/// Default and minimum ATT_MTU on LE (§3.2.8).
pub const DEFAULT_MTU: u16 = 23;
/// Largest ATT_MTU this host offers: a 512-octet attribute value (§3.2.9) plus the 5 octets of
/// opcode, handle and offset that the longest PDU adds; the value common LE stacks use.
pub const MAX_MTU: u16 = 517;

/// Attribute opcodes (§3.4.8).
pub mod opcode {
    pub const ERROR_RSP: u8 = 0x01;
    pub const EXCHANGE_MTU_REQ: u8 = 0x02;
    pub const EXCHANGE_MTU_RSP: u8 = 0x03;
    pub const FIND_INFORMATION_REQ: u8 = 0x04;
    pub const FIND_INFORMATION_RSP: u8 = 0x05;
    pub const FIND_BY_TYPE_VALUE_REQ: u8 = 0x06;
    pub const READ_BY_TYPE_REQ: u8 = 0x08;
    pub const READ_BY_TYPE_RSP: u8 = 0x09;
    pub const READ_REQ: u8 = 0x0A;
    pub const READ_RSP: u8 = 0x0B;
    pub const READ_BLOB_REQ: u8 = 0x0C;
    pub const READ_MULTIPLE_REQ: u8 = 0x0E;
    pub const READ_BY_GROUP_TYPE_REQ: u8 = 0x10;
    pub const WRITE_REQ: u8 = 0x12;
    pub const WRITE_RSP: u8 = 0x13;
    pub const WRITE_CMD: u8 = 0x52;
    pub const PREPARE_WRITE_REQ: u8 = 0x16;
    pub const EXECUTE_WRITE_REQ: u8 = 0x18;
    pub const HANDLE_VALUE_NTF: u8 = 0x1B;
    pub const HANDLE_VALUE_IND: u8 = 0x1D;
    pub const HANDLE_VALUE_CFM: u8 = 0x1E;
    pub const READ_MULTIPLE_VARIABLE_REQ: u8 = 0x20;
}

/// Error codes (§3.4.1.1).
pub mod error_code {
    pub const INVALID_HANDLE: u8 = 0x01;
    pub const READ_NOT_PERMITTED: u8 = 0x02;
    pub const INVALID_PDU: u8 = 0x04;
    pub const INSUFFICIENT_AUTHENTICATION: u8 = 0x05;
    pub const REQUEST_NOT_SUPPORTED: u8 = 0x06;
    pub const ATTRIBUTE_NOT_FOUND: u8 = 0x0A;
    pub const INSUFFICIENT_ENCRYPTION: u8 = 0x0F;
}

/// Requests a server can receive; a client-only host answers them with Request Not Supported.
pub fn is_request(op: u8) -> bool {
    use opcode::*;
    matches!(
        op,
        EXCHANGE_MTU_REQ
            | FIND_INFORMATION_REQ
            | FIND_BY_TYPE_VALUE_REQ
            | READ_BY_TYPE_REQ
            | READ_REQ
            | READ_BLOB_REQ
            | READ_MULTIPLE_REQ
            | READ_BY_GROUP_TYPE_REQ
            | WRITE_REQ
            | PREPARE_WRITE_REQ
            | EXECUTE_WRITE_REQ
            | READ_MULTIPLE_VARIABLE_REQ
    )
}

/// Responses a client can receive.
pub fn is_response(op: u8) -> bool {
    matches!(op, 0x01 | 0x03 | 0x05 | 0x07 | 0x09 | 0x0B | 0x0D | 0x0F | 0x11 | 0x13 | 0x17 | 0x19 | 0x21)
}

/// An attribute type (Vol 3 Part B §2.5.1). 128-bit values are the UUID as a number
/// (`0x0000180F_0000_1000_8000_00805F9B34FB`) and go on the wire little-endian.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Uuid {
    Uuid16(u16),
    Uuid128(u128),
}

/// Exchange MTU Request (§3.4.2.1) and Response (§3.4.2.2) share one layout.
pub fn exchange_mtu(op: u8, mtu: u16) -> Vec<u8> {
    let m = mtu.to_le_bytes();
    alloc::vec![op, m[0], m[1]]
}

/// Read By Type Request (§3.4.4.1): handle range, then a 2- or 16-octet attribute type.
pub fn read_by_type_request(start: u16, end: u16, uuid: Uuid) -> Vec<u8> {
    let mut p = Vec::with_capacity(21);
    p.push(opcode::READ_BY_TYPE_REQ);
    p.extend_from_slice(&start.to_le_bytes());
    p.extend_from_slice(&end.to_le_bytes());
    match uuid {
        Uuid::Uuid16(u) => p.extend_from_slice(&u.to_le_bytes()),
        Uuid::Uuid128(u) => p.extend_from_slice(&u.to_le_bytes()),
    }
    p
}

/// Find Information Request (§3.4.3.1): the types of the attributes in a handle range.
pub fn find_information_request(start: u16, end: u16) -> Vec<u8> {
    let (s, e) = (start.to_le_bytes(), end.to_le_bytes());
    alloc::vec![opcode::FIND_INFORMATION_REQ, s[0], s[1], e[0], e[1]]
}

/// Find Information Response (§3.4.3.2): Format (1: 16-bit UUIDs, 2: 128-bit), then handle-type pairs filling the
/// rest of the PDU exactly.
pub fn parse_find_information_response(pdu: &[u8]) -> Result<Vec<(u16, Uuid)>, Error> {
    if pdu.len() < 2 || pdu[0] != opcode::FIND_INFORMATION_RSP {
        return Err(Error::Malformed);
    }
    let len = match pdu[1] {
        1 => 4,
        2 => 18,
        _ => return Err(Error::Malformed),
    };
    let list = &pdu[2..];
    if list.is_empty() || !list.len().is_multiple_of(len) {
        return Err(Error::Malformed);
    }
    Ok(list
        .chunks_exact(len)
        .map(|c| {
            let uuid = if len == 4 { Uuid::Uuid16(le16(c, 2)) } else { Uuid::Uuid128(u128::from_le_bytes(c[2..18].try_into().unwrap())) };
            (le16(c, 0), uuid)
        })
        .collect())
}

/// Read Request (§3.4.4.3).
pub fn read_request(handle: u16) -> Vec<u8> {
    let h = handle.to_le_bytes();
    alloc::vec![opcode::READ_REQ, h[0], h[1]]
}

/// Error Response (§3.4.1.1).
pub fn error_response(request: u8, handle: u16, code: u8) -> Vec<u8> {
    let h = handle.to_le_bytes();
    alloc::vec![opcode::ERROR_RSP, request, h[0], h[1], code]
}

/// An Error Response from the server (§3.4.1.1).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ErrorResponse {
    pub request: u8,
    pub handle: u16,
    pub code: u8,
}

impl ErrorResponse {
    pub fn parse(pdu: &[u8]) -> Result<Self, Error> {
        if pdu.len() != 5 || pdu[0] != opcode::ERROR_RSP {
            return Err(Error::Malformed);
        }
        Ok(ErrorResponse { request: pdu[1], handle: le16(pdu, 2), code: pdu[4] })
    }
}

/// The MTU of an Exchange MTU Request or Response (§3.4.2).
pub fn parse_mtu(pdu: &[u8]) -> Result<u16, Error> {
    if pdu.len() != 3 {
        return Err(Error::Malformed);
    }
    Ok(le16(pdu, 1))
}

/// One handle-value pair of a Read By Type Response.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AttributeData {
    pub handle: u16,
    pub value: Vec<u8>,
}

/// Read By Type Response (§3.4.4.2): Length (of each pair, at least 2), then pairs filling the
/// rest of the PDU exactly.
pub fn parse_read_by_type_response(pdu: &[u8]) -> Result<Vec<AttributeData>, Error> {
    if pdu.len() < 2 || pdu[0] != opcode::READ_BY_TYPE_RSP {
        return Err(Error::Malformed);
    }
    let len = pdu[1] as usize;
    let list = &pdu[2..];
    if len < 2 || list.is_empty() || !list.len().is_multiple_of(len) {
        return Err(Error::Malformed);
    }
    Ok(list.chunks_exact(len).map(|c| AttributeData { handle: le16(c, 0), value: c[2..].to_vec() }).collect())
}
