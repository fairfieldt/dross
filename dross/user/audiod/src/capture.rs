//! Version 2 capture: microphones.
//!
//! A `capture` endpoint is one program's microphone session, and only a
//! program given microphone authority holds one. CAPTURE_START turns the
//! microphones on (if no other session has), CAPTURE_READ returns the frames
//! queued for this session since its last read, and CAPTURE_STOP or closing
//! the endpoint ends it; the microphones go off with the last session. A
//! `monitor` endpoint (the system's microphone indicator) accepts only
//! CAPTURE_STATE: whether any session is capturing, never audio.
//!
//! Requests are the 32 bytes `stream` uses (version 2, operation, request ID,
//! absolute deadline within 2 s, value, zero). `value` is CAPTURE_READ's frame
//! limit and zero otherwise. Replies are 32 bytes:
//!
//! | Offset | Field |
//! | --- | --- |
//! | 0 | Version, u32: 2 |
//! | 4 | Status, i32: 0 or a native Error |
//! | 8 | Request ID, u64 |
//! | 16 | CAPTURE_READ: frames that follow; otherwise 0 |
//! | 20 | Channels, u32 |
//! | 24 | Bits 0..16: sessions capturing; bits 16..32: this session's frames dropped since its last read, saturating |
//! | 28 | Sample rate, u32 |
//!
//! CAPTURE_READ's frames follow the header in the same message: S16 LE,
//! interleaved, one channel per microphone. A session that doesn't read keeps
//! only its newest QUEUE_FRAMES.
use alloc::{collections::VecDeque, vec::Vec};
use dross_abi::Error;

