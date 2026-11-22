// SPDX-License-Identifier: GPL-2.0-only
//! The OnePlus 6/6T's stock `ipa_fws` envelope (OxygenOS 11.1.2.2) and what TrustZone is given for it.
//!
//! Every constant here was measured from the phone's own vendor partition, not copied from an upstream tree:
//! `results/cell-2250/ipa-platform/FIRMWARE.md` records how the files were extracted and their hashes, and
//! `results/cell-2250/ipa-platform/ipa-firmware-plan.txt` is this plan printed from both shipped forms
//! (`ipa_fws.mdt` + `.b00`-`.b04`, and the single-file `ipa_fws.elf`), which agree byte for byte.
//!
//! Linux v6.12 `qcom_mdt_load` (`drivers/soc/qcom/mdt_loader.c`) is the reference for the placement: each valid
//! PT_LOAD segment goes to `p_paddr - min(p_paddr)` because the image is relocatable, the metadata passed to
//! InitImage is the ELF header followed by the hash segment, and `ipa_main.c`'s `ipa_firmware_load` then sends
//! AuthAndReset. The three program headers below carry both `p_vaddr` and `p_paddr`, which differ in this image
//! (paddr is what the loader places by, vaddr is the IPA's own map), so both are pinned.
use crate::{Error, Image, Plan, Region, Result};

/// `ipa_fws.elf`, SHA-256 [`SHA256`].
pub const IMAGE_BYTES: usize = 33088;
/// SHA-256 of the pinned single-file image.
pub const SHA256: [u8; 32] = [
    0x4c, 0x2a, 0x2c, 0xfc, 0xb8, 0x73, 0xc9, 0x24, 0xa7, 0x59, 0x0d, 0xef, 0x31, 0x6b, 0x45, 0x79,
    0x5b, 0x14, 0xc1, 0x9f, 0x15, 0xda, 0xaf, 0x69, 0xac, 0x44, 0xfc, 0x50, 0xc3, 0x10, 0x4a, 0x4b,
];
/// ELF header (212 bytes) followed by the 6600-byte hash segment: what PAS InitImage is given.
pub const METADATA_BYTES: usize = 6812;
/// The smallest uncached kernel allocation that holds the metadata.
pub const METADATA_ALLOCATION: u64 = 8192;
/// The loaded extent: three segments ending at 0x41c0, page-rounded to 0x5000, relocatable from 0.
pub const FOOTPRINT: u64 = 0x5000;

/// The pinned program headers, as (p_type, p_offset, p_vaddr, p_paddr, p_filesz, p_memsz, p_flags, p_align).
const PHDRS: [(u32, u32, u32, u32, u32, u32, u32, u32); 5] = [
    (0, 0, 0, 0, 212, 0, 0x0700_0000, 0),
    (0, 4096, 0x5000, 0x5000, 6600, 8192, 0x0220_0000, 0x1000),
    (1, 12288, 0x01e0_8000, 0, 14528, 16384, 0x0800_0007, 0x1000),
    (1, 28672, 0x01e5_e000, 0x4000, 128, 128, 0x0800_0007, 0x1000),
    (1, 32768, 0x01e5_e080, 0x4080, 320, 320, 0x0800_0007, 0x1000),
];

/// Where each loaded segment lands inside `ipa_fw_mem`, its memory size and how much data it carries.
const SEGMENTS: [(u64, u64, u32); 3] = [
    (Region::IPA_FW.base, 0x4000, 14528),
    (Region::IPA_FW.base + 0x4000, 0x80, 128),
    (Region::IPA_FW.base + 0x4080, 0x140, 320),
];

/// Reject every byte secure world would parse that the pinned image does not have: unreviewed ELF ABI/section
/// metadata, a split image (the kernel hands TrustZone the single-file form), another program-header envelope, or
/// a plan that leaves `ipa_fw_mem`. Signature verification is still the AuthAndReset after staging.
pub fn validate(bytes: &[u8]) -> Result<Plan> {
    if bytes.len() != IMAGE_BYTES {
        return Err(Error::Length);
    }
    if bytes[7..16].iter().any(|&b| b != 0)
        || bytes[16..20] != [2, 0, 0xa4, 0]
        || bytes[24..28] != 0u32.to_le_bytes()
        || bytes[32..36] != [0; 4]
        || bytes[36..40] != 3u32.to_le_bytes()
        || bytes[40..42] != 0x34u16.to_le_bytes()
        || bytes[42..44] != 0x20u16.to_le_bytes()
        || bytes[44..46] != (PHDRS.len() as u16).to_le_bytes()
        || bytes[46..52] != [0; 6]
    {
        return Err(Error::Format);
    }
    let image = Image::parse(bytes).map_err(|_| Error::Format)?;
    if image.is_split() || image.programs().len() != PHDRS.len() {
        return Err(Error::Format);
    }
    for (index, (program, expected)) in image.programs().iter().zip(PHDRS).enumerate() {
        let entry = 52 + index * 32;
        let captured = (
            program.kind,
            program.offset,
            u32::from_le_bytes(bytes[entry + 8..entry + 12].try_into().unwrap()),
            program.address,
            program.files,
            program.memory,
            program.flags,
            program.alignment,
        );
        if captured != expected {
            return Err(Error::Format);
        }
    }
    let plan = image.plan(Region::IPA_FW, |_| None).map_err(|_| Error::Format)?;
    plan.validate_ipa_fw().map_err(|_| Error::Format)?;
    if plan.metadata.len() != METADATA_BYTES
        || plan.footprint != FOOTPRINT
        || plan.relocation_base != 0
        || plan.segments.len() != SEGMENTS.len()
    {
        return Err(Error::Format);
    }
    for (segment, (destination, memory_size, data)) in plan.segments.iter().zip(SEGMENTS) {
        if segment.destination != destination || segment.memory_size != memory_size || segment.data.len() as u32 != data {
            return Err(Error::Format);
        }
    }
    Ok(plan)
}
