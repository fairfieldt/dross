// SPDX-License-Identifier: GPL-2.0-or-later
use super::*;
use afk::Ring;

#[test]
fn bootargs_patch_rewrites_only_the_named_keys() {
    let mut blob = Vec::new();
    for (key, value) in [(b"EC0p", &[0xaau8; 8][..]), (b"gila", &[1, 2][..]), (b"alig", &[0x40, 0, 0, 0][..])] {
        blob.extend_from_slice(&fourcc(key).to_le_bytes());
        blob.extend_from_slice(&(value.len() as u32).to_le_bytes());
        blob.extend_from_slice(value);
    }
    assert_eq!(&blob[..4], b"p0CE");
    assert_eq!(bootargs::patch(&mut blob, &bootargs::T8112), Ok(2));
    assert_eq!(&blob[8..16], &0x02_0000u64.to_le_bytes());
    assert_eq!(&blob[24..26], &[1, 2]);
    assert_eq!(&blob[34..38], &128u32.to_le_bytes());
    assert_eq!(bootargs::keys(&blob), [(*b"EC0p", 8), (*b"gila", 2), (*b"alig", 4)]);
    blob.truncate(blob.len() - 1);
    assert_eq!(bootargs::patch(&mut blob, &bootargs::T8112), Err(Error::Format));
}

/// A buffer holding one ring at 0x40: 0x40-byte blocks and 0x200 bytes of data.
fn ring(memory: &mut [u8]) -> (Shared, Ring) {
    memory[0x40..0x44].copy_from_slice(&0x200u32.to_le_bytes());
    // SAFETY: the test's own buffer.
    let shared = unsafe { Shared::new(memory.as_mut_ptr(), memory.len()) };
    let ring = Ring::parse(&shared, (0x8b << 48) | (1 << 32) | ((0x2c0 / 0x40) << 16)).unwrap();
    (shared, ring)
}

#[test]
fn ring_round_trips_entries_across_the_wrap() {
    let mut memory = vec![0u8; 0x400];
    let (shared, ring) = ring(&mut memory);
    let mut sent = Vec::new();
    for i in 0..40u32 {
        let data = vec![i as u8; 30 + (i as usize * 7) % 60];
        let word = ring.send(&shared, 7, 0, &[0xee; 8], &data).unwrap();
        assert_eq!(afk::opcode(word), afk::OP_SEND);
        sent.push(data);
        if i % 3 == 2 {
            let got = ring.receive(&shared, 16).unwrap();
            assert_eq!(got.len(), 3);
            for ((channel, kind, payload), data) in got.iter().zip(sent.drain(..)) {
                assert_eq!((*channel, *kind), (7, 0));
                assert_eq!(&payload[..8], &[0xee; 8]);
                assert_eq!(&payload[8..], &data[..]);
            }
        }
    }
}

#[test]
fn ring_refuses_overflow_bad_magic_and_wild_pointers() {
    let mut memory = vec![0u8; 0x400];
    let (shared, ring) = ring(&mut memory);
    let mut queued = 0;
    while ring.send(&shared, 1, 0, &[], &[0; 100]).is_ok() {
        queued += 1;
        assert!(queued < 8);
    }
    assert_eq!(ring.send(&shared, 1, 0, &[], &[0; 100]), Err(Error::Full));
    assert_eq!(ring.receive(&shared, 16).unwrap().len(), queued);
    assert_eq!(ring.send(&shared, 1, 0, &[], &[0; 0x1f1]), Err(Error::Bounds));
    // A corrupt entry, then a write pointer outside the ring.
    ring.send(&shared, 1, 0, &[], &[0; 8]).unwrap();
    let read = shared.read32(0x80).unwrap() as usize;
    shared.write32(0x100 + read, 0).unwrap();
    assert_eq!(ring.receive(&shared, 16), Err(Error::Magic));
    shared.write32(0xc0, 0x200).unwrap();
    assert_eq!(ring.receive(&shared, 16), Err(Error::Bounds));
    // A handed-over layout is checked against the buffer again.
    assert_eq!(Ring::from_words(&shared, ring.words()), Ok(ring));
    assert!(Ring::from_words(&shared, [0x40, 0x40, 0x400]).is_err());
    assert!(Ring::from_words(&shared, [0x40, 0x30, 0x200]).is_err());
    assert!(Ring::from_words(&shared, [u64::MAX, 0x40, 0x200]).is_err());
    // A ring that claims more than its buffer.
    assert!(Ring::parse(&shared, (0x8b << 48) | (1 << 32) | (0x100 << 16)).is_err());
}

#[test]
fn epic_headers_and_announcements_follow_the_asahi_layout() {
    let header = epic::notify(0x1234, 3, epic::SUBTYPE_WRAPPED_CALL, 48);
    assert_eq!(header[0], 2);
    assert_eq!(&header[1..3], &[0x34, 0x12]);
    assert_eq!(&header[16..26], &[48, 0, 0, 0, 2, 0x10, 0x20, 0, 3, 0]);
    let mut reply = header.to_vec();
    reply[21] = epic::CATEGORY_REPLY;
    reply[22..24].copy_from_slice(&epic::SUBTYPE_RETCODE_PAYLOAD.to_le_bytes());
    reply.extend_from_slice(&[5, 0, 0, 0, 9]);
    let message = epic::parse(&reply).unwrap();
    assert_eq!((message.category, message.subtype, message.tag), (0x20, 0xa0, 3));
    assert_eq!(epic::retcode(message.data), Ok(5));
    let mut announce = [0u8; 44];
    announce[..9].copy_from_slice(b"aop-audio");
    announce[32] = 0x11;
    assert_eq!(epic::announce(&announce), Ok(("aop-audio", 0x11)));
    assert!(epic::parse(&reply[..39]).is_err());
}

