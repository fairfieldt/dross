// SPDX-License-Identifier: GPL-2.0-or-later
//! OPWR major1 over the existing OSCP frame. No attachments, addresses, raw
//! register values or platform-private sleep structures cross this interface.
use crate::battery::{self, Snapshot};
use dross_rt::protocol::{
    frame::{Frame, Header},
    schema::*,
};

pub const MAX_REQUEST_BYTES: usize = 40;
pub const MAX_REPLY_BYTES: usize = 100;
pub const MAX_DEADLINE_NS: u64 = 2_000_000_000;
pub const PLATFORM_APPLE: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub ordinal: u32,
    pub id: u64,
    pub deadline: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rejection {
    pub header: Header,
    pub status: i32,
}
/// None means an uncorrelatable malformed envelope; close the endpoint.
pub fn decode(bytes: &[u8], handles: usize, now: u64) -> Result<Request, Option<Rejection>> {
    let frame = Frame::parse(bytes, handles).map_err(|_| None)?;
    let fail = |status| {
        Some(Rejection {
            header: frame.header,
            status,
        })
    };
    if frame.header.kind != KIND_REQUEST {
        return Err(None);
    }
    if !frame.header.supported(PROTOCOL_POWER, MAJOR_POWER) {
        return Err(fail(STATUS_UNSUPPORTED));
    }
    if handles != 0 || frame.body.len() != 8 {
        return Err(fail(STATUS_MALFORMED));
    }
    if ![POWER_DESCRIBE, POWER_STATE, POWER_SUSPEND].contains(&frame.header.ordinal) {
        return Err(fail(STATUS_UNSUPPORTED));
    }
    let deadline = u64::from_le_bytes(frame.body.try_into().unwrap());
    if deadline <= now {
        return Err(fail(STATUS_TIMED_OUT));
    }
    if deadline == u64::MAX || deadline - now > MAX_DEADLINE_NS {
        return Err(fail(STATUS_MALFORMED));
    }
    Ok(Request {
        ordinal: frame.header.ordinal,
        id: frame.header.request_id,
        deadline,
    })
}
pub fn request(ordinal: u32, id: u64, deadline: u64) -> Option<[u8; MAX_REQUEST_BYTES]> {
    let header = Header::new(PROTOCOL_POWER, MAJOR_POWER, KIND_REQUEST, ordinal, id, 8, 0).ok()?;
    let mut bytes = [0; MAX_REQUEST_BYTES];
    header.encode(&mut bytes).ok()?;
    bytes[32..].copy_from_slice(&deadline.to_le_bytes());
    Some(bytes)
}
#[derive(Debug)]
pub struct Reply {
    bytes: [u8; MAX_REPLY_BYTES],
    length: usize,
}
impl Reply {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes[..self.length]
    }
    pub fn status(ordinal: u32, id: u64, status: i32) -> Self {
        Self::new(ordinal, id, status, &[])
    }
    fn new(ordinal: u32, id: u64, status: i32, payload: &[u8]) -> Self {
        assert!(status <= 0 && (status == 0 || payload.is_empty()));
        let length = 36 + payload.len();
        let mut bytes = [0; MAX_REPLY_BYTES];
        Header::new(
            PROTOCOL_POWER,
            MAJOR_POWER,
            KIND_REPLY,
            ordinal,
            id,
            4 + payload.len(),
            0,
        )
        .unwrap()
        .encode(&mut bytes)
        .unwrap();
        bytes[32..36].copy_from_slice(&status.to_le_bytes());
        bytes[36..length].copy_from_slice(payload);
        Self { bytes, length }
    }
}
/// Read-only endpoint policy is distinct from transport WRITE rights. The
/// control endpoint still cannot suspend on this unsupported Apple backend.
pub fn respond(request: Request, snapshot: Option<Snapshot>, now: u64, control: bool) -> Reply {
    if now >= request.deadline {
        return Reply::status(request.ordinal, request.id, STATUS_TIMED_OUT);
    }
    match request.ordinal {
        POWER_DESCRIBE => {
            let mut info = [0; 16];
            info[..4].copy_from_slice(&battery::FIELDS.to_le_bytes());
            info[4..8]
                .copy_from_slice(&((1u32 << POWER_DESCRIBE) | (1 << POWER_STATE)).to_le_bytes());
            info[8..12].copy_from_slice(&PLATFORM_APPLE.to_le_bytes());
            Reply::new(request.ordinal, request.id, STATUS_OK, &info)
        }
        POWER_STATE => match snapshot.filter(|s| s.usable(now)) {
            Some(snapshot) => {
                Reply::new(request.ordinal, request.id, STATUS_OK, &snapshot.encode())
            }
            None => Reply::status(request.ordinal, request.id, STATUS_UNAVAILABLE),
        },
        POWER_SUSPEND => Reply::status(
            request.ordinal,
            request.id,
            if control {
                STATUS_UNSUPPORTED
            } else {
                STATUS_DENIED
            },
        ),
        _ => Reply::status(request.ordinal, request.id, STATUS_UNSUPPORTED),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn status(r: &Reply) -> i32 {
        i32::from_le_bytes(r.bytes()[32..36].try_into().unwrap())
    }
    #[test]
    fn public_frame_exact_deadline_correlation_and_out_of_order_ids() {
        for id in [7, 2, 9] {
            let b = request(POWER_STATE, id, 100).unwrap();
            let r = decode(&b, 0, 1).unwrap();
            assert_eq!(r.id, id);
            let reply = respond(r, None, 2, false);
            assert_eq!(status(&reply), STATUS_UNAVAILABLE);
            let f = Frame::parse(reply.bytes(), 0).unwrap();
            assert_eq!(f.header.request_id, id);
            assert_eq!(f.body.len(), 4);
        }
        let b = request(POWER_STATE, 1, u64::MAX).unwrap();
        assert_eq!(
            decode(&b, 0, 1).unwrap_err().unwrap().status,
            STATUS_MALFORMED
        );
        let b = request(POWER_STATE, 1, 5).unwrap();
        assert_eq!(
            decode(&b, 0, 5).unwrap_err().unwrap().status,
            STATUS_TIMED_OUT
        );
        let mut b = request(POWER_STATE, 1, 100).unwrap();
        b[24] = 1;
        assert_eq!(
            decode(&b, 1, 1).unwrap_err().unwrap().status,
            STATUS_MALFORMED
        );
        assert!(decode(&b[..39], 1, 1).unwrap_err().is_none());
    }
    #[test]
    fn state_requires_fresh_valid_snapshot_and_preserves_signed_units() {
        let request = Request {
            ordinal: POWER_STATE,
            id: 1,
            deadline: 100,
        };
        let snapshot = Snapshot {
            valid: battery::CURRENT,
            current_ma: -2100,
            generation: 1,
            started_ns: 1,
            finished_ns: 2,
            ..Snapshot::default()
        };
        let reply = respond(request, Some(snapshot), 3, false);
        assert_eq!(status(&reply), 0);
        assert_eq!(Snapshot::decode(&reply.bytes()[36..]), Some(snapshot));
        assert_eq!(
            status(&respond(request, Some(snapshot), 100, false)),
            STATUS_TIMED_OUT
        );
    }
    #[test]
    fn describe_cannot_advertise_sleep_and_no_control_grant_in_status() {
        let req = Request {
            ordinal: POWER_DESCRIBE,
            id: 1,
            deadline: 100,
        };
        let reply = respond(req, None, 1, false);
        assert_eq!(
            u32::from_le_bytes(reply.bytes()[40..44].try_into().unwrap()),
            3
        );
        let req = Request {
            ordinal: POWER_SUSPEND,
            ..req
        };
        assert_eq!(status(&respond(req, None, 1, false)), STATUS_DENIED);
        assert_eq!(status(&respond(req, None, 1, true)), STATUS_UNSUPPORTED);
    }
}
