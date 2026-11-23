// SPDX-License-Identifier: GPL-2.0-or-later
mod config;
mod core;
mod native;
mod owner;
mod trace;
mod fault;
mod cold_boundary;
mod cold_native;
mod cold_control;
#[cfg(feature="cold-progress-fixture")]
pub(crate) mod progress_fixture;
mod cold_topology;
mod cold_passive;
pub(crate) use native::{cold_request,cold_progress};
mod bootstrap;
mod capsule;
pub(crate) use core::SCOPE;
pub(crate) use native::{View,present,kernel_mmio_owned,bdf_kernel_owned,owns_irq,msi_scope,handle_fault,dependent};
pub(crate) use bootstrap::resources;

use crate::{object::{Entry, Object}, platform::owner::ProcessEvent, process::Process};
use dross_abi::Error;

pub(crate) fn handle_closed(p: &Process, slot: u32, entry: &Entry) -> Result<(), Error> {
    match &entry.object {
        Object::Resource(_) => native::cold_handle_closed(p, slot, entry),
        Object::Domain(domain) => domain.close_for(p),
        _ => {}
    }
    Ok(())
}

pub(crate) fn process_event(p: &Process, event: ProcessEvent) {
    // Cold owners close and retain. A live view only detaches so a transferred
    // handle can be adopted. The backend tests for zero threads independently
    // before treating a dependent as gone.
    match event {
        ProcessEvent::Dying | ProcessEvent::LastThreadExited => native::process_dying(p),
    }
}
