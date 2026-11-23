// SPDX-License-Identifier: GPL-2.0-only
//! Outbound GLINK fence for the muted SDM845 playback grant. The owner runs
//! negotiation, retransmission policy and APR reply/stream ordering.
use crate::{adsp_apr, q6core, tone};
use wcn3990::glink::{Header, wire_size};

/// Reject alternate channels, fragmented data and APR commands outside the
/// fixed playback route. The 20 advertised receive intents are bounded pio
/// buffers in the link, never ADSP access to user memory.
pub fn allows(frame: &[u8]) -> bool {
    let Ok(h) = Header::parse(frame) else { return false };
    if wire_size(frame) != Ok(frame.len()) {
        return false;
    }
    match h.command {
        0 | 1 => h.channel == 1 && h.value <= 1,
        2 => h.channel == 1 && h.value == 14 && frame[8..] == *b"apr_audio_svc\0\0\0",
        3 => h.channel == 1 && h.value == 0,
        4 | 11 => h.channel != 0 && h.value == 0,
        5 => {
            h.channel == 1
                && h.value <= 20
                && frame[8..].chunks_exact(8).all(|intent| (1..=512).contains(&word(intent, 0)))
        }
        6 | 14 => h.channel == 1,
        7 => h.channel == 1 && (20..=72).contains(&h.value),
        8 => h.channel == 1 && h.value <= 1,
        9 if h.channel == 1 && word(frame, 12) == 0 => {
            let len = word(frame, 8) as usize;
            let packet = &frame[16..16 + len];
            frame[16 + len..].iter().all(|&b| b == 0) && (core_query(packet) || tone::allows_playback(packet))
        }
        _ => false,
    }
}

/// The muted fixture uses the existing 6T peak limit on both models.
pub fn allows_pcm(bytes: &[u8]) -> bool {
    bytes.len() % 4 == 0
        && bytes
            .chunks_exact(2)
            .all(|sample| i16::from_le_bytes([sample[0], sample[1]]).unsigned_abs() <= tone::PEAK_TFA9894 as u16)
}

fn core_query(bytes: &[u8]) -> bool {
    q6core::Query::new(adsp_apr::TOKEN, 0)
        .and_then(|mut query| query.take_request(0))
        .is_ok_and(|packet| packet == bytes)
}

fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{vec, vec::Vec};

    fn data(packet: &[u8]) -> Vec<u8> {
        let mut frame = Header { command: 9, channel: 1, value: 12 }.encode();
        frame.extend_from_slice(&(packet.len() as u32).to_le_bytes());
        frame.extend_from_slice(&0u32.to_le_bytes());
        frame.extend_from_slice(packet);
        frame.resize(frame.len().next_multiple_of(8), 0);
        frame
    }

    #[test]
    fn pcm_retains_the_safe_peak_ceiling() {
        let stereo = |a: i16, b: i16| [a.to_le_bytes(), b.to_le_bytes()].concat();
        assert!(allows_pcm(&stereo(tone::PEAK_TFA9894, -tone::PEAK_TFA9894)));
        assert!(!allows_pcm(&stereo(0, tone::PEAK_TFA9894 + 1)));
        assert!(!allows_pcm(&stereo(i16::MIN, 0)));
        assert!(!allows_pcm(&[0, 0, 0]));
    }

    #[test]
    fn rejects_other_channels_fragments_and_capture() {
        let mut query = q6core::Query::new(adsp_apr::TOKEN, 0).unwrap();
        let packet = query.take_request(0).unwrap();
        let frame = data(&packet);
        assert!(allows(&frame));
        for (offset, value) in [(0, 12), (2, 2), (8, 255), (12, 1), (16 + 4, 7), (16 + 16, 0x0f), (39, 1)] {
            let mut modified = frame.clone();
            modified[offset] = value;
            assert!(!allows(&modified), "unexpected byte {offset}");
        }

        let mut open = Header { command: 2, channel: 1, value: 14 }.encode();
        open.extend_from_slice(b"apr_audio_svc\0\0\0");
        assert!(allows(&open));
        open[8..].copy_from_slice(b"fastrpcglink-app");
        assert!(!allows(&open));
        assert!(!allows(&vec![0; 7]));
    }

    #[test]
    fn only_the_fixed_playback_dai_and_dma_aperture_pass() {
        let mut sequence = tone::Tone::muted(0x100).unwrap();
        let tone::Action::Send(clock) = sequence.next(0).unwrap().unwrap() else { panic!() };
        let frame = data(clock.bytes());
        assert!(allows(&frame));
        for field in [36, 48, 52, 56, 64] {
            let mut modified = frame.clone();
            modified[16 + field] ^= 0x10;
            assert!(!allows(&modified), "unexpected clock field {field}");
        }

        // Exact ASM map command as emitted by the owner. Changes to IOVA,
        // SID nibble, length and pointer policy are all refused.
        let map = [
            0x50, 0x02, 40, 0, 7, 5, 0, 0, 7, 4, 0, 0, 0x03, 0x01, 0, 0, 0x92, 0x0d, 1, 0, 3, 0, 1, 0, 0, 0, 0, 0, 0,
            0, 0, 0x10, 1, 0, 0, 0, 0, 0xb0, 0x0e, 0,
        ];
        let frame = data(&map);
        assert!(allows(&frame));
        for field in [20, 22, 24, 28, 32, 36] {
            let mut modified = frame.clone();
            modified[16 + field] ^= 1;
            assert!(!allows(&modified), "unexpected map field {field}");
        }
    }
}
