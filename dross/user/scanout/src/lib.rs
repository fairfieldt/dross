// SPDX-License-Identifier: GPL-2.0-or-later
//! SCANOUT (`protocol/schema.def`): the window server's exclusive scanout
//! channel, as gpud serves it on the D700 (driver/gpud/src/display.rs),
//! apple-dcpd on the M2, and Oscar's `native::scanout` client speaks it:
//! acquire hands over one shared surface, present shows it, release puts the
//! firmware's surface back. Requests are 8 bytes: an op and an argument.
//! Replies start with an i64 status (zero, or a negative errno).
#![no_std]

pub mod boot;
pub mod cursor;
pub mod engine;
use dross_rt::protocol::schema;

pub const ACQUIRE: u32 = schema::SCANOUT_ACQUIRE;
pub const PRESENT: u32 = schema::SCANOUT_PRESENT;
pub const RELEASE: u32 = schema::SCANOUT_RELEASE;
/// On the separate read-only view channel only: the shown surface, read-only.
pub const VIEW: u32 = schema::SCANOUT_VIEW;
/// Acquire's argument when any output will do.
pub const ANY: u32 = u32::MAX;

/// Sent unasked, after a driver restarts, on the channel of a window server that may hold a lease from an earlier
/// run: ESHUTDOWN and a zero word. No reply is 16 bytes long.
pub const LEASE_ENDED: [u8; 16] = [0x94, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0, 0, 0, 0, 0];

pub const EINVAL: i64 = -22;
pub const ENODEV: i64 = -19;
pub const EBUSY: i64 = -16;
pub const EIO: i64 = -5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    Acquire { index: u32 },
    Present,
    Release,
}
pub fn decode(bytes: &[u8]) -> Option<Request> {
    let bytes: &[u8; 8] = bytes.try_into().ok()?;
    let op = u32::from_le_bytes(bytes[..4].try_into().unwrap());
    let argument = u32::from_le_bytes(bytes[4..].try_into().unwrap());
    match op {
        ACQUIRE => Some(Request::Acquire { index: argument }),
        PRESENT => Some(Request::Present),
        RELEASE => Some(Request::Release),
        _ => None,
    }
}

/// A view channel request: VIEW with a zero argument, nothing else. The
/// window server's channel never accepts it (`decode` refuses op 3).
pub fn decode_view(bytes: &[u8]) -> bool {
    bytes.len() == 8 && bytes[..4] == VIEW.to_le_bytes() && bytes[4..] == [0; 4]
}

/// How the acquired surface keeps its pixels: the reply's flags word, bits 8-15. Every service sent 0 there before
/// radeond's 16-bit surfaces, and a window server that finds a value it doesn't know refuses the lease.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Format {
    /// 32 bits: blue in the low byte, then green and red; the top byte is unused.
    #[default]
    Xrgb8888 = 0,
    /// 16 bits: red in the top 5, green in the middle 6, blue in the low 5.
    Rgb565 = 1,
}
impl Format {
    pub const fn bytes(self) -> u32 {
        match self {
            Format::Xrgb8888 => 4,
            Format::Rgb565 => 2,
        }
    }
    /// The format a reply's flags word names, if any this crate knows.
    pub const fn from_flags(flags: u32) -> Option<Format> {
        match (flags >> 8) & 0xff {
            0 => Some(Format::Xrgb8888),
            1 => Some(Format::Rgb565),
            _ => None,
        }
    }
    /// An XRGB8888 colour as a pixel of this format, each channel cut to its bits (no dither: a driver's splash and
    /// test patterns; the window server dithers what it draws).
    pub const fn encode(self, color: u32) -> u32 {
        match self {
            Format::Xrgb8888 => color & 0xff_ffff,
            Format::Rgb565 => (color >> 8 & 0xf800) | (color >> 5 & 0x07e0) | (color >> 3 & 0x001f),
        }
    }
}