#[test]
fn audio_calls_match_the_asahi_structures() {
    let attach = audio::attach(audio::HPAI);
    assert_eq!(attach.len(), 48);
    assert_eq!(&attach[4..12], &[0xff, 0xff, 0xff, 0xff, 2, 0, 0, 0xc3]);
    assert_eq!(&attach[32..44], &[0x2c, 0, 0, 0, 0, 0, 0, 0, b'i', b'a', b'p', b'h']);
    let channels = audio::channel_config();
    assert_eq!(channels.len(), 52 + 16);
    assert_eq!(&channels[32..36], &(16u32 + 0x30).to_le_bytes());
    assert_eq!(&channels[40..52], &[b'i', b'a', b'p', b'l', 45, 1, 0, 0, 16, 0, 0, 0]);
    let decimator = audio::decimator_config();
    assert_eq!(decimator.len(), 52 + 496);
    assert_eq!(&decimator[52..68], &[15, 0, 0, 0, 15, 5, 2, 0, 0x47, 0x2c, 0x54, 0, 120, 0, 0, 0]);
    assert_eq!(&decimator[68..72], &[0x88, 0x03, 0, 0]);
    assert_eq!(&decimator[68 + 396..68 + 404], &[0x82, 0xcf, 0xfb, 0x06, 0, 0, 0, 0]);
    let pdm = audio::pdm_config();
    assert_eq!(pdm.len(), 52 + 632);
    assert_eq!(&pdm[52..60], &[2, 0, 0, 0, b' ', b'l', b'l', b'p']);
    assert_eq!(&pdm[60..64], &2_400_000u32.to_le_bytes());
    assert_eq!(&pdm[76..80], &256u32.to_le_bytes());
    assert_eq!(&pdm[52 + 34..52 + 38], &15u32.to_le_bytes());
    assert_eq!(&pdm[52 + 530..52 + 538], &[1, 0, 0, 0, 20, 0, 0, 0]);
    assert_eq!(&pdm[52 + 554..52 + 562], &[1, 0, 0, 0, 50, 0, 0, 0]);
    let power = audio::power(4, audio::ON, 1);
    assert_eq!(power.len(), 52 + 48);
    assert_eq!(&power[44..48], &202u32.to_le_bytes());
    assert_eq!(&power[52..60], &[b'i', b'a', b'p', b'h', 4, 0, 0, 0]);
    assert_eq!(&power[72..80], &[b'd', b'r', b'w', b'p', 1, 0, 0, 0]);
}

#[test]
fn admac_channel_one_registers_follow_linux() {
    assert_eq!(admac::chan(admac::CHANNEL), 0x8200);
    assert_eq!(admac::desc_write(admac::CHANNEL), 0x14000);
    assert_eq!(admac::report_read(admac::CHANNEL), 0x14100);
    assert_eq!(admac::start_bit(admac::CHANNEL), 1);
    assert_eq!(admac::INTSTATUS, 0x18);
}

#[test]
fn meter_reads_a_sine_at_its_level_and_band() {
    assert!((level::decibels(0.5) + 3.0103).abs() < 1e-4);
    assert!((level::decibels(1e-9) + 90.0).abs() < 1e-4);
    assert_eq!(level::decibels(0.0), -200.0);
    let mut meter = level::Meter::new();
    let mut bytes = Vec::new();
    for n in 0..48_000 {
        let t = n as f64 / 48_000.0;
        // Channel 0: 1 kHz at -20 dBFS; channel 1: silence with an offset; channel 2: not audio.
        let tone = 0.1 * (2.0 * std::f64::consts::PI * 1000.0 * t).sin();
        bytes.extend_from_slice(&(tone as f32).to_le_bytes());
        bytes.extend_from_slice(&0.25f32.to_le_bytes());
        bytes.extend_from_slice(&f32::NAN.to_le_bytes());
    }
    for chunk in bytes.chunks(12 * 1000) {
        meter.add(chunk);
    }
    assert_eq!(meter.frames(), 48_000);
    assert_eq!((meter.implausible, meter.zeros), (48_000, 1));
    let tone = meter.channel(0);
    assert!((tone.rms_db + 23.01).abs() < 0.05, "{tone:?}");
    assert!((tone.peak_db + 20.0).abs() < 0.05);
    assert!((tone.bands_db[4] + 20.0).abs() < 0.05);
    assert!(tone.bands_db[3] < -100.0 && tone.bands_db[5] < -100.0);
    let offset = meter.channel(1);
    assert!((offset.mean - 0.25).abs() < 1e-9 && (offset.rms_db + 12.04).abs() < 0.01);
    assert_eq!(meter.channel(2).rms_db, -200.0);
}
