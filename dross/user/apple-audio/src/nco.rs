// SPDX-License-Identifier: GPL-2.0-only
//! Passive J413 NCO rate images, from Linux6ba0637d clk-apple-nco.c.
//! No enable, register access, power control or sample-clock proof is provided.
//! J413's board description supplies the fixed900MHz reference. Its actual
//! presence/rate and safe ownership must be established by the future owner.

pub const REFERENCE_HZ: u32 = 900_000_000;
const ACC_INIT: u32 = 1 << 31;
const DIV_MASK: u32 = 0x1fff;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    ZeroRate,
    DivisorRange,
    UnknownDivisorBits,
    Accumulator,
}

const fn divisor_table() -> [u16; 2048] {
    let mut table = [0; 2048];
    let mut state = 0x7ff;
    let mut i = 2047;
    while i > 0 {
        state = if state & 1 != 0 {
            (state >> 1) ^ (0xa01 >> 1)
        } else {
            state >> 1
        };
        table[i] = state as u16;
        i -= 1;
    }
    table
}
static DIVISORS: [u16; 2048] = divisor_table();

/// Four rate words at offsets4,8,12,16. CTRL/enable is deliberately absent.
/// Linux disables the channel under a lock before writing these words and
/// restores its previous enable state afterward. This value grants no such
/// authority and is not a safe live-clock update sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Image {
    div: u32,
    inc1: u32,
    inc2: u32,
    accinit: u32,
}
impl Image {
    pub fn for_j413_rate(rate_hz: u32) -> Result<Self, Error> {
        if rate_hz == 0 {
            return Err(Error::ZeroRate);
        }
        let doubled_reference = 2 * REFERENCE_HZ;
        let divisor = doubled_reference / rate_hz;
        let coarse = divisor / 4;
        if !(2..2050).contains(&coarse) {
            return Err(Error::DivisorRange);
        }
        let inc1 = doubled_reference % rate_hz;
        Ok(Self {
            div: (u32::from(DIVISORS[(coarse - 2) as usize]) << 2) | (divisor % 4),
            inc1,
            // The negative increment is a source-defined u32 bit pattern.
            inc2: inc1.wrapping_sub(rate_hz),
            accinit: ACC_INIT,
        })
    }
    pub const fn words(self) -> [u32; 4] {
        [self.div, self.inc1, self.inc2, self.accinit]
    }
}

/// Exact rational frequency described by admitted rate-register bits, using
/// the board's nominal reference. This does not measure a running clock or
/// establish its phase, startup time, stability or a monotonic capture epoch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rate {
    numerator: u64,
    denominator: u64,
}
impl Rate {
    pub const fn ratio(self) -> (u64, u64) {
        (self.numerator, self.denominator)
    }
    /// Same integer truncation as the pinned Linux recalc_rate function.
    pub const fn floor_hz(self) -> u64 {
        self.numerator / self.denominator
    }
    pub const fn exact_hz(self) -> Option<u64> {
        if self.numerator % self.denominator == 0 {
            Some(self.floor_hz())
        } else {
            None
        }
    }
}

/// Decode DIV/INC1/INC2, not CTRL or ACCINIT. Unlike Linux's masked extraction,
/// reserved DIV bits are refused so an unfamiliar image is not silently adopted.
/// All admitted arithmetic fits u64:2*900MHz*u32::MAX <2^63.
pub fn readback_j413(div: u32, inc1: u32, inc2: u32) -> Result<Rate, Error> {
    if div & !DIV_MASK != 0 {
        return Err(Error::UnknownDivisorBits);
    }
    if inc1 >= 1 << 31 || inc2 < 1 << 31 {
        return Err(Error::Accumulator);
    }
    let encoded = (div >> 2) as u16;
    // The source LFSR spans all nonzero11-bit states; zero has its own entry.
    let coarse = DIVISORS
        .iter()
        .position(|&value| value == encoded)
        .ok_or(Error::DivisorRange)? as u64
        + 2;
    let divisor = 4 * coarse + u64::from(div & 3);
    let incbase = u64::from(inc1.wrapping_sub(inc2));
    Ok(Rate {
        numerator: u64::from(REFERENCE_HZ) * 2 * incbase,
        denominator: divisor * incbase + u64::from(inc1),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lfsr_has_all2048_unique_states_including_special_zero() {
        let mut seen = [false; 2048];
        for &state in &DIVISORS {
            assert!(!seen[state as usize]);
            seen[state as usize] = true;
        }
        assert!(seen.into_iter().all(|value| value));
        assert_eq!(DIVISORS[0], 0);
    }
    #[test]
    fn j413_audio_rates_roundtrip_exactly_without_enable_or_phase_claim() {
        for hz in [
            219_513,
            900_000,
            3_072_000,
            12_288_000,
            24_576_000,
            225_000_000,
        ] {
            let [div, inc1, inc2, acc] = Image::for_j413_rate(hz).unwrap().words();
            assert_eq!(acc, 0x8000_0000);
            let rate = readback_j413(div, inc1, inc2).unwrap();
            assert_eq!(rate.floor_hz(), u64::from(hz));
            assert_eq!(rate.exact_hz(), Some(u64::from(hz)));
        }
    }
    #[test]
    fn zero_and_both_divisor_boundaries_refuse_unrepresentable_rates() {
        assert_eq!(Image::for_j413_rate(0), Err(Error::ZeroRate));
        for hz in [1, 219_512, 225_000_001, u32::MAX] {
            assert_eq!(Image::for_j413_rate(hz), Err(Error::DivisorRange));
        }
    }
    #[test]
    fn readback_refuses_reserved_bits_and_unsupported_accumulator_signs() {
        for (div, inc1, inc2, error) in [
            (1 << 13, 0, u32::MAX, Error::UnknownDivisorBits),
            (u32::MAX, 0, u32::MAX, Error::UnknownDivisorBits),
            (0, 0x8000_0000, u32::MAX, Error::Accumulator),
            (0, 0, 0, Error::Accumulator),
            (0, 1, 0x7fff_ffff, Error::Accumulator),
        ] {
            assert_eq!(readback_j413(div, inc1, inc2), Err(error));
        }
    }
    #[test]
    fn nonintegral_readback_keeps_the_fraction_instead_of_claiming_exact_rate() {
        let rate = readback_j413(0, 1, u32::MAX).unwrap();
        assert_eq!(rate.ratio(), (3_600_000_000, 17));
        assert_eq!(rate.floor_hz(), 211_764_705);
        assert_eq!(rate.exact_hz(), None);
    }
}
