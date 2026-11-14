// SPDX-License-Identifier: GPL-2.0-or-later
//! The camera service: frames from a camera for one client at a time, and whether it is streaming.
//! See PROTOCOL.md. A hardware owner implements `server::Backend`; programs use `client::Camera`.
#![cfg_attr(not(test), no_std)]
extern crate alloc;
pub mod client;
pub mod fake;
pub mod server;
pub mod wire;

/// The broker name for streaming. Only programs given camera authority have it in their view.
pub const SERVICE: &str = "camera";
/// The broker name that answers only STATUS, for an indicator.
pub const STATUS_SERVICE: &str = "camera/status";
/// Two planes: full-size luma, then interleaved Cb/Cr at half size, each row `stride` bytes.
pub const FORMAT_NV12: u32 = u32::from_le_bytes(*b"NV12");
pub const MAX_MODES: usize = 8;
pub const MAX_BUFFERS: usize = 4;
/// The longest a FRAME request may ask the service to wait.
pub const MAX_WAIT_MS: u32 = 2_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mode {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub format: u32,
    pub frame_bytes: u32,
    /// Nominal frames per 1000 seconds.
    pub millihertz: u32,
}
impl Mode {
    pub fn nv12(width: u32, height: u32, stride: u32, millihertz: u32) -> Self {
        Self { width, height, stride, format: FORMAT_NV12, frame_bytes: stride * height * 3 / 2, millihertz }
    }
    pub fn valid(&self) -> bool {
        self.format == FORMAT_NV12 && self.width != 0 && self.height != 0 && self.width <= 8192 && self.height <= 8192
            && self.width % 2 == 0 && self.height % 2 == 0 && self.stride >= self.width && self.stride <= 16384
            && self.frame_bytes as u64 == self.stride as u64 * self.height as u64 * 3 / 2
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// Frames are being captured for a client.
    pub streaming: bool,
    /// Frames delivered to clients since the service started.
    pub frames: u64,
}

/// One delivered frame: which of the stream's buffers holds it, its number since START and when it
/// was captured (monotonic nanoseconds).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameInfo {
    pub buffer: u32,
    pub sequence: u64,
    pub timestamp: u64,
}

/// How the camera exposes and colours its picture. They belong to the camera, not a connection: a change holds for
/// every later session until the service restarts, and takes effect at once on a session that is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Controls {
    /// The camera sets exposure and gain itself. Off holds them where they are.
    pub auto_exposure: bool,
    /// The camera corrects white balance by what is in the scene, beyond its usual automatic white balance.
    pub scene_white_balance: bool,
    /// In a dark room the frame rate may drop to half, for longer exposures and a brighter picture.
    pub low_light: bool,
    /// The mains frequency of the room's lights, 50 or 60 Hz: exposures avoid their flicker.
    pub flicker_hz: u32,
}
impl Default for Controls {
    fn default() -> Self {
        Self { auto_exposure: true, scene_white_balance: true, low_light: true, flicker_hz: 60 }
    }
}
impl Controls {
    pub fn valid(&self) -> bool {
        matches!(self.flicker_hz, 50 | 60)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Unsupported,
    /// This connection may not do that: a status connection asked to stream.
    Denied,
    Unavailable,
    /// Another client is streaming.
    Busy,
    Malformed,
    /// Not streaming, or already streaming.
    BadState,
    TimedOut,
}
pub type Result<T> = core::result::Result<T, Error>;
