//! Version 2: continuous streams, mixing and system volume.
//!
//! A `stream` endpoint carries one application stream: STREAM_WRITE moves one
//! Memory handle with up to one second of 48 kHz S16 LE stereo at byte 0 (the
//! object must cover the page-rounded length, as for version 1 PLAY); the
//! service copies it into the stream's queue and replies at once with the
//! frames still queued. A write that would queue more than QUEUE_FRAMES is
//! refused with ShouldWait and nothing is queued, so a client paces itself on
//! the replies (or STREAM_STATUS). A `control` endpoint (the system volume UI)
//! accepts only VOLUME_GET and VOLUME_SET. A `factory` endpoint answers
//! STREAM_OPEN with a new stream endpoint (one handle in the reply), up to
//! MAX_STREAMS at a time; the launcher holds one and gives each application
//! its own stream. Every request is 32 bytes:
//!
//! | Offset | Field |
//! | --- | --- |
//! | 0 | Version, u32: 2 |
//! | 4 | Operation, u32 |
//! | 8 | Request ID, u64 |
//! | 16 | Absolute monotonic deadline, u64, within the next 2 s |
//! | 24 | STREAM_WRITE: frames; VOLUME_SET: level 0..=100; otherwise 0 |
//! | 28 | VOLUME_SET: 1 muted, 0 not; otherwise 0 |
//!
//! Replies are 32 bytes: version, status (0 or a native Error), request ID,
//! frames queued on this stream, volume level, muted, sample rate.
use alloc::{collections::VecDeque, vec::Vec};
use dross_abi::Error;

pub const VERSION: u32 = 2;
pub const CLOSE: u32 = crate::CLOSE;
pub const INFO: u32 = crate::INFO;
pub const STREAM_WRITE: u32 = 4;
pub const STREAM_STATUS: u32 = 5;
pub const VOLUME_GET: u32 = 6;
pub const VOLUME_SET: u32 = 7;
pub const STREAM_OPEN: u32 = 8;
pub const MAX_STREAMS: usize = 8;
pub const MESSAGE_BYTES: usize = 32;
pub const MAX_WRITE_FRAMES: u32 = crate::RATE;
/// Per-stream queue bound: half a second of audio.
pub const QUEUE_FRAMES: usize = crate::RATE as usize / 2;

