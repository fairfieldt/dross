// SPDX-License-Identifier: GPL-2.0-or-later
//! OCAM/OSCP v1. Only a START reply carries handles: one read-only Memory per frame buffer.
use crate::{Controls, Error, FrameInfo, MAX_BUFFERS, MAX_MODES, MAX_WAIT_MS, Mode, Result, Status};
use alloc::{vec, vec::Vec};
use dross_rt::protocol::{frame::{Frame, Header}, schema as s};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    Describe,
    Status,
    /// Stream in the mode with this index in DESCRIBE's list.
    Start(u32),
    /// The next frame, waiting up to this many milliseconds. The previous frame's buffer is given back.
    Frame(u32),
    Stop,
    Controls,
    SetControls(Controls),
}
impl Request {
    pub fn ordinal(&self) -> u32 {
        match self {
            Self::Describe => s::CAMERA_DESCRIBE,
            Self::Status => s::CAMERA_STATUS,
            Self::Start(_) => s::CAMERA_START,
            Self::Frame(_) => s::CAMERA_FRAME,
            Self::Stop => s::CAMERA_STOP,
            Self::Controls => s::CAMERA_CONTROLS,
            Self::SetControls(_) => s::CAMERA_SET_CONTROLS,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    Describe(Vec<Mode>),
    Status(Status),
    /// The mode and how many buffers: that many Memory handles come with the reply.
    Started(Mode, u32),
    Frame(FrameInfo),
    Stopped,
    /// The camera's controls, as they now are (for SET_CONTROLS, after the change).
    Controls(Controls),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RequestPacket {
    pub request_id: u64,
    pub request: Request,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplyPacket {
    pub request_id: u64,
    pub ordinal: u32,
    pub result: Result<Reply>,
}

fn u32le(b: &[u8], at: usize) -> u32 { u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) }
fn u64le(b: &[u8], at: usize) -> u64 { u64::from_le_bytes(b[at..at + 8].try_into().unwrap()) }
fn frame(bytes: &[u8], handles: usize, kind: u16) -> Result<Frame<'_>> {
    let frame = Frame::parse(bytes, handles).map_err(|_| Error::Malformed)?;
    if !frame.header.supported(s::PROTOCOL_CAMERA, s::MAJOR_CAMERA) { return Err(Error::Unsupported); }
    if frame.header.kind != kind { return Err(Error::Malformed); }
    Ok(frame)
}
fn packet(kind: u16, ordinal: u32, request_id: u64, body: &[u8], handles: usize) -> Result<Vec<u8>> {
    let header = Header::new(s::PROTOCOL_CAMERA, s::MAJOR_CAMERA, kind, ordinal, request_id, body.len(), handles)
        .map_err(|_| Error::Malformed)?;
    let mut bytes = vec![0; 32 + body.len()];
    header.encode(&mut bytes).map_err(|_| Error::Malformed)?;
    bytes[32..].copy_from_slice(body);
    Ok(bytes)
}
fn error_code(value: Error) -> i32 {
    match value {
        Error::Unsupported => s::STATUS_UNSUPPORTED,
        Error::Denied => s::STATUS_DENIED,
        Error::Unavailable => s::STATUS_UNAVAILABLE,
        Error::Busy => s::STATUS_LIMIT,
        Error::Malformed => s::STATUS_MALFORMED,
        Error::BadState => s::STATUS_BAD_STATE,
        Error::TimedOut => s::STATUS_TIMED_OUT,
    }
}
fn decode_error(value: i32) -> Error {
    match value {
        s::STATUS_UNSUPPORTED => Error::Unsupported,
        s::STATUS_DENIED => Error::Denied,
        s::STATUS_UNAVAILABLE => Error::Unavailable,
        s::STATUS_LIMIT => Error::Busy,
        s::STATUS_BAD_STATE => Error::BadState,
        s::STATUS_TIMED_OUT => Error::TimedOut,
        _ => Error::Malformed,
    }
}
fn put_mode(body: &mut Vec<u8>, mode: &Mode) {
    for word in [mode.width, mode.height, mode.stride, mode.format, mode.frame_bytes, mode.millihertz] {
        body.extend_from_slice(&word.to_le_bytes());
    }
}
fn put_controls(body: &mut Vec<u8>, c: &Controls) {
    for word in [c.auto_exposure as u32, c.scene_white_balance as u32, c.low_light as u32, c.flicker_hz] {
        body.extend_from_slice(&word.to_le_bytes());
    }
}
fn get_controls(b: &[u8]) -> Result<Controls> {
    if b.len() != 16 || (0..3).any(|i| u32le(b, i * 4) > 1) { return Err(Error::Malformed); }
    let controls = Controls { auto_exposure: u32le(b, 0) == 1, scene_white_balance: u32le(b, 4) == 1, low_light: u32le(b, 8) == 1,
        flicker_hz: u32le(b, 12) };
    if controls.valid() { Ok(controls) } else { Err(Error::Malformed) }
}
fn get_mode(b: &[u8], at: usize) -> Result<Mode> {
    let mode = Mode { width: u32le(b, at), height: u32le(b, at + 4), stride: u32le(b, at + 8), format: u32le(b, at + 12),
        frame_bytes: u32le(b, at + 16), millihertz: u32le(b, at + 20) };
    if mode.valid() { Ok(mode) } else { Err(Error::Malformed) }
}

pub fn encode_request(value: &RequestPacket) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    match value.request {
        Request::Describe | Request::Status | Request::Stop | Request::Controls => (),
        Request::SetControls(controls) if controls.valid() => put_controls(&mut body, &controls),
        Request::SetControls(_) => return Err(Error::Malformed),
        Request::Start(mode) => body.extend_from_slice(&mode.to_le_bytes()),
        Request::Frame(wait) => body.extend_from_slice(&wait.min(MAX_WAIT_MS).to_le_bytes()),
    }
    packet(s::KIND_REQUEST, value.request.ordinal(), value.request_id, &body, 0)
}
pub fn decode_request(bytes: &[u8], handles: usize) -> Result<RequestPacket> {
    let f = frame(bytes, handles, s::KIND_REQUEST)?;
    if handles != 0 { return Err(Error::Malformed); }
    let b = f.body;
    let request = match f.header.ordinal {
        s::CAMERA_DESCRIBE if b.is_empty() => Request::Describe,
        s::CAMERA_STATUS if b.is_empty() => Request::Status,
        s::CAMERA_START if b.len() == 4 && (u32le(b, 0) as usize) < MAX_MODES => Request::Start(u32le(b, 0)),
        s::CAMERA_FRAME if b.len() == 4 && u32le(b, 0) <= MAX_WAIT_MS => Request::Frame(u32le(b, 0)),
        s::CAMERA_STOP if b.is_empty() => Request::Stop,
        s::CAMERA_CONTROLS if b.is_empty() => Request::Controls,
        s::CAMERA_SET_CONTROLS => Request::SetControls(get_controls(b)?),
        0..=6 => return Err(Error::Malformed),
        _ => return Err(Error::Unsupported),
    };
    Ok(RequestPacket { request_id: f.header.request_id, request })
}
/// The reply's bytes and how many handles the sender must attach.
pub fn encode_reply(value: &ReplyPacket) -> Result<(Vec<u8>, usize)> {
    let mut body = Vec::new();
    let mut handles = 0;
    match &value.result {
        Err(error) => body.extend_from_slice(&error_code(*error).to_le_bytes()),
        Ok(reply) => {
            body.extend_from_slice(&s::STATUS_OK.to_le_bytes());
            match (value.ordinal, reply) {
                (s::CAMERA_DESCRIBE, Reply::Describe(modes)) if !modes.is_empty() && modes.len() <= MAX_MODES && modes.iter().all(Mode::valid) => {
                    body.extend_from_slice(&(modes.len() as u32).to_le_bytes());
                    for mode in modes { put_mode(&mut body, mode); }
                }
                (s::CAMERA_STATUS, Reply::Status(status)) => {
                    body.extend_from_slice(&(status.streaming as u32).to_le_bytes());
                    body.extend_from_slice(&status.frames.to_le_bytes());
                }
                (s::CAMERA_START, Reply::Started(mode, buffers)) if mode.valid() && (1..=MAX_BUFFERS as u32).contains(buffers) => {
                    body.extend_from_slice(&buffers.to_le_bytes());
                    put_mode(&mut body, mode);
                    handles = *buffers as usize;
                }
                (s::CAMERA_FRAME, Reply::Frame(info)) if (info.buffer as usize) < MAX_BUFFERS => {
                    body.extend_from_slice(&info.buffer.to_le_bytes());
                    body.extend_from_slice(&info.sequence.to_le_bytes());
                    body.extend_from_slice(&info.timestamp.to_le_bytes());
                }
                (s::CAMERA_STOP, Reply::Stopped) => (),
                (s::CAMERA_CONTROLS | s::CAMERA_SET_CONTROLS, Reply::Controls(controls)) if controls.valid() => put_controls(&mut body, controls),
                _ => return Err(Error::Malformed),
            }
        }
    }
    Ok((packet(s::KIND_REPLY, value.ordinal, value.request_id, &body, handles)?, handles))
}
pub fn decode_reply(bytes: &[u8], handles: usize) -> Result<ReplyPacket> {
    let f = frame(bytes, handles, s::KIND_REPLY)?;
    let b = f.body;
    if b.len() < 4 { return Err(Error::Malformed); }
    let status = i32::from_le_bytes(b[..4].try_into().unwrap());
    let result = if status != s::STATUS_OK {
        if b.len() != 4 || handles != 0 || status > 0 { return Err(Error::Malformed); }
        Err(decode_error(status))
    } else {
        let b = &b[4..];
        let started = f.header.ordinal == s::CAMERA_START;
        if !started && handles != 0 { return Err(Error::Malformed); }
        Ok(match f.header.ordinal {
            s::CAMERA_DESCRIBE if b.len() >= 4 && (1..=MAX_MODES).contains(&(u32le(b, 0) as usize)) && b.len() == 4 + u32le(b, 0) as usize * 24 =>
                Reply::Describe((0..u32le(b, 0) as usize).map(|i| get_mode(b, 4 + i * 24)).collect::<Result<_>>()?),
            s::CAMERA_STATUS if b.len() == 12 && u32le(b, 0) <= 1 => Reply::Status(Status { streaming: u32le(b, 0) == 1, frames: u64le(b, 4) }),
            s::CAMERA_START if b.len() == 28 && (1..=MAX_BUFFERS).contains(&(u32le(b, 0) as usize)) && handles == u32le(b, 0) as usize =>
                Reply::Started(get_mode(b, 4)?, u32le(b, 0)),
            s::CAMERA_FRAME if b.len() == 20 && (u32le(b, 0) as usize) < MAX_BUFFERS =>
                Reply::Frame(FrameInfo { buffer: u32le(b, 0), sequence: u64le(b, 4), timestamp: u64le(b, 12) }),
            s::CAMERA_STOP if b.is_empty() => Reply::Stopped,
            s::CAMERA_CONTROLS | s::CAMERA_SET_CONTROLS => Reply::Controls(get_controls(b)?),
            _ => return Err(Error::Malformed),
        })
    };
    Ok(ReplyPacket { request_id: f.header.request_id, ordinal: f.header.ordinal, result })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn requests_round_trip_and_reject_bad_bodies() {
        let dim = Controls { low_light: false, flicker_hz: 50, ..Controls::default() };
        for (id, request) in [Request::Describe, Request::Status, Request::Start(2), Request::Frame(500), Request::Stop, Request::Controls,
            Request::SetControls(dim)].into_iter().enumerate() {
            let packet = RequestPacket { request_id: id as u64 + 1, request };
            let bytes = encode_request(&packet).unwrap();
            assert_eq!(decode_request(&bytes, 0), Ok(packet));
            assert_eq!(decode_request(&bytes, 1), Err(Error::Malformed));
        }
        let capped = encode_request(&RequestPacket { request_id: 1, request: Request::Frame(u32::MAX) }).unwrap();
        assert_eq!(decode_request(&capped, 0).unwrap().request, Request::Frame(MAX_WAIT_MS));
        let mut start = encode_request(&RequestPacket { request_id: 1, request: Request::Start(0) }).unwrap();
        start[32] = MAX_MODES as u8;
        assert_eq!(decode_request(&start, 0), Err(Error::Malformed));
        assert!(encode_request(&RequestPacket { request_id: 1, request: Request::SetControls(Controls { flicker_hz: 55, ..dim }) }).is_err());
        let mut set = encode_request(&RequestPacket { request_id: 1, request: Request::SetControls(dim) }).unwrap();
        set[32] = 2;
        assert_eq!(decode_request(&set, 0), Err(Error::Malformed));
        let unknown = packet(s::KIND_REQUEST, 9, 1, &[], 0).unwrap();
        assert_eq!(decode_request(&unknown, 0), Err(Error::Unsupported));
        let mut other = encode_request(&RequestPacket { request_id: 1, request: Request::Status }).unwrap();
        other[0] ^= 1;
        assert_eq!(decode_request(&other, 0), Err(Error::Unsupported));
    }
    #[test]
    fn replies_round_trip_with_their_handle_counts() {
        let mode = Mode::nv12(1920, 1080, 1920, 30_000);
        let replies = [
            (s::CAMERA_DESCRIBE, Ok(Reply::Describe(vec![mode, Mode::nv12(1280, 720, 1280, 30_000)])), 0),
            (s::CAMERA_STATUS, Ok(Reply::Status(Status { streaming: true, frames: 77 })), 0),
            (s::CAMERA_START, Ok(Reply::Started(mode, 4)), 4),
            (s::CAMERA_FRAME, Ok(Reply::Frame(FrameInfo { buffer: 3, sequence: 9, timestamp: 123_456_789 })), 0),
            (s::CAMERA_STOP, Ok(Reply::Stopped), 0),
            (s::CAMERA_CONTROLS, Ok(Reply::Controls(Controls::default())), 0),
            (s::CAMERA_SET_CONTROLS, Ok(Reply::Controls(Controls { auto_exposure: false, ..Controls::default() })), 0),
            (s::CAMERA_SET_CONTROLS, Err(Error::Unsupported), 0),
            (s::CAMERA_START, Err(Error::Busy), 0),
            (s::CAMERA_FRAME, Err(Error::TimedOut), 0),
            (s::CAMERA_START, Err(Error::Denied), 0),
        ];
        for (ordinal, result, handles) in replies {
            let packet = ReplyPacket { request_id: 5, ordinal, result };
            let (bytes, attached) = encode_reply(&packet).unwrap();
            assert_eq!(attached, handles);
            assert_eq!(decode_reply(&bytes, handles), Ok(packet));
            assert!(decode_reply(&bytes, handles + 1).is_err());
        }
        assert!(encode_reply(&ReplyPacket { request_id: 1, ordinal: s::CAMERA_START, result: Ok(Reply::Started(mode, 5)) }).is_err());
        assert!(encode_reply(&ReplyPacket { request_id: 1, ordinal: s::CAMERA_STATUS, result: Ok(Reply::Stopped) }).is_err());
        let odd = Mode { width: 1921, ..mode };
        assert!(encode_reply(&ReplyPacket { request_id: 1, ordinal: s::CAMERA_DESCRIBE, result: Ok(Reply::Describe(vec![odd])) }).is_err());
    }
}
