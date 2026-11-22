// SPDX-License-Identifier: GPL-2.0-only
//! Fixed OnePlus OEM ZAP envelope and PAS lifecycle. No physical access.
use dross_abi::Error;
use qcom_mdt::{
    Image, Plan, Region,
    scm::{Outcome, Request},
};
pub const ELF_BYTES: usize = 14256;
pub const METADATA_BYTES: usize = 6684;
pub const METADATA_ALLOCATION: u64 = 8192;
pub fn validate_elf(bytes: &[u8]) -> Result<Plan, Error> {
    if bytes.len() != ELF_BYTES {
        return Err(Error::InvalidArgs);
    }
    // Reject unreviewed ELF ABI/section metadata before secure world parses
    // any byte. This board cohort has no sections, OSABI extension or flags
    // other than the captured Hexagon e_flags3.
    if bytes[7..16].iter().any(|&b| b != 0)
        || bytes[32..36] != [0; 4]
        || bytes[36..40] != 3u32.to_le_bytes()
        || bytes[46..52] != [0; 6]
    {
        return Err(Error::InvalidArgs);
    }
    let image = Image::parse(bytes).map_err(|_| Error::InvalidArgs)?;
    if image.is_split() || image.programs().len() != 3 {
        return Err(Error::InvalidArgs);
    }
    // Matched OxygenOS11.1.2.2 monolithic ELF, not a caller-selected MDT or
    // arbitrary ELF forced into a4KiB allocation. Signature verification is
    // still the secure-world AuthAndReset operation after staging these bytes.
    let fields = [
        (0, 0, 0, 0x94, 0, 0x07000000, 0),
        (0, 0x1000, 0x6000, 0x1988, 0x2000, 0x02200000, 0x1000),
        (1, 0x3000, 0x5000, 0x7b0, 0x7b0, 0x08000007, 0x100000),
    ];
    for (index, (p, e)) in image.programs().iter().zip(fields).enumerate() {
        let virtual_at = 52 + index * 32 + 8;
        if bytes[virtual_at..virtual_at + 4] != p.address.to_le_bytes() {
            return Err(Error::InvalidArgs);
        }

        if (
            p.kind,
            p.offset,
            p.address,
            p.files,
            p.memory,
            p.flags,
            p.alignment,
        ) != e
        {
            return Err(Error::InvalidArgs);
        }
    }
    if bytes[16..20] != [2, 0, 0xa4, 0] || bytes[24..28] != 0x5000u32.to_le_bytes() {
        return Err(Error::InvalidArgs);
    }
    let plan = image
        .plan(Region::GPU_ZAP, |_| None)
        .map_err(|_| Error::InvalidArgs)?;
    plan.validate_gpu_zap().map_err(|_| Error::InvalidArgs)?;
    if plan.metadata.len() != METADATA_BYTES
        || plan.segments.len() != 1
        || plan.footprint != ((plan.segments[0].memory_size + 4095) & !4095)
        || plan.footprint != 4096
        || plan.segments[0].destination != Region::GPU_ZAP.base
    {
        return Err(Error::InvalidArgs);
    }
    Ok(plan)
}
pub trait Operations {
    fn call(&mut self, request: Request) -> Result<Outcome, Error>;
    fn stage(&mut self, plan: &Plan) -> Result<(), Error>;
    fn complete_after_definitive_auth(&mut self) -> Result<(), Error>;
}
fn returned(outcome: Outcome) -> Result<[u64; 3], Error> {
    match outcome {
        Outcome::Returned { results } => Ok(results),
        Outcome::NeverIssuedDeadline => Err(Error::TimedOut),
        Outcome::Rejected(_) => Err(Error::AccessDenied),
    }
}
/// Order is security relevant: neither staging nor authentication can precede
/// definitive InitImage/MemSetup acknowledgement. MemSetup receives the parsed
/// footprint, never the reservation size or a supplied physical range.
pub fn execute(ops: &mut impl Operations, plan: &Plan, metadata_address: u64) -> Result<(), Error> {
    if returned(ops.call(Request::Probe64)?)?[0] != 1 {
        return Err(Error::NotSupported);
    }
    // Fixed ZAP13 follows the actual Adreno path: R11 trusted PIL and Linux
    // adreno_gpu -> qcom_mdt_load issue InitImage directly after convention
    // admission. Neither uses the generic PAS_IS_SUPPORTED command7, which
    // this board definitively returned0 for before any InitImage. Preserve
    // actual Init/MemSetup/Auth result checks; never synthesize support/auth.
    // Source C comparison: results/oneplus-6/port-20261111/graphics/pas-zap-r11-oracle-after.log.
    if returned(ops.call(Request::InitImage {
        metadata_address,
        metadata_bytes: plan.metadata.len() as u64,
    })?)?[0]
        != 0
    {
        return Err(Error::AccessDenied);
    }
    if returned(ops.call(Request::MemSetup {
        region: Region::GPU_ZAP,
        image_bytes: plan.footprint,
    })?)?[0]
        != 0
    {
        return Err(Error::AccessDenied);
    }
    ops.stage(plan)?;
    if returned(ops.call(Request::AuthAndReset)?)?[0] != 0 {
        return Err(Error::AccessDenied);
    }
    ops.complete_after_definitive_auth()
}
