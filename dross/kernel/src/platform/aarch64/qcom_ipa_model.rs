// SPDX-License-Identifier: GPL-2.0-only
//! PAS15's fixed call order for the OnePlus 6/6T's `ipa_fws`, after the image has been checked against the
//! pinned envelope (`qcom_mdt::ipa_fws`). No physical access.
//!
//! Linux v6.12 `ipa_main.c` `ipa_firmware_load` calls `qcom_mdt_load`, which sends PAS InitImage with the ELF
//! header followed by the hash segment and MemSetup with the image's own loaded extent (the image is
//! relocatable), copies each segment, and then `qcom_scm_pas_auth_and_reset` sends AuthAndReset. There is no
//! convention probe and no PAS_IS_SUPPORTED in that path, so neither is guessed at here.
use dross_abi::Error;
use qcom_mdt::{
    Plan, Region,
    scm::{Outcome, Request},
};

/// The loaded extent and the metadata allocation were measured from the pinned image (`qcom_mdt::ipa_fws`).
pub use qcom_mdt::ipa_fws::{FOOTPRINT, METADATA_ALLOCATION};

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

/// The exact PAS15 order: InitImage, MemSetup, the segment copy, then AuthAndReset. Nothing follows a failed
/// step, and a nonzero PAS result is never treated as success.
pub fn execute(ops: &mut impl Operations, plan: &Plan, metadata_address: u64) -> Result<(), Error> {
    if returned(ops.call(Request::InitImage {
        metadata_address,
        metadata_bytes: plan.metadata.len() as u64,
    })?)?[0]
        != 0
    {
        return Err(Error::AccessDenied);
    }
    if returned(ops.call(Request::MemSetup { region: Region::IPA_FW, image_bytes: FOOTPRINT })?)?[0] != 0 {
        return Err(Error::AccessDenied);
    }
    ops.stage(plan)?;
    if returned(ops.call(Request::AuthAndReset)?)?[0] != 0 {
        return Err(Error::AccessDenied);
    }
    ops.complete_after_definitive_auth()
}
