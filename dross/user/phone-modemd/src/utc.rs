//! The boot's UTC, for the modem: injected once each location session runs,
//! so the receiver can use what it already holds (its almanac, the last
//! position the modem stored) instead of finding the time from the satellites.
//!
//! Only a UTC the loader wrote counts: phone/run.py puts the host's clock in
//! /chosen dross,boot-epoch just before `fastboot boot`, and the kernel then
//! reports `boot-utc-from loader`. Otherwise boot-epoch is the bundle's
//! packaging time, which can be hours old, and nothing is injected.

/// The bound on the injected time's error: whole seconds, plus the
/// fastboot transfer and ABL's load between the host reading its clock and the
/// kernel starting its own. The time is late by that much, never early.
pub const UNCERTAINTY_MS: u32 = 15_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BootUtc {
    epoch_ms: u64,
}

impl BootUtc {
    /// From the bootstrap's `utc-epoch` (boot-epoch) and `utc-from` (boot-utc-from) values.
    pub fn from_values(epoch: Option<&str>, from: Option<&str>) -> Option<Self> {
        if from != Some("loader") {
            return None;
        }
        let seconds: u64 = epoch?.trim().parse().ok().filter(|s| *s > 0)?;
        Some(Self { epoch_ms: seconds.checked_mul(1000)? })
    }
    /// UTC in ms for the boot clock `clock_ns`.
    pub fn at(&self, clock_ns: u64) -> u64 {
        self.epoch_ms + clock_ns / 1_000_000
    }
    /// How far the boot UTC was behind the modem's own UTC for a fix stamped
    /// `fix_utc_ms` and received at `clock_ns` (negative: ahead).
    pub fn behind_ms(&self, fix_utc_ms: u64, clock_ns: u64) -> i64 {
        fix_utc_ms as i64 - self.at(clock_ns) as i64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_loader_utc_counts() {
        assert_eq!(BootUtc::from_values(Some("1794557086"), Some("bundle")), None);
        assert_eq!(BootUtc::from_values(Some("1794557086"), None), None);
        assert_eq!(BootUtc::from_values(Some("0"), Some("loader")), None);
        assert_eq!(BootUtc::from_values(Some("soon"), Some("loader")), None);
        assert_eq!(BootUtc::from_values(None, Some("loader")), None);
        assert!(BootUtc::from_values(Some("1794557086"), Some("loader")).is_some());
    }

    #[test]
    fn utc_follows_the_boot_clock_and_the_offset_is_signed() {
        let utc = BootUtc::from_values(Some("1794557086"), Some("loader")).unwrap();
        assert_eq!(utc.at(42_500_000_000), 1_794_557_128_500);
        assert_eq!(utc.behind_ms(1_794_557_132_000, 42_500_000_000), 3_500);
        assert_eq!(utc.behind_ms(1_794_557_128_000, 42_500_000_000), -500);
    }
}
