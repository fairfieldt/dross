//! Allocation policy for the private Normal-NC pool. No address is guessed.
pub const PAGE: u64 = 4096;
// Full-panel TU query needs19,881,984B for image+linear readback, before
// command/control allocations: results/oneplus-6/port-20261111/gpu-panelreq-1/.
// Preserve the power-of-two reservation/alignment policy with fixed32MiB.
pub const BYTES: u64 = 32 << 20;
pub const PAGES: usize = (BYTES / PAGE) as usize;
/// Ranges are half-open; invalid/overflowing firmware ranges must be rejected by the caller.
pub fn choose(ram: &[(u64, u64)], blocked: &[(u64, u64)]) -> Option<u64> {
    let mut best = None;
    for &(lo, hi) in ram {
        let hi = hi.min(1 << 32);
        if lo >= hi {
            continue;
        }
        let mut end = hi & !(BYTES - 1);
        while let Some(start) = end.checked_sub(BYTES).filter(|&start| start >= lo) {
            if let Some(&(bad_lo, _)) = blocked
                .iter()
                .filter(|&&(a, b)| a < end && b > start)
                .min_by_key(|&&(a, _)| a)
            {
                end = bad_lo & !(BYTES - 1);
            } else {
                best = Some(best.map_or(start, |old: u64| old.max(start)));
                break;
            }
        }
    }
    best
}

pub struct Pool {
    used: [u64; PAGES / 64],
}
impl Pool {
    pub const fn new() -> Self {
        Self {
            used: [0; PAGES / 64],
        }
    }
    fn used(&self, p: usize) -> bool {
        self.used[p / 64] & (1 << (p % 64)) != 0
    }
    pub fn allocate(&mut self, pages: usize) -> Option<usize> {
        if pages == 0 || pages > PAGES {
            return None;
        }
        let mut run = 0;
        for i in 0..PAGES {
            run = if self.used(i) { 0 } else { run + 1 };
            if run == pages {
                let first = i + 1 - pages;
                for p in first..=i {
                    self.used[p / 64] |= 1 << (p % 64);
                }
                return Some(first);
            }
        }
        None
    }
    pub fn release(&mut self, first: usize, pages: usize) {
        assert!(pages != 0 && first.checked_add(pages).is_some_and(|end| end <= PAGES));
        assert!(
            (first..first + pages).all(|p| self.used(p)),
            "NC pool double free"
        );
        for p in first..first + pages {
            self.used[p / 64] &= !(1 << (p % 64));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn excludes_every_overlap_and_stays_below_4g() {
        let ram = [(0x8000_0000, 0x2_8000_0000)];
        let denied = [
            (0xffe0_0000, 0x1_0000_0000),
            (0xffbf_f000, 0xffc0_1000),
            (0xff60_0000, 0xff80_0000),
        ];
        assert_eq!(choose(&ram, &denied), Some(0xfc00_0000));
    }
    #[test]
    fn never_uses_holes_between_ram_banks() {
        assert_eq!(
            choose(
                &[(0x8000_1000, 0x8400_0000), (0x9000_0000, 0x9100_0000)],
                &[]
            ),
            Some(0x8200_0000)
        );
        assert_eq!(
            choose(&[(0x8000_0000, 0x8200_0000)], &[(0x8000_0001, 0x8000_0002)]),
            None
        );
        assert_eq!(choose(&[(u64::MAX - 1, u64::MAX)], &[]), None);
    }
    #[test]
    fn reservations_can_cover_all_or_overlap() {
        assert_eq!(
            choose(
                &[(0x8000_0000, 0x8800_0000)],
                &[(0x8000_0000, 0x8500_0000), (0x8480_0000, 0x8800_0000)]
            ),
            None
        );
    }
    #[test]
    fn contiguous_ownership_and_exact_reuse() {
        let mut p = Pool::new();
        assert_eq!(p.allocate(0), None);
        assert_eq!(p.allocate(PAGES + 1), None);
        assert_eq!(p.allocate(2), Some(0));
        assert_eq!(p.allocate(PAGES - 2), Some(2));
        assert_eq!(p.allocate(1), None);
        p.release(0, 2);
        assert_eq!(p.allocate(3), None);
        assert_eq!(p.allocate(2), Some(0));
        p.release(2, PAGES - 2);
        p.release(0, 2);
        assert_eq!(p.allocate(PAGES), Some(0));
    }
    #[test]
    fn full_panel_pair_and_control_pages_remain_exclusive_and_reusable() {
        assert_eq!(BYTES, 33_554_432);
        assert!(BYTES.is_power_of_two());
        let mut pool = Pool::new();
        let image = (10_031_104 / PAGE) as usize;
        let linear = (9_850_880 / PAGE) as usize;
        let control = (172_032 / PAGE) as usize;
        assert_eq!(pool.allocate(image), Some(0));
        assert_eq!(pool.allocate(linear), Some(image));
        assert_eq!(pool.allocate(control), Some(image + linear));
        let remaining = PAGES - image - linear - control;
        assert_eq!(pool.allocate(remaining), Some(image + linear + control));
        assert_eq!(pool.allocate(1), None);
        pool.release(image, linear);
        assert_eq!(pool.allocate(linear + 1), None);
        assert_eq!(pool.allocate(linear), Some(image));
    }
    #[test]
    #[should_panic(expected = "double free")]
    fn rejects_double_release() {
        Pool::new().release(0, 1);
    }
}