pub const VERSION: u32 = crate::stream::VERSION;
pub const CAPTURE_START: u32 = 8;
pub const CAPTURE_READ: u32 = 9;
pub const CAPTURE_STOP: u32 = 10;
pub const CAPTURE_STATE: u32 = 11;
pub const MESSAGE_BYTES: usize = 32;
pub const RATE: u32 = crate::RATE;
/// Per-session queue bound: one second.
pub const QUEUE_FRAMES: usize = RATE as usize;
/// One reply carries at most this many frames, so it fits a channel message at eight channels.
pub const MAX_READ_FRAMES: u32 = 2048;
pub const MAX_CHANNELS: usize = 8;
pub const MAX_SESSIONS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Endpoint {
    Capture,
    Monitor,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub op: u32,
    pub id: u64,
    pub deadline: u64,
    pub value: u32,
}
impl Request {
    pub fn encode(self) -> [u8; MESSAGE_BYTES] {
        let mut b = [0; MESSAGE_BYTES];
        b[0..4].copy_from_slice(&VERSION.to_le_bytes());
        b[4..8].copy_from_slice(&self.op.to_le_bytes());
        b[8..16].copy_from_slice(&self.id.to_le_bytes());
        b[16..24].copy_from_slice(&self.deadline.to_le_bytes());
        b[24..28].copy_from_slice(&self.value.to_le_bytes());
        b
    }
    /// Shape, endpoint permission, handle count and deadline, before anything else.
    pub fn check(bytes: &[u8], handles: usize, endpoint: Endpoint, now: u64) -> Result<Self, Error> {
        if bytes.len() != MESSAGE_BYTES || handles != 0 {
            return Err(Error::InvalidArgs);
        }
        let w = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let r = Self {
            op: w(4),
            id: u64::from_le_bytes(bytes[8..16].try_into().unwrap()),
            deadline: u64::from_le_bytes(bytes[16..24].try_into().unwrap()),
            value: w(24),
        };
        let allowed = match endpoint {
            Endpoint::Capture => matches!(r.op, CAPTURE_START | CAPTURE_READ | CAPTURE_STOP | CAPTURE_STATE),
            Endpoint::Monitor => r.op == CAPTURE_STATE,
        };
        let fields = match r.op {
            CAPTURE_READ => (1..=MAX_READ_FRAMES).contains(&r.value),
            _ => r.value == 0,
        };
        if w(0) != VERSION || w(28) != 0 || !allowed || !fields {
            return Err(Error::InvalidArgs);
        }
        if r.deadline <= now {
            return Err(Error::TimedOut);
        }
        if r.deadline > now.saturating_add(2_000_000_000) {
            return Err(Error::OutOfRange);
        }
        Ok(r)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reply {
    pub status: i32,
    pub id: u64,
    pub frames: u32,
    pub channels: u32,
    pub capturing: u16,
    pub dropped: u16,
    pub rate: u32,
}
impl Reply {
    pub fn encode(self) -> [u8; MESSAGE_BYTES] {
        let mut b = [0; MESSAGE_BYTES];
        b[0..4].copy_from_slice(&VERSION.to_le_bytes());
        b[4..8].copy_from_slice(&self.status.to_le_bytes());
        b[8..16].copy_from_slice(&self.id.to_le_bytes());
        b[16..20].copy_from_slice(&self.frames.to_le_bytes());
        b[20..24].copy_from_slice(&self.channels.to_le_bytes());
        b[24..26].copy_from_slice(&self.capturing.to_le_bytes());
        b[26..28].copy_from_slice(&self.dropped.to_le_bytes());
        b[28..32].copy_from_slice(&self.rate.to_le_bytes());
        b
    }
    /// The header and the samples that follow it.
    pub fn decode(bytes: &[u8]) -> Option<(Self, &[u8])> {
        if bytes.len() < MESSAGE_BYTES {
            return None;
        }
        let w = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let reply = Self {
            status: w(4) as i32,
            id: u64::from_le_bytes(bytes[8..16].try_into().unwrap()),
            frames: w(16),
            channels: w(20),
            capturing: w(24) as u16,
            dropped: (w(24) >> 16) as u16,
            rate: w(28),
        };
        let samples = &bytes[MESSAGE_BYTES..];
        (w(0) == VERSION
            && reply.channels as usize <= MAX_CHANNELS
            && samples.len() == reply.frames as usize * reply.channels as usize * 2)
            .then_some((reply, samples))
    }
}

struct Session {
    key: u64,
    endpoint: Endpoint,
    capturing: bool,
    queue: VecDeque<i16>,
    dropped: u16,
}

/// Every open endpoint's state. The hardware owner turns the microphones on
/// exactly while `capturing()` is nonzero and feeds what they produce to `push`.
pub struct Captures {
    channels: usize,
    sessions: Vec<Session>,
}
impl Captures {
    pub fn new(channels: usize) -> Self {
        assert!((1..=MAX_CHANNELS).contains(&channels));
        Self { channels, sessions: Vec::new() }
    }
    /// A new endpoint, identified by the owner's `key`.
    pub fn open(&mut self, key: u64, endpoint: Endpoint) -> Result<(), Error> {
        if self.sessions.iter().any(|s| s.key == key) {
            return Err(Error::InvalidArgs);
        }
        if self.sessions.iter().filter(|s| s.endpoint == endpoint).count() >= MAX_SESSIONS {
            return Err(Error::NoResources);
        }
        self.sessions.push(Session { key, endpoint, capturing: false, queue: VecDeque::new(), dropped: 0 });
        Ok(())
    }
    /// The endpoint closed: its session ends and its queued audio is discarded.
    pub fn close(&mut self, key: u64) {
        self.sessions.retain(|s| s.key != key);
    }
    pub fn capturing(&self) -> usize {
        self.sessions.iter().filter(|s| s.capturing).count()
    }
    /// Whole interleaved frames from the microphones, to every capturing session.
    pub fn push(&mut self, samples: &[i16]) {
        let limit = QUEUE_FRAMES * self.channels;
        for session in self.sessions.iter_mut().filter(|s| s.capturing) {
            session.queue.extend(samples.iter().copied());
            let excess = session.queue.len().saturating_sub(limit).next_multiple_of(self.channels);
            if excess > 0 {
                session.queue.drain(..excess.min(session.queue.len()));
                session.dropped = session.dropped.saturating_add((excess / self.channels).min(u16::MAX as usize) as u16);
            }
        }
    }
    /// One checked request from endpoint `key`: the reply message.
    pub fn handle(&mut self, key: u64, request: Request) -> Vec<u8> {
        let channels = self.channels;
        let mut reply = Reply { status: 0, id: request.id, frames: 0, channels: channels as u32, capturing: 0, dropped: 0, rate: RATE };
        let mut samples = Vec::new();
        match self.sessions.iter_mut().find(|s| s.key == key) {
            None => reply.status = Error::BadHandle as i32,
            Some(session) => match request.op {
                CAPTURE_START => session.capturing = true,
                CAPTURE_STOP => {
                    session.capturing = false;
                    session.queue.clear();
                }
                // Not started.
                CAPTURE_READ if !session.capturing => reply.status = Error::ShouldWait as i32,
                CAPTURE_READ => {
                    let frames = (session.queue.len() / channels).min(request.value as usize);
                    samples.reserve(frames * channels * 2);
                    for sample in session.queue.drain(..frames * channels) {
                        samples.extend_from_slice(&sample.to_le_bytes());
                    }
                    reply.frames = frames as u32;
                    reply.dropped = core::mem::take(&mut session.dropped);
                }
                _ => {}
            },
        }
        reply.capturing = self.capturing().min(u16::MAX as usize) as u16;
        let mut message = reply.encode().to_vec();
        message.extend_from_slice(&samples);
        message
    }
    /// A request that failed its check.
    pub fn refuse(&self, id: u64, error: Error) -> Vec<u8> {
        Reply { status: error as i32, id, frames: 0, channels: self.channels as u32, capturing: self.capturing() as u16, dropped: 0, rate: RATE }
            .encode()
            .to_vec()
    }
}

/// A microphone sample as S16: full scale maps to full scale, anything beyond saturates.
pub fn s16(sample: f32) -> i16 {
    if sample.is_nan() {
        return 0;
    }
    let scaled = sample * 32768.0;
    if scaled >= 32767.0 {
        i16::MAX
    } else if scaled <= -32768.0 {
        i16::MIN
    } else {
        // Round half away from zero without `std`.
        (scaled + if scaled < 0.0 { -0.5 } else { 0.5 }) as i16
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const NOW: u64 = 1_000_000_000;
    fn request(op: u32, value: u32) -> Request {
        Request { op, id: 7, deadline: NOW + 1_000_000, value }
    }
    #[test]
    fn a_monitor_endpoint_can_only_ask_whether_capture_runs() {
        for op in [CAPTURE_START, CAPTURE_READ, CAPTURE_STOP] {
            let value = (op == CAPTURE_READ) as u32;
            assert!(Request::check(&request(op, value).encode(), 0, Endpoint::Capture, NOW).is_ok());
            assert_eq!(Request::check(&request(op, value).encode(), 0, Endpoint::Monitor, NOW), Err(Error::InvalidArgs));
        }
        assert!(Request::check(&request(CAPTURE_STATE, 0).encode(), 0, Endpoint::Monitor, NOW).is_ok());
        // Playback's operations, handles, stale and far deadlines, and oversized reads are refused.
        assert_eq!(Request::check(&request(crate::stream::STREAM_WRITE, 1).encode(), 0, Endpoint::Capture, NOW), Err(Error::InvalidArgs));
        assert_eq!(Request::check(&request(CAPTURE_STATE, 0).encode(), 1, Endpoint::Capture, NOW), Err(Error::InvalidArgs));
        assert_eq!(Request::check(&request(CAPTURE_READ, MAX_READ_FRAMES + 1).encode(), 0, Endpoint::Capture, NOW), Err(Error::InvalidArgs));
        assert_eq!(Request::check(&request(CAPTURE_READ, 0).encode(), 0, Endpoint::Capture, NOW), Err(Error::InvalidArgs));
        let mut late = request(CAPTURE_STATE, 0);
        late.deadline = NOW;
        assert_eq!(Request::check(&late.encode(), 0, Endpoint::Capture, NOW), Err(Error::TimedOut));
        late.deadline = NOW + 2_000_000_001;
        assert_eq!(Request::check(&late.encode(), 0, Endpoint::Capture, NOW), Err(Error::OutOfRange));
    }
    #[test]
    fn microphones_are_wanted_exactly_while_a_session_captures() {
        let mut captures = Captures::new(3);
        captures.open(1, Endpoint::Capture).unwrap();
        captures.open(2, Endpoint::Capture).unwrap();
        captures.open(9, Endpoint::Monitor).unwrap();
        assert_eq!(captures.open(1, Endpoint::Capture), Err(Error::InvalidArgs));
        assert_eq!(captures.capturing(), 0);
        // Nothing is queued for anyone before a start.
        captures.push(&[1, 2, 3]);
        let reply = captures.handle(1, request(CAPTURE_READ, 16));
        assert_eq!(Reply::decode(&reply).unwrap().0.status, Error::ShouldWait as i32);
        captures.handle(1, request(CAPTURE_START, 0));
        assert_eq!(captures.capturing(), 1);
        captures.push(&[1, 2, 3, 4, 5, 6]);
        captures.handle(2, request(CAPTURE_START, 0));
        captures.push(&[7, 8, 9]);
        let message = captures.handle(1, request(CAPTURE_READ, 2));
        let (reply, samples) = Reply::decode(&message).unwrap();
        assert_eq!((reply.frames, reply.channels, reply.capturing, reply.rate), (2, 3, 2, RATE));
        assert_eq!(samples, [1, 0, 2, 0, 3, 0, 4, 0, 5, 0, 6, 0]);
        let message = captures.handle(2, request(CAPTURE_READ, 16));
        assert_eq!(Reply::decode(&message).unwrap().1, [7, 0, 8, 0, 9, 0]);
        // The monitor sees the count and never samples.
        let (state, samples) = { let m = captures.handle(9, request(CAPTURE_STATE, 0)); let (r, s) = Reply::decode(&m).unwrap(); (r, s.to_vec()) };
        assert_eq!((state.capturing, state.frames, samples.len()), (2, 0, 0));
        // Stop discards what was queued; a closed endpoint stops too.
        captures.handle(1, request(CAPTURE_STOP, 0));
        assert_eq!(captures.capturing(), 1);
        captures.close(2);
        assert_eq!(captures.capturing(), 0);
        captures.handle(1, request(CAPTURE_START, 0));
        let message = captures.handle(1, request(CAPTURE_READ, 16));
        assert_eq!(Reply::decode(&message).unwrap().0.frames, 0);
        assert_eq!(Reply::decode(&captures.handle(5, request(CAPTURE_STATE, 0))).unwrap().0.status, Error::BadHandle as i32);
    }
    #[test]
    fn an_unread_session_keeps_only_its_newest_second() {
        let mut captures = Captures::new(2);
        captures.open(1, Endpoint::Capture).unwrap();
        captures.handle(1, request(CAPTURE_START, 0));
        let block: Vec<i16> = (0..2 * 1000).map(|i| (i / 2) as i16).collect();
        for _ in 0..50 {
            captures.push(&block);
        }
        let message = captures.handle(1, request(CAPTURE_READ, 4));
        let (reply, samples) = Reply::decode(&message).unwrap();
        assert_eq!((reply.frames, reply.dropped), (4, 2000));
        // 50,000 frames pushed, 48,000 kept: the oldest kept is frame 0 of the third block.
        assert_eq!(samples, [0, 0, 0, 0, 1, 0, 1, 0, 2, 0, 2, 0, 3, 0, 3, 0]);
        for key in 2..2 + MAX_SESSIONS as u64 - 1 {
            captures.open(key, Endpoint::Capture).unwrap();
        }
        assert_eq!(captures.open(99, Endpoint::Capture), Err(Error::NoResources));
    }
    #[test]
    fn samples_convert_with_saturation() {
        assert_eq!([s16(0.0), s16(0.5), s16(-0.5), s16(1.0), s16(-1.0), s16(3.0), s16(-3.0), s16(f32::NAN)], [0, 16384, -16384, 32767, -32768, 32767, -32768, 0]);
        assert_eq!(s16(1.4 / 32768.0), 1);
        assert_eq!(s16(-1.6 / 32768.0), -2);
    }
}
