// SPDX-License-Identifier: GPL-2.0-or-later
//! Pure projection of the qualified fill payload into the modern public UAPI.
//! No instruction, USC or CDM bytes are assembled here. Only the fill argument's
//! destination changes; indirect shader accesses remain the real UAT's job.
use crate::payload::{Invalid, Payload};
use sha2::{Digest, Sha256};

pub const PAGE_BYTES: usize = 16384;
pub const ONLY_B: u64 = 0x1500020000;
pub const COMMAND_BYTES: usize = 104;
pub const PAYLOAD_SHA256: [u8; 32] = [
    0x79, 0x75, 0xfe, 0x50, 0x79, 0x4b, 0x92, 0xfa, 0x81, 0x7a, 0xf2, 0x45, 0x93, 0x7d, 0xb9, 0xba,
    0x43, 0x28, 0xa1, 0x2d, 0x81, 0x68, 0xfe, 0x47, 0xa5, 0x04, 0xea, 0xd8, 0xc9, 0xc6, 0xe2, 0x1a,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Shared,
    OnlyB,
}

pub struct Vectors<'a> {
    payload: Payload<'a>,
}
impl<'a> Vectors<'a> {
    pub fn new(bytes: &'a [u8]) -> Result<Self, Invalid> {
        if Sha256::digest(bytes).as_slice() != PAYLOAD_SHA256 {
            return Err(Invalid);
        }
        Ok(Self {
            payload: Payload::parse(bytes)?,
        })
    }
    pub fn payload(&self) -> &Payload<'a> {
        &self.payload
    }
    pub fn address(&self, target: Target) -> u64 {
        match target {
            Target::Shared => self.payload.output,
            Target::OnlyB => ONLY_B,
        }
    }
    pub fn arguments(&self, target: Target) -> [u8; 12] {
        let mut bytes = [0; 12];
        bytes.copy_from_slice(self.payload.sections[2].bytes);
        bytes[..8].copy_from_slice(&(self.address(target) + 16).to_le_bytes());
        bytes
    }
    /// Attachments are optional cache hints in the qualified UAPI. The negative
    /// shader case uses Shared here but OnlyB in arguments(): the direct hint
    /// must be mapped in A, while the indirect shader destination must not be.
    /// Advertising OnlyB as A's attachment would be rejected before execution.
    pub fn commands(&self, hint: Target) -> [u8; COMMAND_BYTES] {
        let mut bytes = [0; COMMAND_BYTES];
        let header = |out: &mut [u8], kind: u16, size: u16| {
            out[..2].copy_from_slice(&kind.to_le_bytes());
            out[2..4].copy_from_slice(&size.to_le_bytes());
            out[4..8].fill(0xff); // no prior-render or prior-compute dependency
        };
        header(&mut bytes[..8], 4, 24); // SET_COMPUTE_ATTACHMENTS
        bytes[8..16].copy_from_slice(&self.address(hint).to_le_bytes());
        bytes[16..24].copy_from_slice(&160u64.to_le_bytes());
        header(&mut bytes[32..40], 1, 64); // complete drm_asahi_cmd_compute
        bytes[48..56].copy_from_slice(&self.payload.sections[3].address.to_le_bytes());
        bytes[56..64].copy_from_slice(&self.payload.cdm_end.to_le_bytes());
        // flags, sampler count/heap, opaque helper and timestamps are disabled.
        bytes
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mismatch {
    pub offset: usize,
    pub expected: u8,
    pub actual: u8,
}

/// Inspect every byte exactly once. A fill writes 32 words at offsets16..144;
/// both the prefix and the rest of the complete16KiB allocation are guards.
/// Native callers supply volatile reads only after the real output fence.
pub fn first_mismatch(
    mut read: impl FnMut(usize) -> u8,
    guard: u8,
    pattern: Option<u32>,
) -> Option<Mismatch> {
    let pattern = pattern.map(u32::to_le_bytes);
    for offset in 0..PAGE_BYTES {
        let expected = if (16..144).contains(&offset) {
            pattern.map_or(guard, |bytes| bytes[(offset - 16) % 4])
        } else {
            guard
        };
        let actual = read(offset);
        if actual != expected {
            return Some(Mismatch {
                offset,
                expected,
                actual,
            });
        }
    }
    None
}

pub fn is_foreign(own_ids: &[u32], candidate: u32) -> bool {
    candidate != 0 && !own_ids.contains(&candidate)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::submission::{Operation, Plan};
    use apple_agx_service::{
        lifetime::{Id, Mapping},
        wire,
    };

    const FIXTURE: &[u8] = include_bytes!(env!("DROSS_AGX_FILL_FIXTURE"));
    const C_VECTOR: &[u8] = include_bytes!(env!("DROSS_AGX_ISOLATION_UAPI"));

    fn bindings(v: &Vectors<'_>, only_b: bool) -> alloc::vec::Vec<Mapping> {
        let mut mappings = alloc::vec::Vec::new();
        for (index, address) in v
            .payload()
            .sections
            .iter()
            .map(|s| s.address)
            .chain(core::iter::once(v.payload().output))
            .enumerate()
        {
            mappings.push(Mapping {
                address,
                bytes: PAGE_BYTES as u64,
                bo: Id::from_raw(index as u32 + 2),
                offset: 0,
                flags: if index == 4 { 6 } else { 2 },
            });
        }
        if only_b {
            mappings.push(Mapping {
                address: ONLY_B,
                bytes: PAGE_BYTES as u64,
                bo: Id::from_raw(9),
                offset: 0,
                flags: 6,
            });
        }
        mappings
    }

    #[test]
    fn exact_command_and_argument_projection_matches_actual_c_uapi() {
        let v = Vectors::new(FIXTURE).unwrap();
        assert_eq!(C_VECTOR.len(), COMMAND_BYTES * 2 + 24);
        assert_eq!(v.commands(Target::Shared), C_VECTOR[..COMMAND_BYTES]);
        assert_eq!(
            v.commands(Target::OnlyB),
            C_VECTOR[COMMAND_BYTES..COMMAND_BYTES * 2]
        );
        assert_eq!(
            v.arguments(Target::Shared),
            C_VECTOR[COMMAND_BYTES * 2..COMMAND_BYTES * 2 + 12]
        );
        assert_eq!(
            v.arguments(Target::OnlyB),
            C_VECTOR[COMMAND_BYTES * 2 + 12..]
        );
        assert_eq!(&v.arguments(Target::OnlyB)[8..], &FIXTURE[344..348]);
        let counts = wire::inspect_commands(&v.commands(Target::Shared)).unwrap();
        assert_eq!(
            (counts.render, counts.compute, counts.attachments),
            (0, 1, 1)
        );
    }

    #[test]
    fn negative_store_is_indirect_unmapped_access_not_rejected_direct_hint() {
        let v = Vectors::new(FIXTURE).unwrap();
        let a = bindings(&v, false);
        let b = bindings(&v, true);
        let plan = Plan::prepare(&v.commands(Target::Shared), &a, v.payload().usc_base).unwrap();
        assert_eq!(plan.commands().len(), 1);
        let Operation::Compute {
            parameters,
            attachments,
            ..
        } = plan.commands()[0].operation()
        else {
            panic!("not the actual compute command")
        };
        assert_eq!(parameters.cdm_base, v.payload().sections[3].address);
        assert_eq!(parameters.cdm_end, v.payload().cdm_end);
        assert_eq!(attachments.as_slice()[0].address(), v.payload().output);
        assert_eq!(attachments.as_slice()[0].bytes(), 160);
        assert!(Plan::prepare(&v.commands(Target::OnlyB), &a, v.payload().usc_base).is_err());
        assert!(Plan::prepare(&v.commands(Target::OnlyB), &b, v.payload().usc_base).is_ok());
        assert!(a.iter().all(|m| m.address != ONLY_B));
        assert!(b.iter().any(|m| m.address == ONLY_B));
        assert_eq!(
            u64::from_le_bytes(v.arguments(Target::OnlyB)[..8].try_into().unwrap()),
            ONLY_B + 16
        );
    }

    #[test]
    fn guards_cover_the_entire_page_and_detect_stale_arguments() {
        let mut page = alloc::vec![0x37; PAGE_BYTES];
        let read = |page: &[u8], pattern| first_mismatch(|at| page[at], 0x37, pattern);
        assert_eq!(read(&page, None), None);
        assert_eq!(read(&page, Some(0xa17e42c5)).unwrap().offset, 16);
        for word in page[16..144].chunks_exact_mut(4) {
            word.copy_from_slice(&0xa17e42c5u32.to_le_bytes());
        }
        assert_eq!(read(&page, Some(0xa17e42c5)), None);
        assert_eq!(read(&page, None).unwrap().offset, 16);
        for offset in [0, 15, 144, 159, 160, PAGE_BYTES - 1] {
            page[offset] ^= 1;
            assert_eq!(read(&page, Some(0xa17e42c5)).unwrap().offset, offset);
            page[offset] ^= 1;
        }
    }

    #[test]
    fn only_absent_local_id_can_be_used_for_foreign_object_probe() {
        let a = [1, 2, 3, 4, 5, 6, 7, 8];
        assert!(is_foreign(&a, 9));
        for id in 0..=8 {
            assert!(!is_foreign(&a, id));
        }
    }

    #[test]
    fn modified_shader_usc_cdm_or_args_never_admitted_as_qualified_payload() {
        for offset in [208, 256, 291, 304, 327, 336, 344, 352, 395] {
            let mut bytes = FIXTURE.to_vec();
            bytes[offset] ^= 1;
            assert!(Vectors::new(&bytes).is_err(), "modified {offset}");
        }
    }
}
