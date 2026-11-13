//! Fixed private client IOVA aperture. Physical backing remains kernel-owned
//! Normal-NC memory, separately bounded by its allocator.
//! The 24MiB bound covers the measured1080x2280 image+linear19,881,984B and
//! actual172,032B device/empty-command BOs, with bounded drawing headroom.
//! Evidence: results/oneplus-6/port-20261111/gpu-panelreq-1/observations.json.
pub const IOVA_START: u64 = 0x0200_0000;
pub const BYTES: u64 = 24 << 20;
pub const IOVA_END: u64 = IOVA_START + BYTES;
const _: () = assert!(IOVA_START % 4096 == 0 && BYTES % 4096 == 0 && IOVA_END < (1 << 32));

/// Reserve one already page-rounded buffer, without wrapping or escaping the
/// aperture. Reused retired storage is handled separately by the Ready owner.
pub fn reserve(next: u64, bytes: u64) -> Option<(u64, u64)> {
    if next < IOVA_START || next % 4096 != 0 || bytes == 0 || bytes % 4096 != 0 {
        return None;
    }
    let end = next.checked_add(bytes)?;
    (end <= IOVA_END).then_some((next, end))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn full_panel_measured_requirements_fit_with_recorded_device_storage() {
        let image = 10_031_104;
        let linear = 9_850_880;
        let command_and_device = 172_032;
        let (_, next) = reserve(IOVA_START, image).unwrap();
        let (_, next) = reserve(next, linear).unwrap();
        let (_, next) = reserve(next, command_and_device).unwrap();
        assert_eq!(IOVA_END - next, 5_111_808);
    }
    #[test]
    fn exact_aperture_end_allowed_but_no_zero_wrap_or_low_address() {
        assert_eq!(reserve(IOVA_START, BYTES), Some((IOVA_START, IOVA_END)));
        for (start, bytes) in [
            (IOVA_END, 4096),
            (IOVA_START, 0),
            (IOVA_START - 4096, 4096),
            (IOVA_START + 1, 4096),
            (IOVA_START, 1),
            (u64::MAX & !4095, 8192),
        ] {
            assert_eq!(reserve(start, bytes), None);
        }
        assert_eq!(reserve(IOVA_END - 4096, 4096), Some((IOVA_END - 4096, IOVA_END)));
    }
}
