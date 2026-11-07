//! A client's GPU addresses on a device with a high range, taken as amdgpu_gem_va_ioctl takes them (Linux amdgpu_gem.c).
//! The GPU translates 48 bits, and addresses are sign-extended from there. Those between the two ranges aren't valid.

const HOLE_START: u64 = 0x0000_8000_0000_0000;
const HOLE_END: u64 = 0xffff_8000_0000_0000;
const MASK: u64 = 0x0000_ffff_ffff_ffff;

/// Where `size` bytes at `va` go in the page tables, or None if the range is in the hole.
pub(crate) fn table_address(va: u64, size: u64) -> Option<u64> {
    if (HOLE_START..HOLE_END).contains(&va) {
        return None;
    }
    // Linux checks only the start. A low range running on would map the start of the high range.
    if va < HOLE_START && va.checked_add(size)? > HOLE_START {
        return None;
    }
    Some(va & MASK)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: u64 = 4096;

    #[test]
    fn low_addresses_are_unchanged() {
        assert_eq!(table_address(0x10000, PAGE), Some(0x10000));
        assert_eq!(table_address(HOLE_START - PAGE, PAGE), Some(HOLE_START - PAGE));
    }

    #[test]
    fn high_addresses_lose_their_top_bits() {
        assert_eq!(table_address(HOLE_END, PAGE), Some(HOLE_START));
        assert_eq!(table_address(0xffff_8000_083b_0000, PAGE), Some(0x8000_083b_0000));
        assert_eq!(table_address(0xffff_ffff_ffbe_f000, PAGE), Some(0xffff_ffbe_f000));
    }

    #[test]
    fn the_hole_is_refused() {
        assert_eq!(table_address(HOLE_START, PAGE), None);
        assert_eq!(table_address(HOLE_END - PAGE, PAGE), None);
        // The address that stopped Quake's waves: results/deck-20261105-power/quake-i.
        assert_eq!(table_address(0xffff_0000_083b_0000, PAGE), None);
    }

    #[test]
    fn a_low_range_cannot_run_into_the_hole() {
        assert_eq!(table_address(HOLE_START - PAGE, 2 * PAGE), None);
        assert_eq!(table_address(PAGE, u64::MAX), None);
    }
}
