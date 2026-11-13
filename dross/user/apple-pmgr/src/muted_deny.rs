// SPDX-License-Identifier: GPL-2.0-only
//! Existing bounded deny loop with private failure-site/cache instrumentation.
//! The kernel still owns the deny transaction; this module supplies no MMIO.
use crate::diagnostic::{Diagnostic, Site};
use admac_muted_plan::Fault;
use dross_abi::{Error, rights, sio_admac_deny as abi};
pub trait Ops {
    fn clock(&mut self) -> u64;
    fn claim(&mut self, h: u32) -> Result<u64, Error>;
    fn info(&mut self, h: u32) -> Result<[u64; 6], Error>;
    fn advance(&mut self, h: u32, e: u64) -> Result<u64, Error>;
    fn query(&mut self, h: u32, e: u64) -> Result<abi::Snapshot, Error>;
}
pub fn run(
    deny: u32,
    deadline: u64,
    d: &mut Diagnostic,
    io: &mut impl Ops,
) -> Result<abi::Snapshot, Fault> {
    let mut claimed = None;
    let result = inner(deny, deadline, d, io, &mut claimed);
    // One best-effort cached QUERY on failed setup, only while within the existing
    // caller deadline and only with the successfully claimed exact slot/epoch.
    // Never retry a failed CLAIM/ADVANCE/QUERY or proceed to a store. QUERY
    // keeps the kernel's existing masked-IRQ observation; no userspace DART or
    // ADMAC read plan is added here.
    if result.is_err() && d.flags & 1 == 0 && d.site != Site::DenyQuery && io.clock() < deadline {
        if let Some(epoch) = claimed {
            match io.query(deny, epoch) {
                Ok(s) => d.cache_failed_advance(&s),
                Err(e) => d.query_error = e as u64,
            }
        }
    }
    result
}
fn inner(
    deny: u32,
    deadline: u64,
    d: &mut Diagnostic,
    io: &mut impl Ops,
    claimed: &mut Option<u64>,
) -> Result<abi::Snapshot, Fault> {
    d.site = Site::ClaimDeadline;
    if io.clock() >= deadline {
        return Err(Fault::Deadline);
    }
    d.site = Site::Claim;
    let epoch = io.claim(deny).map_err(|e| {
        d.call_error = e as u64;
        Fault::Binding
    })?;
    if epoch != 1 {
        return Err(Fault::Binding);
    }
    *claimed = Some(epoch);
    d.site = Site::ClaimedInfo;
    let info = io.info(deny).map_err(|e| {
        d.call_error = e as u64;
        Fault::Io
    })?;
    let rw = (rights::READ | rights::WRITE) as u64;
    if info != [8, rw, 1, 12, 0, abi::SCOPE] {
        return Err(Fault::Binding);
    }
    if io.clock() >= deadline {
        return Err(Fault::Deadline);
    }
    let mut final_snapshot = None;
    for _ in 0..4096 {
        d.site = Site::AdvanceDeadline;
        if io.clock() >= deadline {
            return Err(Fault::Deadline);
        }
        d.site = Site::DenyAdvance;
        d.advances += 1;
        let phase = io.advance(deny, epoch).map_err(|e| {
            d.call_error = e as u64;
            Fault::Guard
        })?;
        d.advance_phase = phase;
        if phase == abi::PHASE_DENY_RETAINED {
            d.site = Site::DenyQuery;
            let s = io.query(deny, epoch).map_err(|e| {
                d.call_error = e as u64;
                Fault::Guard
            })?;
            d.cache(&s);
            d.site = Site::DenyMetadataReply;
            if s.phase != 11 || s.error != 0 || s.irq_seen != 0 || s.epoch != epoch {
                return Err(Fault::Guard);
            }
            d.site = Site::DenyAudit;
            d.audit(&s.before, &s.observed)?;
            final_snapshot = Some(s);
            break;
        }
        d.site = Site::DenyPhase;
        if phase >= abi::PHASE_FAULT_RETAINED {
            return Err(Fault::Guard);
        }
    }
    final_snapshot.ok_or(Fault::Polls)
}
#[cfg(test)]
mod tests;