/// The acquired surface. `pitch` is in pixels, of the format's size (4 bytes for every service but a 16-bit one);
/// `bytes` covers the shared memory the reply carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Info {
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
    pub frame: u32,
    pub bytes: u64,
}
/// gpud's flags for an output that is connected and enabled.
const LIVE: u32 = 3;
pub fn acquire_reply(info: &Info) -> [u8; 48] {
    acquire_reply_in(Format::Xrgb8888, info)
}
/// ACQUIRE's reply for a surface of `format`'s pixels.
pub fn acquire_reply_in(format: Format, info: &Info) -> [u8; 48] {
    let mut out = [0u8; 48];
    let words = [
        0,
        info.width,
        info.height,
        info.pitch,
        0,
        0,
        info.frame,
        LIVE | (format as u32) << 8,
    ];
    for (i, word) in words.into_iter().enumerate() {
        out[8 + i * 4..12 + i * 4].copy_from_slice(&word.to_le_bytes());
    }
    out[40..].copy_from_slice(&info.bytes.to_le_bytes());
    out
}
pub fn present_reply(status: i64, frame: u32) -> [u8; 12] {
    let mut out = [0u8; 12];
    out[..8].copy_from_slice(&status.to_le_bytes());
    out[8..].copy_from_slice(&frame.to_le_bytes());
    out
}
pub fn status_reply(status: i64) -> [u8; 8] {
    status.to_le_bytes()
}

/// What the display owner must do for one request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Answer with this status and nothing else.
    Refuse(i64),
    /// Hand over the surface, then report the result with `acquired`.
    Acquire,
    /// Show the shared surface, wait for the frame, then `presented`.
    Present,
    /// Put the firmware's surface back, then `released`.
    Release,
    /// Not held: nothing to restore.
    Released,
}

