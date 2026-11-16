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

/// Physical ranges `MEM_PHYSICAL` never hands out: IOMMU register windows and, through ECAM (segment 0), the
/// configuration page of the AMD IOMMU's own PCI function. The Deck's LPC function (`pm::platform_owned_bdf`)
/// stays mappable: AML in acpid changes its decode and LDRQ0 through trusted ECAM fields, which is why the LPC
/// owner rechecks its proof after `_PTS` (PM.md, "Exact Deck LPC owner").
static REGISTERS: Mutex<alloc::vec::Vec<(u64, u64)>> = Mutex::new(alloc::vec::Vec::new());
static ECAM: Mutex<alloc::vec::Vec<(u64, u8, u8)>> = Mutex::new(alloc::vec::Vec::new());

fn reserve_registers(base: u64, len: u64) {
    REGISTERS.lock().push((base, len));
}

/// Whether the kernel keeps this PCI function: no DMA domain for it goes to userspace.
pub fn bdf_kernel_owned(bdf: u16) -> bool {
    kernel_owned_bdf() == Some(bdf) || crate::pm::platform_owned_bdf() == Some(bdf)
}

/// Whether `phys..phys + size` overlaps an IOMMU's registers or the IOMMU function's configuration page.
pub fn kernel_mmio_owned(phys: u64, size: u64) -> bool {
    let Some(end) = phys.checked_add(size) else { return true };
    let overlaps = |base: u64, len: u64| phys < base.saturating_add(len) && end > base;
    if REGISTERS.lock().iter().any(|&(base, len)| overlaps(base, len)) {
        return true;
    }
    let Some(bdf) = kernel_owned_bdf() else { return false };
    let bus = (bdf >> 8) as u8;
    ECAM.lock().iter().any(|&(base, first, last)| {
        (first..=last).contains(&bus) && overlaps(base + (((bus - first) as u64) << 20 | ((bdf & 0xff) as u64) << 12), 4096)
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
/// Whether device MSIs go through the IOMMU's interrupt remapping (AMD-Vi with an IOAPIC in IVRS, or VT-d with
/// ECAP.IR and QI): a device can then raise only the vectors given to it.
pub fn interrupt_remapping() -> bool {
    if amd::present() { amd::interrupt_remapping() } else { intel::interrupt_remapping() }
}

/// A remapping entry delivering `vector` to `apic_id` for MSIs from requester `bdf`: its index and the MSI
/// address and data the device must send.
pub fn remap_msi(bdf: u16, apic_id: u32, vector: u8) -> Result<(u16, u64, u32), Error> {
    if amd::present() {
        amd::remap_msi(bdf, apic_id, vector).map(|index| (index, 0xfee0_0000, index as u32))
    } else {
        intel::remap_msi(bdf, apic_id, vector)
    }
}

/// The source an I/O APIC's interrupts are remapped by, if they are: VT-d remaps them (the entry names a remapping
/// entry); AMD-Vi passes them through (amd.rs keeps the I/O APIC's device ID at IV=0).
pub fn ioapic_source(id: u8) -> Option<u16> {
    if amd::present() { None } else { intel::ioapic_source(id) }
}

/// A remapping entry for a wired line from I/O APIC `source` (VT-d only); freed with `unmap_msi`.
pub fn remap_ioapic(source: u16, apic_id: u32, vector: u8, level: bool) -> Result<u16, Error> {
    if amd::present() { Err(Error::NotSupported) } else { intel::remap_ioapic(source, apic_id, vector, level) }
}

pub fn unmap_msi(bdf: u16, index: u16) {
    if amd::present() { amd::unmap_msi(bdf, index) } else { intel::unmap_msi(index) }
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

/// The edu device (00:02.0, bus mastering on) raises MSIs through the remapping table: an allocated entry
/// delivers, an entry it was never given doesn't, and a freed entry stops delivering even once its vector and
/// entry have a new owner (another requester).
#[cfg(feature = "audit-test")]
fn audit_interrupt_remapping(cfg: u64, regs: u64) {
    use crate::{ipc::Notification, irq::Interrupt};
    use alloc::sync::Arc;
    if !interrupt_remapping() || crate::cpu::get(1).is_none() {
        return;
    }
    let read8 = |off: u64| unsafe { ((cfg + off) as *const u8).read_volatile() };
    let mut cap = read8(0x34) as u64 & !3;
    while read8(cap) != 5 {
        cap = read8(cap + 1) as u64 & !3;
        assert!(cap >= 0x40, "edu MSI capability");
    }
    let control = (cfg + cap + 2) as *mut u16;
    let old_control = unsafe { control.read_volatile() };
    let data = cfg + cap + if old_control & 0x80 != 0 { 12 } else { 8 };
    let old_address = unsafe { ((cfg + cap + 4) as *const u32).read_volatile() };
    // Delivered to an idle AP: this CPU runs the audit with interrupts off.
    let signalled = |n: &Notification| {
        let deadline = crate::time::now_ns() + 100_000_000;
        loop {
            if let Ok(bits) = n.wait(0) {
                return bits != 0;
            }
            if crate::time::now_ns() >= deadline {
                return false;
            }
            core::hint::spin_loop();
        }
    };
    let raise = |address: u64, value: u32| unsafe {
        ((cfg + cap + 4) as *mut u32).write_volatile(address as u32);
        ((data) as *mut u16).write_volatile(value as u16);
        ((regs + 0x60) as *mut u32).write_volatile(1);
    };
    let lower = || unsafe { ((regs + 0x64) as *mut u32).write_volatile(1) };
    let first = Arc::new(Notification::new().unwrap());
    let irq = Interrupt::msi(1, first.clone(), 1, Some(0x10)).expect("edu remapped MSI");
    unsafe {
        if old_control & 0x80 != 0 {
            ((cfg + cap + 8) as *mut u32).write_volatile(0);
        }
        control.write_volatile(old_control & !(7 << 4) | 1);
    }
    // The next entry, which nothing was given: AMD-Vi indexes by data, VT-d by the address's handle.
    let (unallocated_address, unallocated_data) = if irq.msi_address & 1 << 4 == 0 {
        (irq.msi_address, irq.msi_data + 1)
    } else {
        (irq.msi_address + (1 << 5), irq.msi_data)
    };
    raise(irq.msi_address, irq.msi_data);
    assert!(signalled(&first), "remapped edu MSI not delivered");
    lower();
    raise(unallocated_address, unallocated_data);
    assert!(!signalled(&first), "MSI through an unallocated remapping entry delivered");
    lower();
    let freed = (irq.msi_address, irq.msi_data);
    drop(irq);
    let second = Arc::new(Notification::new().unwrap());
    // Any other requester the IOMMU will remap for (AMD-Vi: one that could hold a domain).
    let reuse = (0x11..=0xffffu16).find_map(|bdf| Interrupt::msi(1, second.clone(), 1, Some(bdf)).ok())
        .expect("second remapped MSI");
    raise(freed.0, freed.1);
    assert!(!signalled(&second) && !signalled(&first), "MSI delivered through a freed remapping entry");
    lower();
    drop(reuse);
    unsafe { control.write_volatile(old_control) };
    unsafe { ((cfg + cap + 4) as *mut u32).write_volatile(old_address) };
    crate::println!("iommu: remapped MSI delivered; unallocated and freed entries refused");
}

/// The edu device's configuration and registers, bus mastering on, under QEMU.
#[cfg(feature = "audit-test")]
fn edu(acpi: &Acpi) -> Option<(u64, u64)> {
    if !crate::cpu::Features::detect().hypervisor {
        return None;
    }
    let phys = acpi.mcfg.as_ref().and_then(|t| acpi::mcfg::ranges(t).ok())?.next()?.function(0, 2, 0)?;
    let cfg = crate::mem::map_mmio(phys, 4096);
    // SAFETY: QEMU's edu function, owned by this audit before init starts.
    unsafe {
        if (cfg as *const u32).read_volatile() != 0x11e8_1234 {
            return None;
        }
        let bar = ((cfg + 0x10) as *const u32).read_volatile() as u64 & !15;
        let command = (cfg + 4) as *mut u16;
        command.write_volatile(command.read_volatile() | 6);
        Some((cfg, crate::mem::map_mmio(bar, 4096)))
    }
}

#[cfg(feature = "audit-test")]
pub fn audit_test(acpi: &Acpi) {
    if amd::present() {
        amd::audit_test(acpi);
    } else {
        intel::audit_test();
        if let Some((cfg, regs)) = edu(acpi) {
            audit_interrupt_remapping(cfg, regs);
        }
    }
    // Last: its 65,000 page allocations move the frame allocator's cursor, and the edu device in the AMD
    // tests only reaches the low 256 MiB.
    if present() {
        audit_domain_ids();
    }
}
