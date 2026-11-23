// SPDX-License-Identifier: GPL-2.0-only
//! Stage C only. Reduce exactly one 20 ms bottom-mic test period to three
//! numbers. Silence is -96 dBFS (display floor). No samples in the result.
use crate::{Error, Result};
#[derive(Debug, Eq, PartialEq)]
pub struct Level {
    pub peak_dbfs: i8,
    pub rms_dbfs: i8,
    /// RMS after removing the block mean. A low, nearly constant ADC code is not speech.
    pub ac_rms_dbfs: i8,
    pub tone_1khz: bool,
}
// sin(2*pi*n/48), n=0..12, rounded to Q15. 20 whole cycles per period.
const QUARTER: [i32; 13] = [0, 4277, 8481, 12539, 16383, 19947, 23170, 25996, 28377, 30273, 31650, 32487, 32767];
fn sin(n: usize) -> i64 {
    i64::from(match n % 48 {
        x @ 0..=12 => QUARTER[x],
        x @ 13..=24 => QUARTER[24 - x],
        x @ 25..=36 => -QUARTER[x - 24],
        x => -QUARTER[48 - x],
    })
}
fn db(power: u64, scale: u64) -> i8 {
    // Each iteration drops the threshold by 1 dB (10^-0.1), starting
    // halfway to -1 dB to round to the nearest whole dB. Q48 power ratio.
    let ratio = ((power as u128) << 48) / u128::from(scale);
    let mut threshold = 250864837054546u128;
    let mut d = 0;
    while d > -96 && ratio < threshold {
        threshold = (threshold * 794_328 + 500_000) / 1_000_000;
        d -= 1;
    }
    d
}
fn erase(b: &mut [u8]) {
    for v in b {
        // SAFETY: exclusive valid byte, retained even before deallocation.
        unsafe { core::ptr::write_volatile(v, 0) }
    }
}
pub fn block(bytes: &mut [u8]) -> Result<Level> {
    if bytes.len() != 1920 {
        erase(bytes);
        return Err(Error::Invalid);
    }
    let (mut e, mut peak, mut i, mut q) = (0u64, 0u32, 0i64, 0i64);
    let mut sum = 0i64;
    for (t, b) in bytes.chunks_exact(2).enumerate() {
        let x = i64::from(i16::from_le_bytes([b[0], b[1]]));
        sum += x;
        e += (x * x) as u64;
        peak = peak.max(x.unsigned_abs() as u32);
        i += x * sin(t);
        q += x * sin(t + 12);
    }
    erase(bytes);
    // At least half the energy in this bin, and above -60 dBFS RMS. Widen
    // before the square; an unclipped full-scale coherent tone exceeds i64.
    let bin = i128::from(i).pow(2) + i128::from(q).pow(2);
    Ok(Level {
        peak_dbfs: db(u64::from(peak).pow(2), 1 << 30),
        rms_dbfs: db(e, 960 << 30),
        ac_rms_dbfs: db(960 * e - (sum * sum) as u64, 960u64.pow(2) << 30),
        tone_1khz: e >= (960u64 << 30) / 1_000_000 && 4 * bin >= i128::from(e) * 960 * 32767 * 32767,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;
    #[test]
    fn level_and_1khz_selectivity() {
        for (freq, found) in [(1, true), (2, false), (3, false)] {
            let mut b: Vec<_> = (0..960).flat_map(|t| ((sin(t * freq) / 4) as i16).to_le_bytes()).collect();
            assert_eq!(block(&mut b), Ok(Level { peak_dbfs: -12, rms_dbfs: -15, ac_rms_dbfs: -15, tone_1khz: found }));
            assert!(b.iter().all(|x| *x == 0));
        }
    }
    #[test]
    fn silence_full_negative_and_bad_block_wiped() {
        let mut b = [0; 1920];
        assert_eq!(block(&mut b).unwrap().rms_dbfs, -96);
        for x in b.chunks_exact_mut(2) {
            x.copy_from_slice(&i16::MIN.to_le_bytes())
        }
        assert_eq!(block(&mut b), Ok(Level { peak_dbfs: 0, rms_dbfs: 0, ac_rms_dbfs: -96, tone_1khz: false }));
        let mut b = [0xff; 17];
        assert_eq!(block(&mut b), Err(Error::Invalid));
        assert_eq!(b, [0; 17]);
    }
}
