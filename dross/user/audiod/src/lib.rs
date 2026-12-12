//! Versioned native PCM messages. A channel endpoint grants one exclusive playback session.
#![no_std]
extern crate alloc;

pub mod ac97;
pub mod corb;
pub mod hdmi;
pub mod pcm;
pub mod protection;
pub mod capture;
/// The ALi M5451 on the Sony VAIO PCG-C1MSX, with its AC'97 codec (`ac97`).
pub mod m5451;
pub mod wake;
pub mod wake_pcm;
#[cfg(any(feature = "client", feature = "native", test))]
pub mod playback;
/// A playback provider's side of the `audio` broker service.
#[cfg(any(feature = "client", feature = "native"))]
pub mod factory;
pub mod stream;

pub const RATE: u32 = 48_000;
pub const CHANNELS: u32 = 2;
pub const FRAME_BYTES: u32 = 4;
pub const MAX_FRAMES: u32 = RATE;
pub const VERSION: u32 = 1;
pub const PLAY: u32 = 1;
pub const CLOSE: u32 = 2;
pub const INFO: u32 = 3;
pub const MESSAGE_BYTES: usize = 32;

/// PLAY moves exactly one Memory handle, containing signed16 LE interleaved stereo at byte0.
/// The client must finish writing before sending. The server snapshots before starting DMA.
/// Reply means playback has stopped, including on errors; received Memory is always closed.
/// One outstanding request per endpoint. All deadlines are absolute monotonic nanoseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub op: u32,
    pub id: u64,
    pub deadline: u64,
    pub frames: u32,
}
impl Request {
    pub fn encode(self) -> [u8; MESSAGE_BYTES] {
        let mut out = [0; MESSAGE_BYTES];
        out[0..4].copy_from_slice(&VERSION.to_le_bytes());
        out[4..8].copy_from_slice(&self.op.to_le_bytes());
        out[8..16].copy_from_slice(&self.id.to_le_bytes());
        out[16..24].copy_from_slice(&self.deadline.to_le_bytes());
        out[24..28].copy_from_slice(&self.frames.to_le_bytes());
        out
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != MESSAGE_BYTES
            || u32::from_le_bytes(bytes[0..4].try_into().ok()?) != VERSION
            || bytes[28..32] != [0; 4]
        {
            return None;
        }
        let result = Self {
            op: u32::from_le_bytes(bytes[4..8].try_into().ok()?),
            id: u64::from_le_bytes(bytes[8..16].try_into().ok()?),
            deadline: u64::from_le_bytes(bytes[16..24].try_into().ok()?),
            frames: u32::from_le_bytes(bytes[24..28].try_into().ok()?),
        };
        if !matches!(result.op, PLAY | CLOSE | INFO)
            || (result.op == PLAY && !(1..=MAX_FRAMES).contains(&result.frames))
            || (result.op != PLAY && result.frames != 0)
        {
            return None;
        }
        Some(result)
    }
}

/// Validate one service message before touching hardware. Deadlines are at most
/// 2 s away, and PLAY's must allow for the clip itself plus its silent drain.
pub fn check_request(bytes: &[u8], handles: usize, now: u64) -> Result<Request, dross_abi::Error> {
    use dross_abi::Error;
    let request = Request::decode(bytes).ok_or(Error::InvalidArgs)?;
    if handles != (request.op == PLAY) as usize {
        return Err(Error::InvalidArgs);
    }
    if request.deadline <= now {
        return Err(Error::TimedOut);
    }
    if request.deadline > now.saturating_add(2_000_000_000) {
        return Err(Error::OutOfRange);
    }
    let length = request.frames as u64 * 1_000_000_000 / RATE as u64;
    let drain = pcm::DRAIN_BYTES as u64 * 1_000_000_000 / (RATE * FRAME_BYTES) as u64;
    if request.op == PLAY && request.deadline - now < length + drain {
        return Err(Error::TimedOut);
    }
    Ok(request)
}

/// Reply: version:u32, status:i32 (native Error or0), request id:u64,
/// played frames:u32, sample rate:u32, channels:u32, sample bits:u32.
pub fn reply(id: u64, status: i32, frames: u32) -> [u8; MESSAGE_BYTES] {
    let mut bytes = [0; MESSAGE_BYTES];
    bytes[0..4].copy_from_slice(&VERSION.to_le_bytes());
    bytes[4..8].copy_from_slice(&status.to_le_bytes());
    bytes[8..16].copy_from_slice(&id.to_le_bytes());
    bytes[16..20].copy_from_slice(&frames.to_le_bytes());
    bytes[20..24].copy_from_slice(&RATE.to_le_bytes());
    bytes[24..28].copy_from_slice(&CHANNELS.to_le_bytes());
    bytes[28..32].copy_from_slice(&16u32.to_le_bytes());
    bytes
}

