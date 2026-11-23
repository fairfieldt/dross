//! Explicit events for platform owners. The backend validates the exact
//! binding and performs its fixed transition.
use alloc::sync::Arc;
use crate::{iommu::Domain, memory::Memory, object::Entry, process::Process};
use dross_abi::Error;

#[derive(Clone, Copy)]
pub(crate) enum ProcessEvent {
    Dying,
    LastThreadExited,
}

#[cfg(target_arch = "aarch64")]
mod arm {
    use super::*;
    use crate::{board::{audio_cutoff, pcie_dma, pmgr_owner, sio_admac_deny}, object::Object, resource::Kind};

    type Close = fn(&Process, u32, &Entry) -> Result<(), Error>;

    struct Owner {
        watches: fn(&Object) -> bool,
        close: Close,
        process: Option<fn(&Process, ProcessEvent)>,
    }

    const OWNERS: &[Owner] = &[
        Owner {
            watches: |o| matches!(o, Object::Resource(r) if r.kind == Kind::AudioCutoff),
            close: audio_cutoff::handle_closed,
            process: Some(audio_cutoff::process_event),
        },
        Owner {
            watches: |o| matches!(o, Object::Channel(_))
                || matches!(o, Object::Resource(r) if r.kind == Kind::SioAdmacDeny),
            close: sio_admac_deny::handle_closed,
            process: Some(sio_admac_deny::process_event),
        },
        Owner {
            watches: |o| matches!(o, Object::Resource(r) if r.kind == Kind::Physical),
            close: pmgr_owner::closed,
            process: None,
        },
        Owner {
            watches: |o| matches!(o, Object::Domain(d) if d.retained_pcie())
                || matches!(o, Object::Resource(r) if r.kind == Kind::PcieColdDeny),
            close: pcie_dma::handle_closed,
            process: Some(pcie_dma::process_event),
        },
    ];

    pub(super) fn handle_closed(p: &Process, id: u32, entry: &Entry) -> Result<(), Error> {
        let mut result = Ok(());
        for owner in OWNERS {
            if (owner.watches)(&entry.object) {
                // A failed cutoff does not skip the remaining teardown.
                result = result.and((owner.close)(p, id, entry));
            }
        }
        result
    }

    pub(super) fn process_event(p: &Process, event: ProcessEvent) {
        for owner in OWNERS {
            if let Some(process) = owner.process {
                process(p, event);
            }
        }
    }
}

/// Only an explicit close enters this path. Run it after slot removal but
/// before compaction, IPC cleanup, or dropping the removed entry.
pub(crate) fn handle_closed(p: &Process, id: u32, entry: &Entry) -> Result<(), Error> {
    #[cfg(target_arch = "aarch64")]
    return arm::handle_closed(p, id, entry);
    #[cfg(not(target_arch = "aarch64"))]
    { let _ = (p, id, entry); Ok(()) }
}

/// Called outside the task and handle locks, before teardown releases backing.
pub(crate) fn process_event(p: &Process, event: ProcessEvent) {
    #[cfg(target_arch = "aarch64")]
    arm::process_event(p, event);
    #[cfg(not(target_arch = "aarch64"))]
    let _ = (p, event);
}

/// A platform owner can supply a restricted Memory entry after the usual
/// physical resource, extent and reservation checks have succeeded.
pub(crate) fn derive_physical(
    p: &Arc<Process>, slot: u32, physical: u64, bytes: u64,
) -> Result<Option<Entry>, Error> {
    #[cfg(target_arch = "aarch64")]
    return crate::board::pmgr_owner::map(p, slot, physical, bytes);
    #[cfg(not(target_arch = "aarch64"))]
    { let _ = (p, slot, physical, bytes); Ok(None) }
}

/// Check the destination process and the rights ceiling before installing or
/// replacing a mapping. Protection changes remain bounded by that ceiling.
pub(crate) fn authorize_mapping(
    target: &Arc<Process>, memory: &Memory, held: u32,
) -> Result<(), Error> {
    #[cfg(target_arch = "aarch64")]
    return crate::board::pmgr_owner::permit_mapping(target, memory, held);
    #[cfg(not(target_arch = "aarch64"))]
    { let _ = (target, memory, held); Ok(()) }
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn platform_domain_entry(domain: Arc<Domain>) -> Entry {
    use crate::object::Object;
    use dross_abi::rights;

    if domain.retained_pcie() {
        // The single view can move to the next run. Adoption still requires
        // a detached or dead owner and is checked by the view itself.
        Entry::with_rights(Object::Domain(domain), rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER)
    } else {
        Entry::new(Object::Domain(domain))
    }
}

/// Map after handle and range authority checks. A retained PCIe view requires
/// existing contiguous backing and authenticates its process in the backend;
/// it must reach that check without faulting pages or making private copies.
pub(crate) fn map_dma(
    p: &Arc<Process>, domain: &Domain, memory: Arc<Memory>,
    offset: u64, bytes: u64, iova: u64, flags: u64,
) -> Result<(), Error> {
    #[cfg(target_arch = "aarch64")]
    let prepare = !domain.retained_pcie();
    #[cfg(not(target_arch = "aarch64"))]
    let prepare = true;
    if prepare {
        memory.fault_in(offset, bytes)?;
        if flags & dross_abi::dma::WRITE != 0 {
            memory.ensure_private(offset, bytes)?;
        }
    }
    #[cfg(target_arch = "aarch64")]
    return domain.map_for(p, memory, offset, bytes, iova, flags);
    #[cfg(not(target_arch = "aarch64"))]
    { let _ = p; domain.map(memory, offset, bytes, iova, flags) }
}
