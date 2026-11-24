// SPDX-License-Identifier: GPL-2.0-only
//! Initial-boot SID2 deny only. No power, DMA mapping, wake or reclaim API.
mod admission;
mod bootstrap;
mod control;
mod core;
mod native;
mod empty;
mod empty_bridge;
mod empty_guard;
mod fresh;
mod guard_control;
#[cfg(feature="audit-test")]
mod empty_fixture;
#[cfg(feature="audit-test")]
pub(crate) use empty_fixture::run as audit_empty_custody;
use crate::{object::{Entry, Object}, platform::owner::ProcessEvent, process::Process};
use alloc::sync::Arc;
pub(crate) use bootstrap::resources;
use dross_abi::{Error, sio_admac_deny as abi};
pub(crate) use native::{handle_fault, kernel_mmio_owned, owns_irq};
pub(crate) fn home() -> Result<(), Error> {
    control::Controller::<native::Native>::home()
}
pub(crate) fn request(p: &Arc<Process>, h: u32, op: u64, epoch: u64) -> Result<u64, Error> {
    home()?;
    native::controller()
        .ok_or(Error::NotSupported)?
        .request(p, h, op, epoch)
}
pub(crate) fn query(p: &Arc<Process>, h: u32, epoch: u64) -> Result<abi::Snapshot, Error> {
    home()?;
    native::controller()
        .ok_or(Error::NotSupported)?
        .query(p, h, epoch)
}
pub(crate) fn handle_closed(p: &Process, h: u32, e: &Entry) -> Result<(), Error> {
    match &e.object {
        Object::Channel(_) => empty::ROOT.handle_closed(p, h, e),
        Object::Resource(_) => {
            if let Some(c) = native::controller() {
                c.handle_closed(p, h, e);
            }
        }
        _ => {}
    }
    Ok(())
}

pub(crate) fn process_event(p: &Process, event: ProcessEvent) {
    match event {
        ProcessEvent::Dying | ProcessEvent::LastThreadExited => {
            if let Some(c) = native::controller() {
                c.process_dying(p);
            }
        }
    }
}

pub(crate) fn guard(p:&Arc<Process>,r:dross_abi::sio_admac_guard::Request)->Result<dross_abi::sio_admac_guard::Reply,Error>{
    home()?;native::controller().ok_or(Error::NotSupported)?.guard_request(p,r).map_err(|f|match f {
        empty_guard::Fault::Binding=>Error::AccessDenied,empty_guard::Fault::Clock|empty_guard::Fault::Deadline=>Error::TimedOut,
        empty_guard::Fault::Closed=>Error::PeerClosed,_=>Error::Busy})
}
pub(crate) fn guard_output_failed(){if let Some(c)=native::controller(){c.guard_output_failed();}}
