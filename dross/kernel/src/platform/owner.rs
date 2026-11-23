//! Explicit events for platform owners. The backend validates the exact
//! binding and performs its fixed transition.
use crate::{iommu::Domain, memory::Memory, object::Entry, process::Process};
use alloc::sync::Arc;
use dross_abi::Error;

#[derive(Clone, Copy)]
pub(crate) enum ProcessEvent {
    Dying,
    LastThreadExited,
}

#[cfg(target_arch = "aarch64")]
mod arm {
    use super::*;
    use crate::{
        board::{audio_cutoff, pcie_dma, pmgr_owner, sio_admac_deny},
        object::Object,
        resource::Kind,
    };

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
            watches: |o| {
                matches!(o, Object::Channel(_))
                    || matches!(o, Object::Resource(r) if r.kind == Kind::SioAdmacDeny)
            },
            close: sio_admac_deny::handle_closed,
            process: Some(sio_admac_deny::process_event),
        },
        Owner {
            watches: |o| matches!(o, Object::Resource(r) if r.kind == Kind::Physical),
            close: pmgr_owner::closed,
            process: None,
        },
        Owner {
            watches: |o| {
                matches!(o, Object::Domain(d) if d.retained_pcie())
                    || matches!(o, Object::Resource(r) if r.kind == Kind::PcieColdDeny)
            },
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
    {
        let _ = (p, id, entry);
        Ok(())
    }
}

/// Called outside the task and handle locks, before teardown releases backing.
pub(crate) fn process_event(p: &Process, event: ProcessEvent) {
    #[cfg(target_arch = "aarch64")]
    arm::process_event(p, event);
    #[cfg(not(target_arch = "aarch64"))]
    let _ = (p, event);
}

/// The process can no longer issue requests. Prove or retain its kept DMA
/// domains while the backing and associated power leases are still held.
pub(crate) fn threads_gone(p: &Process) {
    #[cfg(target_arch = "aarch64")]
    {
        crate::iommu::process_gone(p);
        crate::board::qcom_power::process_gone(p);
    }
    #[cfg(not(target_arch = "aarch64"))]
    let _ = p;
}

/// Reserved control windows cannot be reached through a broad physical grant.
pub(crate) fn physical_reserved(physical: u64, bytes: u64) -> bool {
    if crate::pm::configuration_mmio_owned(physical, bytes)
        || crate::iommu::kernel_mmio_owned(physical, bytes)
    {
        return true;
    }
    #[cfg(target_arch = "aarch64")]
    return crate::board::qcom_power::kernel_mmio_owned(physical, bytes)
        || crate::board::finite_watchdog_mmio_owned(physical, bytes)
        || crate::board::adsp_inventory_mmio_owned(physical, bytes)
        || crate::board::qcom_pmic::kernel_mmio_owned(physical, bytes)
        || crate::board::qcom_adsp_start::kernel_mmio_owned(physical, bytes);
    #[cfg(not(target_arch = "aarch64"))]
    false
}

/// A platform owner can supply a restricted Memory entry after the usual
/// physical resource, extent and reservation checks have succeeded.
pub(crate) fn derive_physical(
    p: &Arc<Process>,
    slot: u32,
    physical: u64,
    bytes: u64,
    writable: bool,
) -> Result<Option<Entry>, Error> {
    #[cfg(target_arch = "aarch64")]
    {
        crate::board::qcom_power::authorize_mmio(p, physical, bytes, writable)?;
        crate::board::pmgr_owner::map(p, slot, physical, bytes)
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let _ = (p, slot, physical, bytes, writable);
        Ok(None)
    }
}

/// Check the destination process and the rights ceiling before installing or
/// replacing a mapping. Protection changes remain bounded by that ceiling.
pub(crate) fn authorize_mapping(
    target: &Arc<Process>,
    memory: &Memory,
    held: u32,
) -> Result<(), Error> {
    #[cfg(target_arch = "aarch64")]
    return crate::board::pmgr_owner::permit_mapping(target, memory, held);
    #[cfg(not(target_arch = "aarch64"))]
    {
        let _ = (target, memory, held);
        Ok(())
    }
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn platform_domain(p: &Arc<Process>, group: u64) -> Result<Entry, Error> {
    use crate::{
        board::{qcom_power, qcom_wlan},
        iommu::PlatformPowerProfile,
        object::Object,
    };
    use dross_abi::rights;

    match crate::iommu::platform_power_profile(group)? {
        Some(PlatformPowerProfile::Ufs) => qcom_power::require_ufs_owner(p)?,
        Some(PlatformPowerProfile::Gpu) => qcom_power::require_gpu_owner(p)?,
        Some(PlatformPowerProfile::Usb) => qcom_power::require_usb_owner(p)?,
        Some(PlatformPowerProfile::Wlan) => qcom_wlan::wlan_ready()?,
        None => {}
    }
    let domain = Domain::platform_for(p, group)?;
    let entry = if domain.retained_pcie() {
        // The single view can move to the next run. Adoption still requires
        // a detached or dead owner and is checked by the view itself.
        Entry::with_rights(
            Object::Domain(domain),
            rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER,
        )
    } else {
        Entry::new(Object::Domain(domain))
    };
    Ok(entry)
}

/// A kept domain may outlive its current holder. Both mapping and unmapping
/// require that holder even when the caller has a domain handle.
pub(crate) fn authorize_dma_mapping(p: &Process, domain: &Domain) -> Result<(), Error> {
    #[cfg(target_arch = "aarch64")]
    if !domain.held_by(p) {
        return Err(Error::AccessDenied);
    }
    #[cfg(not(target_arch = "aarch64"))]
    let _ = (p, domain);
    Ok(())
}

/// Map after handle and range authority checks. A retained PCIe view requires
/// existing contiguous backing and authenticates its process in the backend;
/// it must reach that check without faulting pages or making private copies.
pub(crate) fn map_dma(
    p: &Arc<Process>,
    domain: &Domain,
    memory: Arc<Memory>,
    offset: u64,
    bytes: u64,
    iova: u64,
    flags: u64,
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
    {
        let _ = p;
        domain.map(memory, offset, bytes, iova, flags)
    }
}
