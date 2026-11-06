//! What a kernel may map as ordinary memory: RAM less the ranges firmware keeps out of it. Speculation can reach anything
//! mapped cacheable, and on a Qualcomm phone that's enough to reset it, so a hole takes in every page it touches.
const PAGE: u64 = 4096;

pub type Range = (u64, u64);

/// Writes `ram` less `holes` to `out` in order, and returns how many there are. `ram` must be sorted and not overlap; `holes`
/// are sorted here. Ranges are start and end. None if `out` is too short.
pub fn usable(ram: &[Range], holes: &mut [Range], out: &mut [Range]) -> Option<usize> {
    holes.sort_unstable();
    let mut count = 0;
    let mut add = |start: u64, end: u64| -> Option<()> {
        if start < end {
            *out.get_mut(count)? = (start, end);
            count += 1;
        }
        Some(())
    };
    for &(start, end) in ram {
        let (mut cursor, end) = (start.next_multiple_of(PAGE), end & !(PAGE - 1));
        for &(low, high) in holes.iter() {
            let (low, high) = (low & !(PAGE - 1), high.saturating_add(PAGE - 1) & !(PAGE - 1));
            if high <= cursor || low >= end {
                continue;
            }
            add(cursor, low)?;
            cursor = cursor.max(high);
        }
        add(cursor, end)?;
    }
    Some(count)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    fn plan(ram: &[Range], holes: &[Range]) -> Vec<Range> {
        let mut holes = holes.to_vec();
        let mut out = [(0, 0); 16];
        let count = usable(ram, &mut holes, &mut out).unwrap();
        out[..count].to_vec()
    }

    #[test]
    fn no_holes_keeps_ram() {
        assert_eq!(plan(&[(0x4000_0000, 0x6000_0000)], &[]), [(0x4000_0000, 0x6000_0000)]);
    }

    #[test]
    fn a_hole_takes_every_page_it_touches() {
        assert_eq!(
            plan(&[(0x8000_0000, 0x8010_0000)], &[(0x8004_0800, 0x8004_0900)]),
            [(0x8000_0000, 0x8004_0000), (0x8004_1000, 0x8010_0000)]
        );
    }

    #[test]
    fn unordered_overlapping_and_outside_holes() {
        assert_eq!(
            plan(
                &[(0x1000, 0x10000)],
                &[(0x8000, 0x9000), (0x2000, 0x4000), (0x3000, 0x5000), (0x20000, 0x30000), (0, 0x1000)]
            ),
            [(0x1000, 0x2000), (0x5000, 0x8000), (0x9000, 0x10000)]
        );
    }

    #[test]
    fn holes_at_the_edges_and_a_hole_over_everything() {
        assert_eq!(plan(&[(0x1000, 0x5000)], &[(0x1000, 0x2000), (0x4000, 0x5000)]), [(0x2000, 0x4000)]);
        assert_eq!(plan(&[(0x1000, 0x5000)], &[(0, 0x6000)]), []);
    }

    #[test]
    fn several_ranges_of_ram_and_rounding_inward() {
        assert_eq!(
            plan(&[(0x800, 0x2800), (0x10000, 0x12000)], &[(0x11000, 0x11001)]),
            [(0x1000, 0x2000), (0x10000, 0x11000)]
        );
    }

    #[test]
    fn a_hole_at_the_top_of_the_address_space() {
        assert_eq!(plan(&[(0x1000, 0x3000)], &[(0x2000, u64::MAX)]), [(0x1000, 0x2000)]);
    }

    #[test]
    fn too_many_ranges_is_refused() {
        let mut holes = [(0x2000, 0x3000)];
        let mut out = [(0, 0); 1];
        assert_eq!(usable(&[(0x1000, 0x5000)], &mut holes, &mut out), None);
    }
}
