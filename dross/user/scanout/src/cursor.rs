// SPDX-License-Identifier: GPL-2.0-or-later
//! CURSOR (`protocol/schema.def`): the window server's one-way channel to a display driver's hardware cursor, beside
//! its scanout. Each message is 12 bytes: a shape number (below the desktop's `oscar_desktop::server::CURSOR_SHAPES`,
//! whose images `oscar_desktop::server::cursor_image` draws) and the pointer's hot-spot position on the screen, x and y,
//! all little-endian. There is no reply: the driver shows the newest message it has read, so a writer that finds the
//! channel full drops the message. A window server given the channel stops drawing the pointer itself.
//!
//! Served by gpud on Cedar (five) and radeond on the RV100 (the VAIO); windowd's seat thread writes it.

/// The length of every message.
pub const MESSAGE: usize = 12;

pub fn encode(shape: u32, x: i32, y: i32) -> [u8; MESSAGE] {
    let mut out = [0; MESSAGE];
    out[..4].copy_from_slice(&shape.to_le_bytes());
    out[4..8].copy_from_slice(&x.to_le_bytes());
    out[8..].copy_from_slice(&y.to_le_bytes());
    out
}

/// A message's shape and hot-spot position, if it is one.
pub fn decode(bytes: &[u8]) -> Option<(u32, i32, i32)> {
    let bytes: &[u8; MESSAGE] = bytes.try_into().ok()?;
    let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    Some((word(0), word(4) as i32, word(8) as i32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_round_trips_and_nothing_else_decodes() {
        let bytes = encode(2, -3, 1199);
        assert_eq!(bytes, [2, 0, 0, 0, 0xfd, 0xff, 0xff, 0xff, 0xaf, 4, 0, 0]);
        assert_eq!(decode(&bytes), Some((2, -3, 1199)));
        assert_eq!(decode(&bytes[..11]), None);
        assert_eq!(decode(&[0; 13]), None);
    }
}
