//! The two small private channels acpid answers on a PC laptop besides powerd's battery request. Little-endian,
//! no attachments, one reply per request, in order; holding an end is the permission (init gives each to one
//! program).
//!
//! `brightness`, settingsd's `display-brightness` (the protocol apple-dcpd defines, apple-dcp/src/brightness.rs):
//! - `DBQ1` and 4 zero bytes: the brightness now; `DBS1` and a u32 percent, 1..=100: set it.
//! - Reply `DBV1`, an i32 status (0 done, -22 refused, -5 the hardware did not take it), the u32 percent in force.
//!
//! `bluetooth`, for whoever brings Bluetooth up (the USB driver, whose bus the radio is on once it has power):
//! - `BTQ1` and 4 zero bytes: whether its power is on; `BTS1` and a u32, 1 on or 0 off: switch it.
//! - Reply `BTV1`, an i32 status as above, and the u32 state in force (1 on, 0 off).
//!
//! `camera`, for the camera's driver (mb86393), which waits between commands itself:
//! - `CMQ1`, then the SPIC command, its argument, a value and a zero byte: one of `spic::camera`'s (power, power
//!   state, a module register read or written).
//! - Reply `CMV1`, an i32 status as above, and the u32 answer byte.

pub const REQUEST: usize = 8;
pub const REPLY: usize = 12;
pub const DONE: i32 = 0;
pub const EINVAL: i32 = -22;
pub const EIO: i32 = -5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    Query,
    Set(u32),
}

fn decode(bytes: &[u8], handles: usize, query: &[u8; 4], set: &[u8; 4], allowed: impl Fn(u32) -> bool) -> Option<Request> {
    if handles != 0 || bytes.len() != REQUEST {
        return None;
    }
    let value = u32::from_le_bytes(bytes[4..8].try_into().ok()?);
    match &bytes[..4] {
        tag if tag == query && value == 0 => Some(Request::Query),
        tag if tag == set && allowed(value) => Some(Request::Set(value)),
        _ => None,
    }
}
fn reply(tag: &[u8; 4], status: i32, value: u32) -> [u8; REPLY] {
    let mut out = [0; REPLY];
    out[..4].copy_from_slice(tag);
    out[4..8].copy_from_slice(&status.to_le_bytes());
    out[8..].copy_from_slice(&value.to_le_bytes());
    out
}

pub fn brightness_request(bytes: &[u8], handles: usize) -> Option<Request> {
    decode(bytes, handles, b"DBQ1", b"DBS1", |p| (1..=100).contains(&p))
}
pub fn brightness_reply(status: i32, percent: u32) -> [u8; REPLY] {
    reply(b"DBV1", status, percent)
}
pub fn bluetooth_request(bytes: &[u8], handles: usize) -> Option<Request> {
    decode(bytes, handles, b"BTQ1", b"BTS1", |v| v <= 1)
}
pub fn bluetooth_reply(status: i32, on: bool) -> [u8; REPLY] {
    reply(b"BTV1", status, on as u32)
}

/// A camera command: the SPIC command, its argument and value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CameraCall {
    pub command: u8,
    pub argument: u8,
    pub value: u8,
}
pub fn camera_request(bytes: &[u8], handles: usize) -> Option<CameraCall> {
    if handles != 0 || bytes.len() != REQUEST || &bytes[..4] != b"CMQ1" || bytes[7] != 0 {
        return None;
    }
    Some(CameraCall { command: bytes[4], argument: bytes[5], value: bytes[6] })
}
pub fn camera_reply(status: i32, answer: u8) -> [u8; REPLY] {
    reply(b"CMV1", status, answer as u32)
}

/// The panel's backlight on the VAIO C1 series is the EC's register 0x96, 0 to 255 (Linux's sonypi gets and sets
/// it there). Percent 1 is the lowest value that is not 0, 100 is 255.
pub fn backlight(percent: u32) -> u8 {
    let percent = percent.clamp(1, 100);
    (1 + ((percent - 1) * 254 + 49) / 99) as u8
}
pub fn backlight_percent(value: u8) -> u32 {
    let value = value.max(1) as u32;
    1 + ((value - 1) * 99 + 127) / 254
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn requests_need_their_exact_shape() {
        assert_eq!(brightness_request(b"DBQ1\0\0\0\0", 0), Some(Request::Query));
        assert_eq!(brightness_request(b"DBS1\x32\0\0\0", 0), Some(Request::Set(50)));
        assert_eq!(brightness_request(b"DBS1\0\0\0\0", 0), None, "0 is not a brightness");
        assert_eq!(brightness_request(b"DBS1\x65\0\0\0", 0), None, "101 neither");
        assert_eq!(brightness_request(b"DBQ1\0\0\0\0", 1), None);
        assert_eq!(brightness_request(b"DBQ1\0\0\0", 0), None);
        assert_eq!(bluetooth_request(b"BTS1\x01\0\0\0", 0), Some(Request::Set(1)));
        assert_eq!(bluetooth_request(b"BTS1\x02\0\0\0", 0), None);
        assert_eq!(bluetooth_request(b"DBQ1\0\0\0\0", 0), None);
        assert_eq!(&bluetooth_reply(DONE, true), b"BTV1\0\0\0\0\x01\0\0\0");
        assert_eq!(&brightness_reply(EIO, 7)[..8], b"DBV1\xfb\xff\xff\xff");
    }
    #[test]
    fn camera_requests_carry_three_bytes() {
        assert_eq!(camera_request(b"CMQ1\x90\x10\x5a\0", 0), Some(CameraCall { command: 0x90, argument: 0x10, value: 0x5a }));
        assert_eq!(camera_request(b"CMQ1\x90\x10\x5a\x01", 0), None);
        assert_eq!(camera_request(b"CMQ1\x91\x01\0\0", 1), None);
        assert_eq!(camera_request(b"BTQ1\0\0\0\0", 0), None);
        assert_eq!(&camera_reply(DONE, 0x02), b"CMV1\0\0\0\0\x02\0\0\0");
    }
    #[test]
    fn percent_and_backlight_go_both_ways() {
        assert_eq!((backlight(1), backlight(100), backlight(50)), (1, 255, 127));
        for p in 1..=100 {
            assert_eq!(backlight_percent(backlight(p)), p);
        }
        assert_eq!(backlight_percent(0), 1);
    }
}
