//! LOCT/OSCP v1. No handle crosses this channel, and no position does.
use crate::*;
use alloc::{vec, vec::Vec};
use dross_rt::protocol::{
    frame::{Frame, Header},
    schema as s,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    Describe,
    Status,
    Start,
    Stop,
}
impl Request {
    pub fn ordinal(&self) -> u32 {
        match self {
            Self::Describe => s::LOCATION_CONTROL_DESCRIBE,
            Self::Status => s::LOCATION_CONTROL_STATUS,
            Self::Start => s::LOCATION_CONTROL_START,
            Self::Stop => s::LOCATION_CONTROL_STOP,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RequestPacket {
    pub request_id: u64,
    pub request: Request,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    Describe(Description),
    Status(Status),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplyPacket {
    pub request_id: u64,
    pub ordinal: u32,
    pub result: Result<Reply>,
}

const LAST: u32 = s::LOCATION_CONTROL_STOP;
const STATUS_BYTES: usize = 16;
const NO_FIX: u32 = u32::MAX;

fn frame(bytes: &[u8], handles: usize, kind: u16) -> Result<Frame<'_>> {
    let frame = Frame::parse(bytes, handles).map_err(|_| Error::Malformed)?;
    if !frame.header.supported(s::PROTOCOL_LOCATION_CONTROL, s::MAJOR_LOCATION_CONTROL) {
        return Err(Error::Unsupported);
    }
    if frame.header.kind != kind || handles != 0 {
        return Err(Error::Malformed);
    }
    Ok(frame)
}
fn packet(kind: u16, ordinal: u32, request_id: u64, body: &[u8]) -> Result<Vec<u8>> {
    let header = Header::new(s::PROTOCOL_LOCATION_CONTROL, s::MAJOR_LOCATION_CONTROL, kind, ordinal, request_id, body.len(), 0)
        .map_err(|_| Error::Malformed)?;
    let mut bytes = vec![0; 32 + body.len()];
    header.encode(&mut bytes).map_err(|_| Error::Malformed)?;
    bytes[32..].copy_from_slice(body);
    Ok(bytes)
}

fn validate(v: &Status) -> Result<()> {
    let off = v.state == State::Off;
    if (off && (v.since_start_ms != 0 || v.first_fix_ms.is_some()))
        || v.first_fix_ms == Some(NO_FIX)
        || (v.state == State::Fix && v.first_fix_ms.is_none())
    {
        return Err(Error::Malformed);
    }
    Ok(())
}
pub fn encode_status(v: &Status) -> Result<[u8; STATUS_BYTES]> {
    validate(v)?;
    let mut b = [0; STATUS_BYTES];
    b[0] = v.state as u8;
    b[1] = v.fix() as u8;
    b[2] = v.in_view;
    b[3] = v.heard;
    b[4] = v.best_cn0;
    b[8..12].copy_from_slice(&v.since_start_ms.to_le_bytes());
    b[12..16].copy_from_slice(&v.first_fix_ms.unwrap_or(NO_FIX).to_le_bytes());
    Ok(b)
}
pub fn decode_status(b: &[u8]) -> Result<Status> {
    if b.len() != STATUS_BYTES || b[5..8].iter().any(|&x| x != 0) {
        return Err(Error::Malformed);
    }
    let state = match b[0] {
        0 => State::Off,
        1 => State::Starting,
        2 => State::Searching,
        3 => State::Fix,
        4 => State::Failed,
        _ => return Err(Error::Malformed),
    };
    if b[1] != (state == State::Fix) as u8 {
        return Err(Error::Malformed);
    }
    let first = u32::from_le_bytes(b[12..16].try_into().unwrap());
    let v = Status {
        state,
        in_view: b[2],
        heard: b[3],
        best_cn0: b[4],
        since_start_ms: u32::from_le_bytes(b[8..12].try_into().unwrap()),
        first_fix_ms: (first != NO_FIX).then_some(first),
    };
    validate(&v)?;
    Ok(v)
}

pub fn encode_request(value: &RequestPacket) -> Result<Vec<u8>> {
    packet(s::KIND_REQUEST, value.request.ordinal(), value.request_id, &[])
}
pub fn decode_request(bytes: &[u8], handles: usize) -> Result<RequestPacket> {
    let f = frame(bytes, handles, s::KIND_REQUEST)?;
    let request = match f.header.ordinal {
        _ if f.header.ordinal <= LAST && !f.body.is_empty() => return Err(Error::Malformed),
        s::LOCATION_CONTROL_DESCRIBE => Request::Describe,
        s::LOCATION_CONTROL_STATUS => Request::Status,
        s::LOCATION_CONTROL_START => Request::Start,
        s::LOCATION_CONTROL_STOP => Request::Stop,
        _ => return Err(Error::Unsupported),
    };
    Ok(RequestPacket { request_id: f.header.request_id, request })
}

pub fn encode_reply(value: &ReplyPacket) -> Result<Vec<u8>> {
    if value.ordinal > LAST && value.result.is_ok() {
        return Err(Error::Unsupported);
    }
    let mut body = Vec::new();
    match &value.result {
        Err(error) => body.extend_from_slice(&error_code(*error).to_le_bytes()),
        Ok(reply) => {
            body.extend_from_slice(&s::STATUS_OK.to_le_bytes());
            match (value.ordinal, reply) {
                (s::LOCATION_CONTROL_DESCRIBE, Reply::Describe(v)) => {
                    body.extend_from_slice(&[v.backend as u8, v.readiness as u8, 0, 0, 0, 0, 0, 0])
                }
                (s::LOCATION_CONTROL_STATUS | s::LOCATION_CONTROL_START | s::LOCATION_CONTROL_STOP, Reply::Status(v)) => {
                    body.extend_from_slice(&encode_status(v)?)
                }
                _ => return Err(Error::Malformed),
            }
        }
    }
    packet(s::KIND_REPLY, value.ordinal, value.request_id, &body)
}
pub fn decode_reply(bytes: &[u8], handles: usize) -> Result<ReplyPacket> {
    let f = frame(bytes, handles, s::KIND_REPLY)?;
    let code = i32::from_le_bytes(f.body.get(..4).ok_or(Error::Malformed)?.try_into().unwrap());
    let b = &f.body[4..];
    let result = if code != s::STATUS_OK {
        if !b.is_empty() {
            return Err(Error::Malformed);
        }
        Err(decode_error(code)?)
    } else {
        Ok(match f.header.ordinal {
            s::LOCATION_CONTROL_DESCRIBE if b.len() == 8 && b[2..].iter().all(|&x| x == 0) => {
                Reply::Describe(Description {
                    backend: match b[0] {
                        2 => BackendKind::QualcommModem,
                        255 => BackendKind::Fake,
                        _ => return Err(Error::Malformed),
                    },
                    readiness: match b[1] {
                        0 => Readiness::Unavailable,
                        1 => Readiness::Ready,
                        _ => return Err(Error::Malformed),
                    },
                })
            }
            s::LOCATION_CONTROL_STATUS | s::LOCATION_CONTROL_START | s::LOCATION_CONTROL_STOP => {
                Reply::Status(decode_status(b)?)
            }
            0..=LAST => return Err(Error::Malformed),
            _ => return Err(Error::Unsupported),
        })
    };
    Ok(ReplyPacket { request_id: f.header.request_id, ordinal: f.header.ordinal, result })
}

fn error_code(value: Error) -> i32 {
    match value {
        Error::Unsupported => s::STATUS_UNSUPPORTED,
        Error::Denied => s::STATUS_DENIED,
        Error::Unavailable => s::STATUS_UNAVAILABLE,
        Error::Limit => s::STATUS_LIMIT,
        Error::Malformed => s::STATUS_MALFORMED,
        Error::BadState => s::STATUS_BAD_STATE,
        Error::TimedOut => s::STATUS_TIMED_OUT,
        Error::WouldBlock => s::STATUS_WOULD_BLOCK,
    }
}
fn decode_error(value: i32) -> Result<Error> {
    match value {
        s::STATUS_UNSUPPORTED => Ok(Error::Unsupported),
        s::STATUS_DENIED => Ok(Error::Denied),
        s::STATUS_UNAVAILABLE => Ok(Error::Unavailable),
        s::STATUS_LIMIT => Ok(Error::Limit),
        s::STATUS_MALFORMED => Ok(Error::Malformed),
        s::STATUS_BAD_STATE => Ok(Error::BadState),
        s::STATUS_TIMED_OUT => Ok(Error::TimedOut),
        s::STATUS_WOULD_BLOCK => Ok(Error::WouldBlock),
        _ => Err(Error::Malformed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn searching() -> Status {
        Status { state: State::Searching, in_view: 9, heard: 4, best_cn0: 23, since_start_ms: 12_345, first_fix_ms: None }
    }

    #[test]
    fn every_request_round_trips_with_an_empty_body() {
        for (id, request) in [Request::Describe, Request::Status, Request::Start, Request::Stop].into_iter().enumerate() {
            let packet = RequestPacket { request_id: id as u64 + 1, request };
            let bytes = encode_request(&packet).unwrap();
            assert_eq!(bytes.len(), 32);
            assert_eq!(decode_request(&bytes, 0), Ok(packet));
        }
    }

    #[test]
    fn a_request_with_a_body_or_a_handle_is_malformed() {
        let mut bytes = encode_request(&RequestPacket { request_id: 7, request: Request::Start }).unwrap();
        assert_eq!(decode_request(&bytes, 1), Err(Error::Malformed));
        bytes.extend_from_slice(&[0, 0, 0, 0]);
        bytes[24..28].copy_from_slice(&4u32.to_le_bytes());
        assert!(decode_request(&bytes, 0).is_err());
    }

    #[test]
    fn statuses_round_trip_and_fix_follows_state() {
        let fix = Status { state: State::Fix, first_fix_ms: Some(41_000), ..searching() };
        for v in [Status::default(), searching(), fix, Status { state: State::Failed, ..searching() }] {
            let bytes = encode_status(&v).unwrap();
            assert_eq!(bytes[1], v.fix() as u8);
            assert_eq!(decode_status(&bytes), Ok(v));
        }
    }

    #[test]
    fn impossible_statuses_are_refused_both_ways() {
        // Off with a running clock, a fix without a first-fix time, a fix flag that disagrees.
        assert_eq!(encode_status(&Status { since_start_ms: 1, ..Status::default() }), Err(Error::Malformed));
        assert_eq!(encode_status(&Status { state: State::Fix, ..searching() }), Err(Error::Malformed));
        let mut bytes = encode_status(&searching()).unwrap();
        bytes[1] = 1;
        assert_eq!(decode_status(&bytes), Err(Error::Malformed));
        let mut bytes = encode_status(&searching()).unwrap();
        bytes[0] = 9;
        assert_eq!(decode_status(&bytes), Err(Error::Malformed));
    }

    #[test]
    fn replies_round_trip_and_errors_carry_only_a_status() {
        let ok = ReplyPacket { request_id: 3, ordinal: s::LOCATION_CONTROL_START, result: Ok(Reply::Status(searching())) };
        assert_eq!(decode_reply(&encode_reply(&ok).unwrap(), 0), Ok(ok));
        let d = Description { backend: BackendKind::Fake, readiness: Readiness::Ready };
        let ok = ReplyPacket { request_id: 4, ordinal: s::LOCATION_CONTROL_DESCRIBE, result: Ok(Reply::Describe(d)) };
        assert_eq!(decode_reply(&encode_reply(&ok).unwrap(), 0), Ok(ok));
        let err = ReplyPacket { request_id: 5, ordinal: s::LOCATION_CONTROL_START, result: Err(Error::Unavailable) };
        let bytes = encode_reply(&err).unwrap();
        assert_eq!(bytes.len(), 36);
        assert_eq!(decode_reply(&bytes, 0), Ok(err));
    }

    #[test]
    fn a_status_reply_is_sixteen_bytes_and_has_room_for_no_position() {
        let ok = ReplyPacket { request_id: 1, ordinal: s::LOCATION_CONTROL_STATUS, result: Ok(Reply::Status(searching())) };
        assert_eq!(encode_reply(&ok).unwrap().len(), 32 + 4 + 16);
    }

    #[test]
    fn an_unknown_operation_is_unsupported() {
        let mut bytes = encode_request(&RequestPacket { request_id: 9, request: Request::Status }).unwrap();
        bytes[8..12].copy_from_slice(&(LAST + 1).to_le_bytes());
        assert_eq!(decode_request(&bytes, 0), Err(Error::Unsupported));
    }
}
