//! Device DMA domains. Intel VT-d and AMD-Vi share the native capability API.
#[path = "iommu/amd.rs"]
mod amd;
#[path = "iommu/intel.rs"]
mod intel;

use crate::{firmware::Acpi, memory::Memory};
use alloc::sync::Arc;
use dross_abi::Error;

pub fn init(acpi: &Acpi) {
    if acpi.dmar.is_some() {
        intel::init(acpi);
    } else if acpi.ivrs.is_some() {
        amd::init(acpi);
    } else {
        crate::println!("iommu: no DMAR or IVRS table, DMA is not remapped");
    }
}

pub fn present() -> bool {
    intel::present() || amd::present()
}

pub fn kernel_owned_bdf() -> Option<u16> {
    amd::controller_bdf()
}

/// # Safety
/// Every device must be quiesced with bus mastering off and the other CPUs
/// parked. No domain operation may run until resume_for_pm completes.
pub unsafe fn suspend_for_pm() -> Result<(), Error> {
    if !amd::present() { return Err(Error::NotFound); }
    unsafe { amd::suspend() }
}

/// # Safety
/// Called before restoring any device bus mastering or releasing parked CPUs.
/// An error requires retaining every domain and device allocation.
pub unsafe fn resume_for_pm() -> Result<(), Error> {
    if !amd::present() { return Err(Error::NotFound); }
    unsafe { amd::resume() }
}
pub fn fault_interrupt() {
    if amd::present() {
        amd::fault_interrupt();
    } else {
        intel::fault_interrupt();
    }
}

pub enum Domain {
    Intel(intel::Domain),
    Amd(amd::Domain),
}

impl Domain {
    pub fn new() -> Result<Self, Error> {
        if amd::present() {
            amd::Domain::new().map(Self::Amd)
        } else {
            intel::Domain::new().map(Self::Intel)
        }
    }
    pub fn attach(&self, bdf: u16) -> Result<(), Error> {
        match self {
            Self::Intel(d) => d.attach(bdf),
            Self::Amd(d) => d.attach(bdf),
        }
    }
    pub fn map(
        &self,
        memory: Arc<Memory>,
        offset: u64,
        len: u64,
        iova: u64,
        flags: u64,
    ) -> Result<(), Error> {
        match self {
            Self::Intel(d) => d.map(memory, offset, len, iova, flags),
            Self::Amd(d) => d.map(memory, offset, len, iova, flags),
        }
    }
    pub fn unmap(&self, iova: u64, len: u64) -> Result<(), Error> {
        match self {
            Self::Intel(d) => d.unmap(iova, len),
            Self::Amd(d) => d.unmap(iova, len),
        }
    }
}

#[cfg(feature = "audit-test")]
pub fn audit_test(acpi: &Acpi) {
    if amd::present() {
        amd::audit_test(acpi);
    } else {
        intel::audit_test();
    }
}