/// Little-endian u64 field helpers. Each half is encoded as a u32 so the m68k (big-endian)
/// backend never sees a U64 byte-swap across the two register halves; the wire layout is
/// unchanged (low 32 bits first).
pub fn read_u64(bytes: &[u8]) -> u64 {
    let low = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as u64;
    let high = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as u64;
    low | (high << 32)
}
pub fn write_u64(out: &mut [u8], value: u64) {
    out[0..4].copy_from_slice(&(value as u32).to_le_bytes());
    out[4..8].copy_from_slice(&((value >> 32) as u32).to_le_bytes());
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Endpoint {
    Stream,
    Control,
    Factory,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub op: u32,
    pub id: u64,
    pub deadline: u64,
    pub value: u32,
    pub flag: u32,
}
impl Request {
    pub fn encode(self) -> [u8; MESSAGE_BYTES] {
        let mut b = [0; MESSAGE_BYTES];
        b[0..4].copy_from_slice(&VERSION.to_le_bytes());
        b[4..8].copy_from_slice(&self.op.to_le_bytes());
        write_u64(&mut b[8..16], self.id);
        write_u64(&mut b[16..24], self.deadline);
        b[24..28].copy_from_slice(&self.value.to_le_bytes());
        b[28..32].copy_from_slice(&self.flag.to_le_bytes());
        b
    }
    /// Shape, endpoint permission, handle count and deadline, before any copy.
    pub fn check(bytes: &[u8], handles: usize, endpoint: Endpoint, now: u64) -> Result<Self, Error> {
        if bytes.len() != MESSAGE_BYTES {
            return Err(Error::InvalidArgs);
        }
        let w = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        if w(0) != VERSION {
            return Err(Error::InvalidArgs);
        }
        let r = Self {
            op: w(4),
            id: read_u64(&bytes[8..16]),
            deadline: read_u64(&bytes[16..24]),
            value: w(24),
            flag: w(28),
        };
        let allowed = match endpoint {
            Endpoint::Stream => matches!(r.op, STREAM_WRITE | STREAM_STATUS | VOLUME_GET | INFO | CLOSE),
            Endpoint::Control => matches!(r.op, VOLUME_GET | VOLUME_SET),
            Endpoint::Factory => matches!(r.op, STREAM_OPEN | VOLUME_GET),
        };
        let fields = match r.op {
            STREAM_WRITE => (1..=MAX_WRITE_FRAMES).contains(&r.value) && r.flag == 0,
            VOLUME_SET => r.value <= 100 && r.flag <= 1,
            _ => r.value == 0 && r.flag == 0,
        };
        if !allowed || !fields || handles != (r.op == STREAM_WRITE) as usize {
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
pub fn reply(id: u64, status: i32, queued: u32, volume: Volume) -> [u8; MESSAGE_BYTES] {
    let mut b = [0; MESSAGE_BYTES];
    b[0..4].copy_from_slice(&VERSION.to_le_bytes());
    b[4..8].copy_from_slice(&status.to_le_bytes());
    write_u64(&mut b[8..16], id);
    b[16..20].copy_from_slice(&queued.to_le_bytes());
    b[20..24].copy_from_slice(&(volume.level as u32).to_le_bytes());
    b[24..28].copy_from_slice(&(volume.muted as u32).to_le_bytes());
    b[28..32].copy_from_slice(&crate::RATE.to_le_bytes());
    b
}

/// System volume. The applied linear gain is (level/100)^3, so 50 is about
/// -18 dB and 10 about -60 dB; mute or 0 is silence. The hardware owner's
/// protection limit applies on top of this, independently.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Volume {
    pub level: u8,
    pub muted: bool,
}
impl Volume {
    pub const DEFAULT: Self = Self { level: 50, muted: false };
    /// Q16 linear gain.
    pub const fn gain_q16(self) -> u32 {
        if self.muted {
            return 0;
        }
        let l = self.level as u64;
        (l * l * l * 65536 / 1_000_000) as u32
    }
}

pub struct Stream {
    pub key: u64,
    queue: VecDeque<[i16; 2]>,
}
impl Stream {
    pub fn queued(&self) -> usize {
        self.queue.len()
    }
}

/// Sums every stream's next frame, applies the system volume, saturates to
/// S16 and places it in the four J413 speaker slots as S32 (slot 0 left woofer,
/// 1 right woofer, 2 left tweeter, 3 right tweeter). Streams that run dry
/// contribute silence; nothing is resampled.
pub struct Mixer {
    streams: Vec<Stream>,
    pub volume: Volume,
    /// The device applies `volume` itself (an AC'97 codec's attenuators, crate::ac97): `mix` sums at unity gain
    /// and only reports the volume.
    pub in_hardware: bool,
}
impl Default for Mixer {
    fn default() -> Self {
        Self::new()
    }
}
impl Mixer {
    pub const fn new() -> Self {
        Self { streams: Vec::new(), volume: Volume::DEFAULT, in_hardware: false }
    }
    pub fn open(&mut self, key: u64) -> Result<(), Error> {
        if self.streams.iter().any(|s| s.key == key) {
            return Err(Error::Busy);
        }
        if self.streams.len() >= MAX_STREAMS {
            return Err(Error::NoResources);
        }
        self.streams.try_reserve(1).map_err(|_| Error::NoMemory)?;
        self.streams.push(Stream { key, queue: VecDeque::new() });
        Ok(())
    }
    pub fn close(&mut self, key: u64) {
        self.streams.retain(|s| s.key != key);
    }
    pub fn queued(&self, key: u64) -> Option<usize> {
        self.streams.iter().find(|s| s.key == key).map(Stream::queued)
    }
    pub fn streams(&self) -> usize {
        self.streams.len()
    }
    /// Queue whole frames from S16 LE stereo bytes, or refuse with ShouldWait.
    pub fn write(&mut self, key: u64, pcm: &[u8]) -> Result<usize, Error> {
        if pcm.is_empty() || pcm.len() % crate::FRAME_BYTES as usize != 0 {
            return Err(Error::InvalidArgs);
        }
        let stream = self.streams.iter_mut().find(|s| s.key == key).ok_or(Error::NotFound)?;
        let frames = pcm.len() / crate::FRAME_BYTES as usize;
        if stream.queue.len() + frames > QUEUE_FRAMES {
            return Err(Error::ShouldWait);
        }
        stream.queue.try_reserve(frames).map_err(|_| Error::NoMemory)?;
        for f in pcm.chunks_exact(4) {
            stream.queue.push_back([i16::from_le_bytes([f[0], f[1]]), i16::from_le_bytes([f[2], f[3]])]);
        }
        Ok(stream.queue.len())
    }
    /// Fill `out` and return how many frames carried any stream data.
    pub fn mix(&mut self, out: &mut [[i32; 4]]) -> usize {
        let gain = if self.in_hardware { 65_536 } else { self.volume.gain_q16() as i64 };
        let mut live = 0;
        for frame in out.iter_mut() {
            let (mut l, mut r, mut any) = (0i64, 0i64, false);
            for s in &mut self.streams {
                if let Some([a, b]) = s.queue.pop_front() {
                    l += a as i64;
                    r += b as i64;
                    any = true;
                }
            }
            live += any as usize;
            let scale = |v: i64| ((v * gain) >> 16).clamp(i16::MIN as i64, i16::MAX as i64) as i32;
            let (l, r) = (scale(l) << 16, scale(r) << 16);
            *frame = [l, r, l, r];
        }
        live
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::vec;
    fn bytes(frames: &[[i16; 2]]) -> Vec<u8> {
        frames.iter().flat_map(|[l, r]| [l.to_le_bytes(), r.to_le_bytes()].concat()).collect()
    }
    #[test]
    fn requests_are_checked_against_the_endpoint_handles_fields_and_deadline() {
        let now = 1_000;
        let ok = |op, value, flag| Request { op, id: 9, deadline: now + 1_000_000, value, flag };
        assert!(Request::check(&ok(STREAM_WRITE, 480, 0).encode(), 1, Endpoint::Stream, now).is_ok());
        assert!(Request::check(&ok(STREAM_WRITE, 480, 0).encode(), 0, Endpoint::Stream, now).is_err());
        assert!(Request::check(&ok(STREAM_WRITE, 0, 0).encode(), 1, Endpoint::Stream, now).is_err());
        assert!(Request::check(&ok(STREAM_WRITE, 48_001, 0).encode(), 1, Endpoint::Stream, now).is_err());
        assert!(Request::check(&ok(VOLUME_SET, 40, 1).encode(), 0, Endpoint::Control, now).is_ok());
        assert!(Request::check(&ok(VOLUME_SET, 40, 0).encode(), 0, Endpoint::Stream, now).is_err());
        assert!(Request::check(&ok(STREAM_WRITE, 480, 0).encode(), 1, Endpoint::Control, now).is_err());
        assert!(Request::check(&ok(VOLUME_SET, 101, 0).encode(), 0, Endpoint::Control, now).is_err());
        assert!(Request::check(&ok(VOLUME_GET, 0, 0).encode(), 0, Endpoint::Stream, now).is_ok());
        assert!(Request::check(&ok(STREAM_OPEN, 0, 0).encode(), 0, Endpoint::Factory, now).is_ok());
        assert!(Request::check(&ok(STREAM_OPEN, 0, 0).encode(), 0, Endpoint::Stream, now).is_err());
        assert!(Request::check(&ok(STREAM_WRITE, 480, 0).encode(), 1, Endpoint::Factory, now).is_err());
        let late = Request { deadline: now, ..ok(VOLUME_GET, 0, 0) };
        assert_eq!(Request::check(&late.encode(), 0, Endpoint::Stream, now), Err(Error::TimedOut));
        let far = Request { deadline: now + 3_000_000_000, ..ok(VOLUME_GET, 0, 0) };
        assert_eq!(Request::check(&far.encode(), 0, Endpoint::Stream, now), Err(Error::OutOfRange));
        let mut v1 = ok(INFO, 0, 0).encode();
        v1[0] = 1;
        assert!(Request::check(&v1, 0, Endpoint::Stream, now).is_err());
    }
    #[test]
    fn u64_wire_fields_keep_little_endian_halves() {
        let id = 0x0102_0304_0506_0708u64;
        let deadline = 0x0807_0605_0403_0201u64;
        let mut encoded = [0u8; MESSAGE_BYTES];
        write_u64(&mut encoded[8..16], id);
        write_u64(&mut encoded[16..24], deadline);
        assert_eq!(&encoded[8..16], &[8, 7, 6, 5, 4, 3, 2, 1]);
        assert_eq!(&encoded[16..24], &[1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(read_u64(&encoded[8..16]), id);
        assert_eq!(read_u64(&encoded[16..24]), deadline);
        let now = 1_000_000_000;
        let request = Request { op: STREAM_WRITE, id, deadline: now + 1_000_000_000, value: 480, flag: 0 };
        let bytes = request.encode();
        assert_eq!(&bytes[8..16], &[8, 7, 6, 5, 4, 3, 2, 1]);
        assert_eq!(Request::check(&bytes, 1, Endpoint::Stream, now), Ok(request));
        let volume = Volume { level: 42, muted: true };
        let answered = reply(id, 0, 7, volume);
        assert_eq!(&answered[8..16], &[8, 7, 6, 5, 4, 3, 2, 1]);
        assert_eq!(read_u64(&answered[8..16]), id);
        assert_eq!(u32::from_le_bytes(answered[16..20].try_into().unwrap()), 7);
        assert_eq!(answered[20], 42);
        assert_eq!(answered[24], 1);
    }
    #[test]
    fn streams_mix_saturate_follow_volume_and_backpressure() {
        let mut m = Mixer::new();
        m.open(1).unwrap();
        m.open(2).unwrap();
        assert_eq!(m.open(1), Err(Error::Busy));
        m.volume = Volume { level: 100, muted: false };
        m.write(1, &bytes(&[[1000, -1000], [30000, 0]])).unwrap();
        m.write(2, &bytes(&[[500, 500], [30000, 0], [7, 7]])).unwrap();
        let mut out = [[0i32; 4]; 4];
        assert_eq!(m.mix(&mut out), 3);
        assert_eq!(out[0], [1500 << 16, -500 << 16, 1500 << 16, -500 << 16]);
        assert_eq!(out[1][0], i16::MAX as i32 * 65536);
        assert_eq!(out[2][0], 7 << 16);
        assert_eq!(out[3], [0; 4]);
        m.volume = Volume { level: 50, muted: false };
        m.write(1, &bytes(&[[8000, 8000]])).unwrap();
        m.mix(&mut out[..1]);
        assert_eq!(out[0][0] >> 16, 1000);
        m.volume.muted = true;
        m.write(1, &bytes(&[[8000, 8000]])).unwrap();
        m.mix(&mut out[..1]);
        assert_eq!(out[0], [0; 4]);
        // A device that applies the volume itself gets the streams at unity.
        m.in_hardware = true;
        m.write(1, &bytes(&[[8000, -8000]])).unwrap();
        m.mix(&mut out[..1]);
        assert_eq!((out[0][0] >> 16, out[0][1] >> 16), (8000, -8000));
        m.in_hardware = false;
        let half = vec![0u8; QUEUE_FRAMES * 4];
        assert_eq!(m.write(1, &half), Ok(QUEUE_FRAMES));
        assert_eq!(m.write(1, &[0; 4]), Err(Error::ShouldWait));
        assert_eq!(m.queued(1), Some(QUEUE_FRAMES));
        m.close(1);
        assert_eq!((m.queued(1), m.streams()), (None, 1));
        assert_eq!(m.write(1, &[0; 4]), Err(Error::NotFound));
        for key in 10..17 {
            m.open(key).unwrap();
        }
        assert_eq!(m.open(17), Err(Error::NoResources));
    }
    #[test]
    fn volume_curve_is_cubic_from_silence_to_unity() {
        assert_eq!(Volume { level: 0, muted: false }.gain_q16(), 0);
        assert_eq!(Volume { level: 100, muted: false }.gain_q16(), 65536);
        assert_eq!(Volume { level: 50, muted: false }.gain_q16(), 8192);
        assert_eq!(Volume { level: 100, muted: true }.gain_q16(), 0);
    }
}
