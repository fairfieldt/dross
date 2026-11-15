// SPDX-License-Identifier: GPL-2.0-or-later
//! The brightness channel between settingsd and apple-dcpd, agreed with #2110 (Settings). Init gives its ends to
//! those two alone (hallow.toml's `dcpsettings`: settingsd's `display-brightness`, apple-dcpd's `settings`), so
//! holding an end is the permission. Little-endian, no attachments; one reply per request, in order:
//!
//! - `DBQ1` and 4 zero bytes: the brightness now.
//! - `DBS1` and a u32 percent, 1..=100: set it. Anything else is refused and changes nothing.
//! - Reply `DBV1`, an i32 status (0 done, -22 refused, -5 the display did not take it), and the u32 percent in force.
//!
//! The percent is the user's value: what the panel shows when not dimmed for idle or off.
use crate::iomfb::backlight;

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

/// A request settingsd sends, from its bytes and how many handles came with them.
pub fn decode(bytes: &[u8], handles: usize) -> Option<Request> {
    if handles != 0 || bytes.len() != REQUEST {
        return None;
    }
    let value = u32::from_le_bytes(bytes[4..8].try_into().ok()?);
    match &bytes[..4] {
        b"DBQ1" if value == 0 => Some(Request::Query),
        b"DBS1" if (1..=100).contains(&value) => Some(Request::Set(value)),
        _ => None,
    }
}

pub fn encode(request: Request) -> [u8; REQUEST] {
    let (tag, value) = match request {
        Request::Query => (b"DBQ1", 0),
        Request::Set(percent) => (b"DBS1", percent),
    };
    let mut out = [0; REQUEST];
    out[..4].copy_from_slice(tag);
    out[4..].copy_from_slice(&value.to_le_bytes());
    out
}

pub fn reply(status: i32, percent: u32) -> [u8; REPLY] {
    let mut out = [0; REPLY];
    out[..4].copy_from_slice(b"DBV1");
    out[4..8].copy_from_slice(&status.to_le_bytes());
    out[8..].copy_from_slice(&percent.to_le_bytes());
    out
}

/// (status, percent) from apple-dcpd's reply.
pub fn decode_reply(bytes: &[u8]) -> Option<(i32, u32)> {
    if bytes.len() != REPLY || &bytes[..4] != b"DBV1" {
        return None;
    }
    Some((i32::from_le_bytes(bytes[4..8].try_into().ok()?), u32::from_le_bytes(bytes[8..].try_into().ok()?)))
}

/// The lowest backlight level the panel shows: 0 to 2 are black (backlight::dac).
pub const DIMMEST: u32 = 3;

/// The backlight level (backlight::dac's scale) for a percent, 1 the dimmest visible and 100 the brightest.
pub fn level(percent: u32) -> u32 {
    let percent = percent.clamp(1, 100);
    DIMMEST + ((percent - 1) * (backlight::MAX - DIMMEST) + 49) / 99
}

/// The percent for a backlight level, the inverse of `level`.
pub fn percent(level: u32) -> u32 {
    let level = level.clamp(DIMMEST, backlight::MAX);
    1 + ((level - DIMMEST) * 99 + (backlight::MAX - DIMMEST) / 2) / (backlight::MAX - DIMMEST)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_round_trip_and_bad_ones_are_refused() {
        for request in [Request::Query, Request::Set(1), Request::Set(57), Request::Set(100)] {
            assert_eq!(decode(&encode(request), 0), Some(request));
        }
        assert_eq!(decode(&encode(Request::Set(40)), 1), None, "an attached handle");
        assert_eq!(decode(&encode(Request::Set(40))[..7], 0), None, "short");
        let mut zero = encode(Request::Set(1));
        zero[4] = 0;
        assert_eq!(decode(&zero, 0), None, "0 % is not a brightness");
        assert_eq!(decode(&encode(Request::Set(101)), 0), None);
        let mut query = encode(Request::Query);
        query[4] = 1;
        assert_eq!(decode(&query, 0), None, "a query carries zeros");
        assert_eq!(decode(b"DBX1\0\0\0\0", 0), None);
        assert_eq!(decode_reply(&reply(EIO, 33)), Some((EIO, 33)));
        assert_eq!(decode_reply(&reply(DONE, 33)[..11]), None);
    }

    #[test]
    fn every_percent_is_visible_and_survives_the_round_trip() {
        assert_eq!(level(1), DIMMEST);
        assert_eq!(level(100), backlight::MAX);
        let mut previous = 0;
        for p in 1..=100 {
            let l = level(p);
            assert!(l > previous, "{p}% must be brighter than {}%", p - 1);
            assert_ne!(backlight::dac(l), 0, "{p}% must not be black");
            assert_eq!(percent(l), p);
            previous = l;
        }
        // Levels the DCP reports between ours map to the nearest percent, never 0 or over 100.
        for l in 0..=backlight::MAX + 5 {
            assert!((1..=100).contains(&percent(l)));
        }
    }
}
