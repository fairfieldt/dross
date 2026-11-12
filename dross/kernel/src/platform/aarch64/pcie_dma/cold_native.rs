// SPDX-License-Identifier: GPL-2.0-or-later
//! Source-coupled current-process/registry wrappers, no supplied owner boolean.
use super::{
    cold_boundary::{Controller, Io},
    core::{ColdContext, Register},
};
use dross_abi::Error;
fn caller(c: &ColdContext) -> Result<alloc::sync::Arc<crate::process::Process>, Error> {
    let p = crate::sched::try_current_process().ok_or(Error::AccessDenied)?;
    if alloc::sync::Arc::as_ptr(&p) as u64 != c.owner() || c.epoch() != 1 || p.is_dying() {
        return Err(Error::AccessDenied);
    }
    Ok(p)
}
pub fn prepare<I: Io>(
    controller: &Controller<I>,
    c: &ColdContext,
    not_before: u64,
) -> Result<u64, Error> {
    let p = caller(c)?;
    if !crate::iommu::pcie_reserved_exclusive() {
        return Err(Error::AccessDenied);
    }
    controller.prepare(&p, c, not_before)
}
pub fn commit<I: Io>(
    controller: &Controller<I>,
    c: &ColdContext,
    r: Register,
    v: u32,
    not_before: u64,
) -> Result<u64, Error> {
    let _p = caller(c)?;
    controller.commit(c, r, v, not_before)
}
pub fn finish<I: Io>(
    controller: &Controller<I>,
    c: &ColdContext,
    not_before: u64,
) -> Result<u64, Error> {
    let _p = caller(c)?;
    controller.finish(c, not_before)
}

/// The caller and registry are rechecked on this continuation, not inherited
/// from an earlier admission receipt.
pub fn topology<I:Io>(controller:&Controller<I>,c:&ColdContext,not_before:u64)
    ->Result<(super::cold_boundary::TopologyEvidence,u64),Error>{
    let _p=caller(c)?;
    if !crate::iommu::pcie_reserved_exclusive(){controller.close();return Err(Error::AccessDenied)}
    controller.topology(c,not_before)
}

/// Owner-callable prefix used only by the explicit private qualification mode.
pub fn passive1<I:Io>(controller:&Controller<I>,c:&ColdContext,not_before:u64)
    ->Result<(super::cold_boundary::PassiveEvidence,u64),Error>{
    let _p=caller(c)?;
    if !crate::iommu::pcie_reserved_exclusive(){controller.close();return Err(Error::AccessDenied)}
    controller.passive1(c,not_before)
}