/// One owner at a time. A DCP command that fails leaves the display in an
/// unknown state, so nothing further is handed out until the service restarts.
#[derive(Debug, Default)]
pub struct Session {
    held: bool,
    frame: u32,
    failed: bool,
}
impl Session {
    /// A session an earlier run of the display service handed over.
    pub fn resumed(held: bool, frame: u32) -> Self {
        Self { held, frame, failed: false }
    }
    pub fn frame(&self) -> u32 {
        self.frame
    }
    pub fn held(&self) -> bool {
        self.held
    }
    pub fn step(&self, request: Request) -> Step {
        match request {
            Request::Acquire { index } if index != 0 && index != ANY => Step::Refuse(ENODEV),
            Request::Acquire { .. } if self.held || self.failed => Step::Refuse(EBUSY),
            Request::Acquire { .. } => Step::Acquire,
            Request::Present if !self.held || self.failed => Step::Refuse(EINVAL),
            Request::Present => Step::Present,
            Request::Release if !self.held => Step::Released,
            Request::Release => Step::Release,
        }
    }
    /// Whether a viewer may have the surface: only while a compositor holds
    /// it, and not after a failed command.
    pub fn view(&self) -> Result<(), i64> {
        if self.held && !self.failed {
            Ok(())
        } else {
            Err(ENODEV)
        }
    }
    pub fn acquired(&mut self) {
        self.held = true;
    }
    /// The next frame number, which the client requires to change, or the failure.
    pub fn presented(&mut self, ok: bool) -> Result<u32, i64> {
        if !ok {
            self.failed = true;
            return Err(EIO);
        }
        self.frame = self.frame.wrapping_add(1);
        Ok(self.frame)
    }
    /// A failed restore keeps the session held: the client retains its custody
    /// and may retry, as `native::scanout` does.
    pub fn released(&mut self, ok: bool) -> i64 {
        if !ok {
            self.failed = true;
            return EIO;
        }
        self.held = false;
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lease_ended_is_eshutdown_and_no_reply_length() {
        assert_eq!(i64::from_le_bytes(LEASE_ENDED[..8].try_into().unwrap()), -108);
        assert!(![8, 12, 48].contains(&LEASE_ENDED.len()));
    }

    fn request(op: u32, argument: u32) -> [u8; 8] {
        let mut out = [0u8; 8];
        out[..4].copy_from_slice(&op.to_le_bytes());
        out[4..].copy_from_slice(&argument.to_le_bytes());
        out
    }

    #[test]
    fn the_format_is_in_the_flags_word() {
        let info = Info { width: 1280, height: 600, pitch: 1280, frame: 1, bytes: 1_536_000 };
        let flags = |reply: [u8; 48]| u32::from_le_bytes(reply[36..40].try_into().unwrap());
        assert_eq!(flags(acquire_reply(&info)), LIVE);
        assert_eq!(Format::from_flags(flags(acquire_reply(&info))), Some(Format::Xrgb8888));
        assert_eq!(Format::from_flags(flags(acquire_reply_in(Format::Rgb565, &info))), Some(Format::Rgb565));
        assert_eq!(Format::from_flags(LIVE | 7 << 8), None);
        assert_eq!(Format::Rgb565.encode(0xffffff), 0xffff);
        assert_eq!(Format::Rgb565.encode(0xff0000), 0xf800);
        assert_eq!(Format::Rgb565.encode(0x00ff00), 0x07e0);
        assert_eq!(Format::Rgb565.encode(0x0000ff), 0x001f);
    }

    #[test]
    fn ops_are_the_wire_values() {
        assert_eq!((ACQUIRE, PRESENT, RELEASE, VIEW), (0, 1, 2, 3));
    }

    #[test]
    fn decodes_the_clients_requests_only() {
        assert_eq!(
            decode(&request(0, u32::MAX)),
            Some(Request::Acquire { index: ANY })
        );
        assert_eq!(decode(&request(1, 0)), Some(Request::Present));
        assert_eq!(decode(&request(2, 0)), Some(Request::Release));
        assert_eq!(decode(&request(3, 0)), None);
        assert_eq!(decode(&[0; 7]), None);
        assert_eq!(decode(&[0; 9]), None);
    }

    #[test]
    fn view_is_its_own_request_and_needs_a_held_surface() {
        assert!(decode_view(&request(VIEW, 0)));
        assert!(!decode_view(&request(VIEW, 1)));
        assert!(!decode_view(&request(ACQUIRE, 0)));
        assert!(!decode_view(&[3, 0, 0, 0]));
        let mut s = Session::default();
        assert_eq!(s.view(), Err(ENODEV));
        s.acquired();
        assert_eq!(s.view(), Ok(()));
        assert_eq!(s.presented(false), Err(EIO));
        assert_eq!(s.view(), Err(ENODEV));
    }

    #[test]
    fn acquire_reply_matches_the_client_layout() {
        let info = Info {
            width: 2560,
            height: 1600,
            pitch: 2560,
            frame: 7,
            bytes: 2560 * 1600 * 4,
        };
        let r = acquire_reply(&info);
        let word = |at: usize| u32::from_le_bytes(r[at..at + 4].try_into().unwrap());
        // native::scanout reads status, then index, width, height, pitch at 8..24, frame at 32, bytes at 40.
        assert_eq!(i64::from_le_bytes(r[..8].try_into().unwrap()), 0);
        assert_eq!(
            (word(8), word(12), word(16), word(20), word(32)),
            (0, 2560, 1600, 2560, 7)
        );
        assert_eq!(u64::from_le_bytes(r[40..].try_into().unwrap()), info.bytes);
        assert_eq!(word(36), LIVE);
        let p = present_reply(0, 9);
        assert_eq!(p.len(), 12);
        assert_eq!(u32::from_le_bytes(p[8..].try_into().unwrap()), 9);
        assert_eq!(status_reply(EIO), (-5i64).to_le_bytes());
    }

    #[test]
    fn one_owner_presents_and_restores() {
        let mut s = Session::default();
        assert_eq!(s.step(Request::Present), Step::Refuse(EINVAL));
        assert_eq!(s.step(Request::Release), Step::Released);
        assert_eq!(s.step(Request::Acquire { index: 1 }), Step::Refuse(ENODEV));
        assert_eq!(s.step(Request::Acquire { index: ANY }), Step::Acquire);
        s.acquired();
        assert_eq!(s.step(Request::Acquire { index: 0 }), Step::Refuse(EBUSY));
        assert_eq!(s.step(Request::Present), Step::Present);
        assert_eq!(s.presented(true), Ok(1));
        assert_eq!(s.step(Request::Present), Step::Present);
        assert_eq!(s.presented(true), Ok(2));
        assert_eq!(s.step(Request::Release), Step::Release);
        assert_eq!(s.released(true), 0);
        // A new owner shows the surface again and frame numbers keep increasing.
        assert_eq!(s.step(Request::Acquire { index: 0 }), Step::Acquire);
        s.acquired();
        assert_eq!(s.step(Request::Present), Step::Present);
        assert_eq!(s.presented(true), Ok(3));
    }

    #[test]
    fn a_failed_command_stops_handing_out_the_display() {
        let mut s = Session::default();
        s.acquired();
        assert_eq!(s.presented(false), Err(EIO));
        assert_eq!(s.step(Request::Present), Step::Refuse(EINVAL));
        // The client may still ask for the firmware surface back.
        assert_eq!(s.step(Request::Release), Step::Release);
        assert_eq!(s.released(true), 0);
        assert_eq!(s.step(Request::Acquire { index: ANY }), Step::Refuse(EBUSY));
    }

    #[test]
    fn a_failed_restore_keeps_custody_for_a_retry() {
        let mut s = Session::default();
        s.acquired();
        assert_eq!(s.released(false), EIO);
        assert!(s.held());
        assert_eq!(s.step(Request::Release), Step::Release);
        assert_eq!(s.released(true), 0);
        assert!(!s.held());
    }
}
