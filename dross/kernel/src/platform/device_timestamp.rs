//! Fixed M2 physical-counter conversion, independent of the scheduler clock.
use dross_abi::Error;

pub(crate) const M2_COUNTER_HZ: u64 = 24_000_000;

/// Aurora fc0a0695 asahi/file.rs GET_TIME reads CNTPCT_EL0; hw/t8112.rs
/// specifies 24 MHz and the user timestamp ABI is nanoseconds. The u64 input
/// times 1e9 fits u128; the result must still fit the syscall's u64 value.
pub(crate) fn m2_physical_ns(raw: u64, frequency: u64) -> Result<u64, Error> {
    if frequency != M2_COUNTER_HZ {
        return Err(Error::NotSupported);
    }
    let ns = u128::from(raw) * 1_000_000_000 / u128::from(M2_COUNTER_HZ);
    u64::try_from(ns).map_err(|_| Error::OutOfRange)
}

#[cfg(any(test, feature = "audit-test"))]
pub(crate) fn audit_math() {
    // Fractional ticks round down, including across a whole-second boundary.
    for (raw, ns) in [(0, 0), (1, 41), (2, 83), (3, 125),
        (23_999_999, 999_999_958), (24_000_000, 1_000_000_000),
        (24_000_001, 1_000_000_041)] {
        assert_eq!(m2_physical_ns(raw, M2_COUNTER_HZ), Ok(ns));
    }
    for hz in [0, 1, 23_999_999, 24_000_001, 1_000_000_000, u64::MAX] {
        assert_eq!(m2_physical_ns(0, hz), Err(Error::NotSupported));
        assert_eq!(m2_physical_ns(u64::MAX, hz), Err(Error::NotSupported));
    }
    // This is the final raw tick whose floored nanoseconds fit in u64. Its
    // successor and maximal counter value fail rather than wrap or saturate.
    let last = (((u128::from(u64::MAX) + 1) * u128::from(M2_COUNTER_HZ) - 1)
        / 1_000_000_000) as u64;
    assert_eq!(m2_physical_ns(last, M2_COUNTER_HZ), Ok(18_446_744_073_709_551_583));
    assert_eq!(m2_physical_ns(last + 1, M2_COUNTER_HZ), Err(Error::OutOfRange));
    assert_eq!(m2_physical_ns(u64::MAX, M2_COUNTER_HZ), Err(Error::OutOfRange));
}

#[cfg(test)]
mod tests {
    #[test]
    fn physical_conversion_requires_m2_frequency_and_checked_nanoseconds() {
        super::audit_math();
    }
}
