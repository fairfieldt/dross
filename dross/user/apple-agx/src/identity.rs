// SPDX-License-Identifier: GPL-2.0-or-later
//! T8112 identity decoding from Aurora fc0a0695 regs.rs and hw/t8112.rs.
//! Inputs are actual register reads; no capability or frequency is invented here.
use crate::Error;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    pub version: u32,
    pub revision_code: u8,
    pub clusters: u32,
    pub cores_per_cluster: u32,
    pub core_mask: u32,
    pub active_cores: u32,
    pub gps_per_cluster: u32,
}
impl Identity {
    /// ID_VERSION, ID_COUNTS_1, ID_COUNTS_2, ID_CLUSTERS and CORE_MASK_0/1.
    pub fn decode(
        version: u32,
        counts1: u32,
        counts2: u32,
        clusters: u32,
        masks: [u32; 2],
    ) -> Result<Self, Error> {
        let revision = ((version >> 8) & 255) as u8;
        let cores = counts1 & 255;
        let gps = (counts2 >> 16) & 255;
        let clusters = (clusters >> 12) & 255;
        if version >> 24 != 5
            || (version >> 16) & 255 != 2
            || !matches!(revision, 0 | 1 | 0x10 | 0x11 | 0x20 | 0x21)
            || clusters != 1
            || !(1..=10).contains(&cores)
            || !(1..=4).contains(&gps)
            || masks[1] != 0
            || masks[0] == 0
            || masks[0] & !((1u32 << cores) - 1) != 0
        {
            return Err(Error::Chip);
        }
        Ok(Self {
            version,
            revision_code: revision,
            clusters,
            cores_per_cluster: cores,
            core_mask: masks[0],
            active_cores: masks[0].count_ones(),
            gps_per_cluster: gps,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn decodes_actual_masks_instead_of_assuming_all_cores_enabled() {
        for mask in [0xff, 0x3ff, 0x3fa] {
            let id = Identity::decode(0x0502_1000, 10, 4 << 16, 1 << 12, [mask, 0]).unwrap();
            assert_eq!(id.active_cores, mask.count_ones());
            assert_eq!(id.core_mask, mask);
            assert_eq!(id.revision_code, 0x10);
        }
    }
    #[test]
    fn refuses_other_hardware_and_unrepresentable_topology() {
        for (version, cores, gps, clusters, masks) in [
            (0x0402_1000, 10, 4, 1, [0x3ff, 0]),
            (0x0503_1000, 10, 4, 1, [0x3ff, 0]),
            (0x0502_1200, 10, 4, 1, [0x3ff, 0]),
            (0x0502_1000, 0, 4, 1, [1, 0]),
            (0x0502_1000, 11, 4, 1, [1, 0]),
            (0x0502_1000, 10, 5, 1, [1, 0]),
            (0x0502_1000, 10, 4, 2, [1, 0]),
            (0x0502_1000, 10, 4, 1, [0, 0]),
            (0x0502_1000, 10, 4, 1, [1 << 10, 0]),
            (0x0502_1000, 10, 4, 1, [1, 1]),
        ] {
            assert_eq!(
                Identity::decode(version, cores, gps << 16, clusters << 12, masks),
                Err(Error::Chip)
            );
        }
    }
}
