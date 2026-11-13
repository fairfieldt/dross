// SPDX-License-Identifier: GPL-2.0-only OR MIT
//! The `aop-audio` service's wrapped calls, byte for byte as Asahi Linux's
//! sound/soc/apple/aop_audio.rs sends them. Copyright The Asahi Linux Contributors.
use crate::{coefficients::TAPS, fourcc};
use alloc::vec::Vec;

const ATTACH_DEVICE: u32 = 0xc300_0002;
const SET_PROPERTY: u32 = 0xc300_0005;
/// The PDM front end, the microphones' capture device and the low-power (voice trigger) one.
pub const PDM0: u32 = fourcc(b"pdm0");
pub const HPAI: u32 = fourcc(b"hpai");
pub const LPAI: u32 = fourcc(b"lpai");
/// The capture device's power states: asleep, ADMAC powered, and capturing.
/// Up goes OFF, IDLE, ON; down goes ON, IDLE, OFF.
pub const OFF: u32 = fourcc(b"idle");
pub const IDLE: u32 = fourcc(b"pw1 ");
pub const ON: u32 = fourcc(b"pwrd");

pub const RATE: u32 = 48_000;
pub const CHANNELS: usize = 3;
/// One sample: a little-endian `f32`.
pub const SAMPLE_BYTES: usize = 4;
pub const FRAME_BYTES: usize = CHANNELS * SAMPLE_BYTES;

fn put(out: &mut Vec<u8>, word: u32) {
    out.extend_from_slice(&word.to_le_bytes());
}

pub fn attach(device: u32) -> Vec<u8> {
    let mut m = Vec::with_capacity(48);
    put(&mut m, 0);
    put(&mut m, 0xffff_ffff);
    put(&mut m, ATTACH_DEVICE);
    m.extend_from_slice(&[0; 20]);
    m.extend_from_slice(&0x2cu64.to_le_bytes());
    put(&mut m, device);
    put(&mut m, 0);
    m
}

fn set_property(device: u32, modifier: u32, data: &[u8]) -> Vec<u8> {
    let mut m = Vec::with_capacity(52 + data.len());
    put(&mut m, 0);
    put(&mut m, 0xffff_ffff);
    put(&mut m, SET_PROPERTY);
    m.extend_from_slice(&[0; 20]);
    put(&mut m, data.len() as u32 + 0x30);
    put(&mut m, 0);
    put(&mut m, device);
    put(&mut m, modifier);
    put(&mut m, data.len() as u32);
    m.extend_from_slice(data);
    m
}

/// All three microphones enabled; the second is the voice-trigger channel (unused here).
pub fn channel_config() -> Vec<u8> {
    let mut data = Vec::new();
    for word in [7, 7, 1, 7] {
        put(&mut data, word);
    }
    set_property(LPAI, 301, &data)
}

/// 2.4 MHz PDM decimated by 15, 5 and 2 to 48 kHz.
fn decimator() -> Vec<u8> {
    let mut d = Vec::with_capacity(496);
    put(&mut d, 15);
    d.extend_from_slice(&[15, 5, 2, 0]);
    put(&mut d, 0x54_2c47);
    put(&mut d, 120);
    for tap in TAPS {
        d.extend_from_slice(&tap.to_le_bytes());
    }
    d.resize(496, 0);
    d
}

pub fn decimator_config() -> Vec<u8> {
    set_property(PDM0, 210, &decimator())
}

pub fn pdm_config() -> Vec<u8> {
    let mut d = Vec::with_capacity(632);
    // Bytes per sample, clock source, PDM and PDM-controller frequency, slow and fast clock, polarity.
    for word in [2, fourcc(b"pll "), 2_400_000, 24_000_000, 24_000_000, 24_000_000, 256] {
        put(&mut d, word);
    }
    d.push(0);
    put(&mut d, 0);
    d.push(0);
    d.extend_from_slice(&decimator());
    // Turn-on time: valid, 20 ms.
    put(&mut d, 1);
    put(&mut d, 20);
    d.extend_from_slice(&[0; 16]);
    // Settle time: valid, 50 ms.
    put(&mut d, 1);
    put(&mut d, 50);
    d.resize(632, 0);
    set_property(PDM0, 200, &d)
}

/// `cookie` counts power requests from 1. `flag` is 0 for the OFF/IDLE edge and 1 for the IDLE/ON edge.
pub fn power(cookie: u32, state: u32, flag: u32) -> Vec<u8> {
    let mut d = Vec::with_capacity(48);
    put(&mut d, HPAI);
    put(&mut d, cookie);
    d.extend_from_slice(&[0; 12]);
    put(&mut d, state);
    put(&mut d, flag);
    d.resize(48, 0);
    set_property(HPAI, 202, &d)
}
