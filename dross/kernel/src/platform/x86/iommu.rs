//! Device DMA domains. Intel VT-d and AMD-Vi share the native capability API.
#[path = "iommu/amd.rs"]
mod amd;
#[path = "iommu/intel.rs"]
mod intel;

use crate::{firmware::Acpi, memory::Memory};
use alloc::sync::Arc;
use dross_abi::Error;
use spin::Mutex;

/// Domain IDs in use. ID 0 stays reserved: VT-d with caching mode reserves it,
/// and both drivers use it for "no domain".
struct DomainIds {
    used: [u64; 1024],
    limit: u32,
}
static DOMAIN_IDS: Mutex<DomainIds> = Mutex::new(DomainIds { used: [0; 1024], limit: 0 });

/// Called once by the active backend with the number of IDs its hardware supports.
fn set_domain_ids(count: u32) {
    DOMAIN_IDS.lock().limit = count.min(1 << 16);
}

fn alloc_domain_id() -> Result<u16, Error> {
    let mut ids = DOMAIN_IDS.lock();
    for id in 1..ids.limit {
        let (word, bit) = (id as usize / 64, id % 64);
        if ids.used[word] & 1 << bit == 0 {
            ids.used[word] |= 1 << bit;
            return Ok(id as u16);
        }
    }
    Err(Error::NoResources)
}

/// A device write to the MSI window is an interrupt request, and AMD-Vi
/// treats the HyperTransport range as interrupts and system management, so
/// neither may ever reach memory through a domain.
fn reserved_iova(iova: u64, len: u64, hypertransport: bool) -> bool {
    let end = iova.saturating_add(len);
    let overlaps = |r: core::ops::Range<u64>| iova < r.end && end > r.start;
    overlaps(dross_abi::dma::MSI_WINDOW) || hypertransport && overlaps(dross_abi::dma::HYPERTRANSPORT)
}

/// Only after every cached translation tagged with `id` has been invalidated.
fn free_domain_id(id: u16) {
    let mut ids = DOMAIN_IDS.lock();
    let (word, bit) = (id as usize / 64, id % 64);
    assert!(ids.used[word] & 1 << bit != 0, "domain ID {id} freed twice");
    ids.used[word] &= !(1 << bit);
}

/// Physical ranges `MEM_PHYSICAL` never hands out: IOMMU register windows. With the configuration pages of
/// kernel-owned PCI functions (found through ECAM, segment 0) they make up `kernel_mmio_owned`.
static REGISTERS: Mutex<alloc::vec::Vec<(u64, u64)>> = Mutex::new(alloc::vec::Vec::new());
static ECAM: Mutex<alloc::vec::Vec<(u64, u8, u8)>> = Mutex::new(alloc::vec::Vec::new());

fn reserve_registers(base: u64, len: u64) {
    REGISTERS.lock().push((base, len));
}

/// Whether the kernel keeps this PCI function: neither its configuration space nor DMA domain go to userspace.
pub fn bdf_kernel_owned(bdf: u16) -> bool {
    kernel_owned_bdf() == Some(bdf) || crate::pm::platform_owned_bdf() == Some(bdf)
}

/// Whether `phys..phys + size` overlaps an IOMMU's registers or a kernel-owned function's configuration page.
pub fn kernel_mmio_owned(phys: u64, size: u64) -> bool {
    let Some(end) = phys.checked_add(size) else { return true };
    let overlaps = |base: u64, len: u64| phys < base.saturating_add(len) && end > base;
    if REGISTERS.lock().iter().any(|&(base, len)| overlaps(base, len)) {
        return true;
    }
    let ecam = ECAM.lock();
    [kernel_owned_bdf(), crate::pm::platform_owned_bdf()].into_iter().flatten().any(|bdf| {
        let bus = (bdf >> 8) as u8;
        ecam.iter().any(|&(base, first, last)| {
            (first..=last).contains(&bus) && overlaps(base + (((bus - first) as u64) << 20 | ((bdf & 0xff) as u64) << 12), 4096)
        })
    })
}

pub fn init(acpi: &Acpi) {
    if let Some(ranges) = acpi.mcfg.as_ref().and_then(|t| acpi::mcfg::ranges(t).ok()) {
        ECAM.lock().extend(ranges.filter(|r| r.segment == 0).map(|r| (r.base, r.start_bus, r.end_bus)));
    }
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
/// Whether device MSIs are translated through per-device tables (AMD-Vi with an IOAPIC in IVRS).
pub fn interrupt_remapping() -> bool {
    amd::present() && amd::interrupt_remapping()
}

/// See amd::remap_msi: the MSI data `bdf` must send to raise `vector` on `apic_id`.
pub fn remap_msi(bdf: u16, apic_id: u32, vector: u8) -> Result<u16, Error> {
    amd::remap_msi(bdf, apic_id, vector)
}

pub fn unmap_msi(bdf: u16, index: u16) {
    amd::unmap_msi(bdf, index)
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
    #[cfg(feature = "audit-test")]
    fn id(&self) -> u16 {
        match self {
            Self::Intel(d) => d.id,
            Self::Amd(d) => d.id,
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

/// IDs come back after teardown: more domains than the 16-bit ID space come
/// and go, and the same lowest free ID is handed out again.
#[cfg(feature = "audit-test")]
fn audit_domain_ids() {
    let first = Domain::new().expect("first audit domain");
    let id = first.id();
    drop(first);
    for _ in 0..(1 << 16) + 16 {
        drop(Domain::new().expect("domain IDs leaked"));
    }
    assert_eq!(Domain::new().expect("domain after churn").id(), id, "domain ID not reused");
    crate::println!("iommu: {} domains created and freed, IDs reused", (1 << 16) + 18);
}

#[cfg(feature = "audit-test")]
pub fn audit_test(acpi: &Acpi) {
    if amd::present() {
        amd::audit_test(acpi);
    } else {
        intel::audit_test();
    }
    // Last: its 65,000 page allocations move the frame allocator's cursor, and the edu device in the AMD
    // tests only reaches the low 256 MiB.
    if present() {
        audit_domain_ids();
    }
}
