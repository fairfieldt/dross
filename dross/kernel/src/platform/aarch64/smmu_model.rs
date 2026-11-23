// SPDX-License-Identifier: GPL-2.0-only
//! Architected SMMUv2 geometry/scope checks, shared by kernel and host tests.
//! Registers/PTEs follow Linux v6.12 arm-smmu.h and io-pgtable-arm.c.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Geometry {
    pub context_offset: u64,
    pub contexts: usize,
    pub stage2: usize,
    pub groups: usize,
    pub sid_mask: u32,
    pub physical_bits: u32,
    pub output_encoding: u32,
}
impl Geometry {
    pub fn decode(id0: u32, id1: u32, id2: u32, control: u32, size: u64) -> Option<Self> {
        if id0 & (1 << 30 | 1 << 27) != (1 << 30 | 1 << 27)
            || id1 & (1 << 31) != 0
            || id2 & (1 << 12) == 0
            || control & (1 | 1 << 3) != 0
        {
            return None;
        }
        // Linux first computes1<<(NUMPAGENDXB+1) pages per half, then
        // total=2*size<<pgshift. Both global/context halves count here.
        let total = 1u64 << (((id1 >> 28) & 7) + 14);
        if total != size || ![0x10000, 0x80000].contains(&total) {
            return None;
        }
        let contexts = (id1 & 255) as usize;
        let stage2 = ((id1 >> 16) & 255) as usize;
        let groups = (id0 & 255) as usize;
        let sid_bits = (id0 >> 9) & 15;
        let output_encoding = (id2 >> 4) & 15;
        let bits = [32, 36, 40, 42, 44, 48];
        if contexts == 0
            || contexts > 64
            || stage2 >= contexts
            || groups == 0
            || groups > 128
            || sid_bits == 0
            || sid_bits > 15
            || output_encoding >= bits.len() as u32
            || (id2 & 15) >= bits.len() as u32
            || contexts as u64 * 4096 > total / 2
        {
            return None;
        }
        Some(Self {
            context_offset: total / 2,
            contexts,
            stage2,
            groups,
            sid_mask: (1 << sid_bits) - 1,
            physical_bits: bits[output_encoding as usize],
            output_encoding,
        })
    }
}
pub fn overlap(a: u32, am: u32, b: u32, bm: u32) -> bool {
    (a ^ b) & !(am | bm) == 0
}
/// sCR0.USFCFG makes unmatched streams fault. Require the stock 15-bit
/// SMR format and conservatively refuse even a matching FAULT entry.
pub(super) fn unmatched_streams_fault(control: u32, mut rows: impl Iterator<Item = u32>, sids: [u32; 2]) -> bool {
    control & ((1 << 31) | (1 << 30) | (1 << 10) | (1 << 3) | 1) == 1 << 10
        && !rows.any(|smr| {
            smr & (1 << 31) != 0
                && (smr & 0x8000 != 0 || sids.into_iter().any(|sid| overlap(smr & 0x7fff, smr >> 16 & 0x7fff, sid, 0)))
        })
}
pub fn context_irq(adreno: bool, bank: usize) -> Option<u32> {
    if adreno {
        return (bank < 2).then_some(396 + bank as u32);
    }
    match bank {
        0..=22 => Some(128 + bank as u32),
        23..=34 => Some(213 + (bank - 23) as u32),
        35..=63 => Some(347 + (bank - 35) as u32),
        _ => None,
    }
}
pub fn leaf(physical: u64, writable: bool, physical_bits: u32) -> Option<u64> {
    leaf_permissions(physical, writable, false, false, physical_bits)
}
pub fn leaf_permissions(
    physical: u64,
    writable: bool,
    executable: bool,
    privileged: bool,
    physical_bits: u32,
) -> Option<u64> {
    if physical & 4095 != 0 || physical_bits > 48 || physical >= 1u64 << physical_bits {
        return None;
    }
    // Normal-NC MAIR0, AF/inner-shareable/non-global. Explicit device-side
    // privilege/execute flags are admitted only by the GPU stream0 backend.
    Some(
        physical
            | 3
            | if privileged { 0 } else { 1 << 6 }
            | if writable { 0 } else { 1 << 7 }
            | (3 << 8)
            | (1 << 10)
            | (1 << 11)
            | if executable { 0 } else { 3 << 53 },
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unbound_qup_streams_require_faulting_and_no_exact_or_masked_match() {
        let qup = [0x003, 0x016];
        let stock = [0x8008_0880, 0x800f_0100, 0x8000_0740, 0, 0x8001_0040, 0x16];
        assert!(unmatched_streams_fault(0x002b_0406, stock.into_iter(), qup));
        assert!(unmatched_streams_fault(0x002a_0406, stock.into_iter(), qup));
        for unsafe_control in [0x002b_0006, 0x002b_0407, 0x002b_040e, 0x402b_0406, 0x802b_0406] {
            assert!(!unmatched_streams_fault(unsafe_control, stock.into_iter(), qup));
        }
        for conflicting_smr in [0x8000_0003, 0x8000_0016, 0x8007_0000, 0x8006_0010, 0x8000_9000] {
            assert!(!unmatched_streams_fault(0x002b_0406, stock.into_iter().chain([conflicting_smr]), qup));
        }
    }
    fn ids() -> (u32, u32, u32) {
        (
            (1 << 30) | (1 << 27) | (15 << 9) | 128,
            (5 << 28) | 64,
            (1 << 12) | (2 << 4) | 2,
        )
    }
    #[test]
    fn rejects_unsupported_global_state_and_geometry() {
        let (a, b, c) = ids();
        let g = Geometry::decode(a, b, c, 0, 0x80000).unwrap();
        assert_eq!(g.context_offset, 0x40000);
        assert_eq!(g.physical_bits, 40);
        assert_eq!(g.sid_mask, 0x7fff);
        for control in [1, 8] {
            assert!(Geometry::decode(a, b, c, control, 0x80000).is_none());
        }
        assert!(Geometry::decode(a, b | 1 << 31, c, 0, 0x80000).is_none());
        assert!(Geometry::decode(a, b, c & !(1 << 12), 0, 0x80000).is_none());
        assert!(Geometry::decode(a, b, c, 0, 0x10000).is_none());
    }
    #[test]
    fn captured_sdm845_adreno_geometry_matches_both_register_halves() {
        let g = Geometry::decode(0x48016605, 0x20000005, 0x00007511, 0x00200626, 0x10000).unwrap();
        assert_eq!(g.context_offset, 0x8000);
        assert_eq!(g.contexts, 5);
        assert_eq!(g.groups, 5);
        assert_eq!(g.stage2, 0);
        assert_eq!(g.sid_mask, 7);
        assert_eq!(g.physical_bits, 36);
        assert_eq!(g.output_encoding, 1);
        assert!(
            Geometry::decode(0x48016605, 0x20000005, 0x00007511, 0x00200627, 0x10000).is_none()
        );
        assert!(
            Geometry::decode(0x48016605, 0x20000005, 0x00007511, 0x0020062e, 0x10000).is_none()
        );
        assert!(Geometry::decode(0x48016605, 0x20000005, 0x00007511, 0x00200626, 0x8000).is_none());
    }
    #[test]
    fn captured_sdm845_apps_geometry_uses_full512k_aperture() {
        let g = Geometry::decode(0x4c017e4c, 0x5000002d, 0x00005555, 0x002b0406, 0x80000).unwrap();
        assert_eq!(
            (
                g.context_offset,
                g.contexts,
                g.groups,
                g.sid_mask,
                g.physical_bits
            ),
            (0x40000, 45, 76, 0x7fff, 48)
        );
        assert_eq!(g.stage2, 0);
        assert_eq!(g.output_encoding, 5);
        assert!(
            Geometry::decode(0x4c017e4c, 0x5000002d, 0x00005555, 0x002b0407, 0x80000).is_none()
        );
    }
    #[test]
    fn masked_stream_intersection_matches_every_low_sid() {
        for a in 0..32 {
            for b in 0..32 {
                for am in [0, 1, 3, 7] {
                    for bm in [0, 1, 3, 7] {
                        let brute = (0..32).any(|sid| sid & !am == a & !am && sid & !bm == b & !bm);
                        assert_eq!(overlap(a, am, b, bm), brute);
                    }
                }
            }
        }
        assert!(overlap(0x100, 15, 0x10f, 0));
        assert!(!overlap(0x100, 15, 0x110, 0));
    }
    #[test]
    fn page_permissions_and_firmware_context_irq_ranges() {
        let ro = leaf(0x81234000, false, 40).unwrap();
        let rw = leaf(0x81234000, true, 40).unwrap();
        assert_eq!(ro ^ rw, 1 << 7);
        assert_eq!(ro & 0x0000fffffffff000, 0x81234000);
        assert!(leaf(0x81234001, true, 40).is_none());
        assert!(leaf(1 << 40, true, 40).is_none());
        for (cb, irq) in [
            (0, 128),
            (22, 150),
            (23, 213),
            (34, 224),
            (35, 347),
            (63, 375),
        ] {
            assert_eq!(context_irq(false, cb), Some(irq));
        }
        assert_eq!(context_irq(true, 0), Some(396));
        assert_eq!(context_irq(true, 1), Some(397));
        assert_eq!(context_irq(true, 2), None);
    }
}