/// Connection list expansion from HDA short/long form, including range entries.
/// Reject malformed ranges, duplicate/cyclic routes are handled by the route search.
pub fn connections(raw: &[u16], long: bool) -> Option<alloc::vec::Vec<u8>> {
    let mut out = alloc::vec::Vec::new();
    let flag = if long { 0x8000 } else { 0x80 };
    for &item in raw {
        let nid = item & !flag;
        if nid > 255 || nid == 0 {
            return None;
        }
        if item & flag != 0 {
            let &last = out.last()?;
            if nid <= last as u16 {
                return None;
            }
            for n in last + 1..=nid as u8 {
                out.push(n);
            }
        } else {
            out.push(nid as u8);
        }
        if out.len() > 256 {
            return None;
        }
    }
    Some(out)
}

#[cfg(feature = "native")]
pub mod hda;
#[cfg(all(feature = "native",target_arch="riscv64"))]
pub mod native;
/// A playback provider's serving of the `audio` service, apart from its device.
#[cfg(feature = "native")]
pub mod provider;
/// Cedar's HDMI audio on five: the HDA function from pcid, the display side from gpud (`afmt`).
#[cfg(all(feature = "native",target_arch="riscv64"))]
pub mod cedar;

/// The channel between audiod and the display driver that owns an HDMI encoder's audio packets (gpud's Cedar AFMT):
/// one-byte requests, each answered with a little-endian i32 status (0, or a negative errno) and START's sink data.
pub mod afmt {
    /// Programs the encoder's audio (48 kHz stereo PCM, infoframes, clock regeneration) for the attached sink, or keeps
    /// it as it is if it already is. Reply: status, then the sink's 128-byte EDID CTA extension.
    pub const START: u8 = 1;
    /// Stops the encoder's audio and restores the display's mode. Only once HDA has stopped and its bus mastering is
    /// off. Reply: status.
    pub const STOP: u8 = 2;
    /// No attached sink takes audio.
    pub const ENODEV: i32 = -19;
    pub const EIO: i32 = -5;
    pub const CTA_BYTES: usize = 128;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn messages_are_strict_and_bounded() {
        let r = Request {
            op: PLAY,
            id: 42,
            deadline: 123,
            frames: MAX_FRAMES,
        };
        assert_eq!(Request::decode(&r.encode()), Some(r));
        let mut b = r.encode();
        b[31] = 1;
        assert_eq!(Request::decode(&b), None);
        assert_eq!(Request::decode(&b[..31]), None);
        assert_eq!(
            Request::decode(
                &Request {
                    frames: MAX_FRAMES + 1,
                    ..r
                }
                .encode()
            ),
            None
        );
        assert_eq!(Request::decode(&Request { frames: 0, ..r }.encode()), None);
    }
    #[test]
    fn service_requests_are_checked_before_hardware() {
        use dross_abi::Error;
        const NOW: u64 = 1_000_000_000;
        let play = |deadline, frames| Request { op: PLAY, id: 1, deadline, frames }.encode();
        assert!(check_request(&play(NOW + 1_000_000_000, 12000), 1, NOW).is_ok());
        assert_eq!(check_request(&play(NOW + 1_000_000_000, 12000), 0, NOW), Err(Error::InvalidArgs));
        assert_eq!(check_request(&play(NOW + 1_000_000_000, 48000), 1, NOW), Err(Error::TimedOut));
        assert_eq!(check_request(&play(NOW, 12000), 1, NOW), Err(Error::TimedOut));
        assert_eq!(check_request(&play(NOW + 2_000_000_001, 12000), 1, NOW), Err(Error::OutOfRange));
        for op in [INFO, CLOSE] {
            let m = Request { op, id: 2, deadline: NOW + 1, frames: 0 }.encode();
            assert!(check_request(&m, 0, NOW).is_ok());
            assert_eq!(check_request(&m, 1, NOW), Err(Error::InvalidArgs));
        }
        assert_eq!(check_request(&[0; 3], 0, NOW), Err(Error::InvalidArgs));
    }
    #[test]
    fn connection_ranges_and_bad_tables() {
        assert_eq!(connections(&[2, 0x85, 9], false).unwrap(), [2, 3, 4, 5, 9]);
        assert_eq!(connections(&[2, 0x8004], true).unwrap(), [2, 3, 4]);
        assert!(connections(&[0x85], false).is_none());
        assert!(connections(&[5, 0x83], false).is_none());
        assert!(connections(&[256], true).is_none());
    }
}

pub mod wake_guard;
