// SPDX-License-Identifier: GPL-2.0-or-later
//! Levels and a coarse spectrum of captured audio. The samples are consumed
//! here and never kept: a capture test reports these numbers, not sound.
use crate::audio::{CHANNELS, RATE};

/// Octave centres, each a whole number of bins of a `BLOCK`-frame transform.
pub const BANDS: [u32; 9] = [60, 120, 250, 500, 1000, 2000, 4000, 8000, 16000];
/// 100 ms: 10 Hz bins.
pub const BLOCK: usize = RATE as usize / 10;

/// cos(x) for 0 <= x <= pi.
fn cos(x: f64) -> f64 {
    let (x2, mut term, mut sum) = (x * x, 1.0, 1.0);
    for n in 1..14 {
        term *= -x2 / ((2 * n - 1) * (2 * n)) as f64;
        sum += term;
    }
    sum
}

/// 10 log10(x); -200 for zero and below.
pub fn decibels(x: f64) -> f64 {
    if !(x > 0.0) || !x.is_finite() {
        return -200.0;
    }
    let bits = x.to_bits();
    let (mut exponent, mut mantissa) = (((bits >> 52) & 0x7ff) as i64 - 1023, bits & ((1 << 52) - 1));
    if exponent == -1023 {
        // Subnormal: below any level a 32-bit sample reaches.
        return -200.0;
    }
    mantissa |= 1023 << 52;
    let mut m = f64::from_bits(mantissa);
    if m > 1.414_213_562_373_095_1 {
        m /= 2.0;
        exponent += 1;
    }
    let z = (m - 1.0) / (m + 1.0);
    let z2 = z * z;
    let ln = 2.0 * z * (1.0 + z2 * (1.0 / 3.0 + z2 * (1.0 / 5.0 + z2 * (1.0 / 7.0 + z2 * (1.0 / 9.0 + z2 / 11.0)))));
    (exponent as f64 * core::f64::consts::LN_2 + ln) * (10.0 / core::f64::consts::LN_10)
}

#[derive(Clone, Copy, Default)]
struct Goertzel {
    coefficient: f64,
    s1: f64,
    s2: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Channel {
    /// Mean, as a fraction of full scale.
    pub mean: f64,
    /// RMS and peak in dB relative to full scale (a full-scale sine reads -3.0 RMS).
    pub rms_db: f64,
    pub peak_db: f64,
    /// Each band's level in dB relative to a full-scale sine at its centre.
    pub bands_db: [f64; BANDS.len()],
}

pub struct Meter {
    frames: u64,
    blocks: u64,
    in_block: usize,
    /// Samples that are not finite or lie outside -8..8: not plausible `f32` audio.
    pub implausible: u64,
    /// Exact zeros: a stream of them means nothing was captured.
    pub zeros: u64,
    sum: [f64; CHANNELS],
    squares: [f64; CHANNELS],
    peak: [f64; CHANNELS],
    filters: [[Goertzel; BANDS.len()]; CHANNELS],
    power: [[f64; BANDS.len()]; CHANNELS],
}
impl Default for Meter {
    fn default() -> Self {
        Self::new()
    }
}
impl Meter {
    pub fn new() -> Self {
        let mut filters = [[Goertzel::default(); BANDS.len()]; CHANNELS];
        for channel in &mut filters {
            for (filter, hz) in channel.iter_mut().zip(BANDS) {
                filter.coefficient = 2.0 * cos(2.0 * core::f64::consts::PI * hz as f64 / RATE as f64);
            }
        }
        Self {
            frames: 0,
            blocks: 0,
            in_block: 0,
            implausible: 0,
            zeros: 0,
            sum: [0.0; CHANNELS],
            squares: [0.0; CHANNELS],
            peak: [0.0; CHANNELS],
            filters,
            power: [[0.0; BANDS.len()]; CHANNELS],
        }
    }
    pub fn frames(&self) -> u64 {
        self.frames
    }
    /// Whole interleaved frames of little-endian `f32`.
    pub fn add(&mut self, bytes: &[u8]) {
        self.interleaved(bytes, 4, |sample: &[u8]| f32::from_le_bytes(sample.try_into().unwrap()));
    }
    /// Whole interleaved frames of little-endian S16, as the capture service delivers them.
    pub fn add_s16(&mut self, bytes: &[u8]) {
        self.interleaved(bytes, 2, |sample: &[u8]| i16::from_le_bytes(sample.try_into().unwrap()) as f32 / 32768.0);
    }
    fn interleaved(&mut self, bytes: &[u8], width: usize, decode: impl Fn(&[u8]) -> f32) {
        for frame in bytes.chunks_exact(CHANNELS * width) {
            for (c, sample) in frame.chunks_exact(width).enumerate() {
                let raw = decode(sample);
                let mut x = raw as f64;
                if !raw.is_finite() || !(-8.0..=8.0).contains(&raw) {
                    self.implausible += 1;
                    x = 0.0;
                }
                self.zeros += (raw == 0.0) as u64;
                self.sum[c] += x;
                self.squares[c] += x * x;
                self.peak[c] = self.peak[c].max(x.abs());
                for filter in &mut self.filters[c] {
                    let s0 = x + filter.coefficient * filter.s1 - filter.s2;
                    filter.s2 = filter.s1;
                    filter.s1 = s0;
                }
            }
            self.frames += 1;
            self.in_block += 1;
            if self.in_block == BLOCK {
                self.in_block = 0;
                self.blocks += 1;
                for c in 0..CHANNELS {
                    for (filter, power) in self.filters[c].iter_mut().zip(&mut self.power[c]) {
                        *power += filter.s1 * filter.s1 + filter.s2 * filter.s2 - filter.coefficient * filter.s1 * filter.s2;
                        (filter.s1, filter.s2) = (0.0, 0.0);
                    }
                }
            }
        }
    }
    pub fn channel(&self, c: usize) -> Channel {
        let n = self.frames.max(1) as f64;
        let mut bands_db = [-200.0; BANDS.len()];
        if self.blocks > 0 {
            for (db, power) in bands_db.iter_mut().zip(self.power[c]) {
                // A sine of amplitude A gives |X| = A N/2 at its bin.
                *db = decibels(4.0 * power / self.blocks as f64 / (BLOCK * BLOCK) as f64);
            }
        }
        Channel {
            mean: self.sum[c] / n,
            rms_db: decibels(self.squares[c] / n),
            peak_db: decibels(self.peak[c] * self.peak[c]),
            bands_db,
        }
    }
}
