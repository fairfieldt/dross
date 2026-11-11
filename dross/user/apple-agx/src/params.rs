// SPDX-License-Identifier: GPL-2.0-or-later
//! The qualified Mesa 26.1.6 global parameter record, from actual boot inputs.
//! Source: asahi_drm.h (69fe416b), m1n1 cf37927d calibrated G14V13_5 data.
//! Encoding this record does not establish operational renderer admission.
use crate::{Error, bootstrap, identity::Identity};

pub const BYTES: usize = 592;
pub const VM_START: u64 = 0x4000;
pub const VM_END: u64 = 0x7fffff8000;
pub const VM_KERNEL_MIN_BYTES: u64 = 0x20000000;
pub const MAX_COMMANDS: u32 = 64;
pub const MAX_ATTACHMENTS: u32 = 16;
pub const TIMESTAMP_HZ: u64 = 1_000_000_000;
pub const HW_A_MAX_FREQUENCY_MHZ: usize = 0x844;
pub const HW_B_MAX_PSTATE: usize = 0xa8c;
pub const HW_B_FREQUENCIES_MHZ: usize = 0xa90;

fn word(bytes: &[u8], at: usize) -> Result<u32, Error> {
    Ok(u32::from_le_bytes(
        bytes
            .get(at..at + 4)
            .ok_or(Error::Length)?
            .try_into()
            .unwrap(),
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Calibration {
    pub max_frequency_khz: u32,
    pub shader_soft_faults: bool,
}
impl Calibration {
    /// These are the exact copied firmware inputs, before or after publication.
    /// Reject unsupported modes rather than advertising inferred capabilities.
    pub fn decode(a: &[u8], b: &[u8], globals: &[u8]) -> Result<Self, Error> {
        if (a.len(), b.len(), globals.len())
            != (
                bootstrap::HW_CAL_A_BYTES,
                bootstrap::HW_CAL_B_BYTES,
                bootstrap::GLOBALS_BYTES,
            )
        {
            return Err(Error::Length);
        }
        let maximum = word(a, HW_A_MAX_FREQUENCY_MHZ)?;
        let state = word(b, HW_B_MAX_PSTATE)? as usize;
        if maximum == 0 || !(1..16).contains(&state) {
            return Err(Error::Chip);
        }
        let mut previous = 0;
        for index in 0..=state {
            let frequency = word(b, HW_B_FREQUENCIES_MHZ + 4 * index)?;
            if frequency < previous || frequency > maximum {
                return Err(Error::Chip);
            }
            previous = frequency;
        }
        if previous != maximum {
            return Err(Error::Chip);
        }
        let shader_soft_faults = match word(globals, bootstrap::GLOBALS_FAULT_CONTROL)? {
            0 => false,
            0xb => true,
            _ => return Err(Error::Chip),
        };
        Ok(Self {
            max_frequency_khz: maximum.checked_mul(1000).ok_or(Error::Length)?,
            shader_soft_faults,
        })
    }
}

#[derive(Clone)]
pub struct Parameters([u8; BYTES]);
impl Parameters {
    pub fn new(id: Identity, calibration: Calibration) -> Result<Self, Error> {
        if id.clusters != 1
            || id.cores_per_cluster == 0
            || id.cores_per_cluster > 10
            || id.core_mask == 0
            || id.core_mask >> id.cores_per_cluster != 0
            || id.active_cores != id.core_mask.count_ones()
            || !matches!(id.revision_code, 0 | 1 | 0x10 | 0x11 | 0x20 | 0x21)
            || calibration.max_frequency_khz == 0
        {
            return Err(Error::Chip);
        }
        let mut value = Self([0; BYTES]);
        let put32 =
            |out: &mut [u8], at: usize, v: u32| out[at..at + 4].copy_from_slice(&v.to_le_bytes());
        let put64 =
            |out: &mut [u8], at: usize, v: u64| out[at..at + 8].copy_from_slice(&v.to_le_bytes());
        let out = &mut value.0;
        put64(out, 0, u64::from(calibration.shader_soft_faults));
        for (at, v) in [
            (8, 14),
            (12, u32::from(b'G')),
            (16, u32::from(id.revision_code)),
            (20, 0x8112),
            (24, 1),
            (28, id.clusters),
            (32, id.cores_per_cluster),
            (36, calibration.max_frequency_khz),
        ] {
            put32(out, at, v);
        }
        // The UAPI reserves 64 core masks. Only the observed cluster is populated.
        put64(out, 40, u64::from(id.core_mask));
        put64(out, 552, VM_START);
        put64(out, 560, VM_END);
        put64(out, 568, VM_KERNEL_MIN_BYTES);
        put32(out, 576, MAX_COMMANDS);
        put32(out, 580, MAX_ATTACHMENTS);
        put64(out, 584, TIMESTAMP_HZ);
        // The pinned Mesa UAPI ends at command_timestamp_frequency_hz. Newer
        // Aurora suffix fields are not part of this client's admitted contract.
        Ok(value)
    }
    pub fn bytes(&self) -> &[u8; BYTES] {
        &self.0
    }
    pub fn prefix(&self, requested: u32) -> &[u8] {
        &self.0[..(requested as usize).min(BYTES)]
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec;
    #[test]
    fn calibration_validates_both_frequency_tables_and_actual_fault_mode() {
        let mut a = vec![0; bootstrap::HW_CAL_A_BYTES];
        let mut b = vec![0; bootstrap::HW_CAL_B_BYTES];
        let mut g = vec![0; bootstrap::GLOBALS_BYTES];
        a[HW_A_MAX_FREQUENCY_MHZ..HW_A_MAX_FREQUENCY_MHZ + 4]
            .copy_from_slice(&1398u32.to_le_bytes());
        b[HW_B_MAX_PSTATE..HW_B_MAX_PSTATE + 4].copy_from_slice(&1u32.to_le_bytes());
        b[HW_B_FREQUENCIES_MHZ + 4..HW_B_FREQUENCIES_MHZ + 8]
            .copy_from_slice(&1398u32.to_le_bytes());
        g[bootstrap::GLOBALS_FAULT_CONTROL..bootstrap::GLOBALS_FAULT_CONTROL + 4]
            .copy_from_slice(&11u32.to_le_bytes());
        assert_eq!(
            Calibration::decode(&a, &b, &g),
            Ok(Calibration {
                max_frequency_khz: 1398000,
                shader_soft_faults: true
            })
        );
        b[HW_B_FREQUENCIES_MHZ + 4] = 0;
        assert_eq!(Calibration::decode(&a, &b, &g), Err(Error::Chip));
        assert_eq!(
            Calibration::decode(&a[..a.len() - 1], &b, &g),
            Err(Error::Length)
        );
    }
    #[test]
    fn exact_pinned_extent_and_observed_mask_survive_partial_queries() {
        let id = Identity::decode(0x05021000, 10, 4 << 16, 1 << 12, [0x3fa, 0]).unwrap();
        let parameters = Parameters::new(
            id,
            Calibration {
                max_frequency_khz: 1398000,
                shader_soft_faults: true,
            },
        )
        .unwrap();
        assert_eq!(parameters.prefix(0), []);
        assert_eq!(parameters.prefix(17), &parameters.bytes()[..17]);
        assert_eq!(parameters.prefix(u32::MAX).len(), BYTES);
        assert_eq!(&parameters.bytes()[40..48], &0x3fau64.to_le_bytes());
        assert!(parameters.bytes()[48..552].iter().all(|v| *v == 0));
        assert_eq!(
            u64::from_le_bytes(parameters.bytes()[584..592].try_into().unwrap()),
            TIMESTAMP_HZ
        );
        assert!(
            Parameters::new(
                id,
                Calibration {
                    max_frequency_khz: 0,
                    shader_soft_faults: false
                }
            )
            .is_err()
        );
    }
}
