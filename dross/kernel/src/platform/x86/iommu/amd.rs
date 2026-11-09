//! AMD-Vi v1 DMA domains. Register facts checked against Linux at
//! 5619b098e2fb (drivers/iommu/amd) and AMD IOMMU specification 48882.
//! New Rust implementation; Linux code is not linked or copied into the kernel.
//!
//! Initial support is one segment-zero unit, four-level 4 KiB mappings, coherent
//! tables, synchronous command completion and PCI MSI event logging. Firmware
//! reserved-memory requirements fail closed during init. Shared alias groups and
//! firmware-only requesters remain blocked and cannot receive PCI DMA domains.

use crate::{firmware::Acpi, mem, memory::Memory, println};
use acpi::ivrs::{Block, Hardware, Ivrs};
use alloc::{collections::BTreeMap, sync::Arc, vec::Vec};
use core::{
    cell::Cell,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};
use dross_abi::{Error, dma};
use spin::Mutex;
use x86_64::instructions::interrupts::without_interrupts;

const PAGE: u64 = 4096;
const ADDRESS: u64 = 0x000f_ffff_ffff_f000;
const READ: u64 = 1 << 61;
const WRITE: u64 = 1 << 62;
const LEVELS: u32 = 4;
const DEVICE_TABLE: usize = 0;
const COMMAND_BASE: usize = 8;
const EVENT_BASE: usize = 0x10;
const CONTROL: usize = 0x18;
const EXCLUSION: usize = 0x20;
const FEATURES: usize = 0x30;
const COMMAND_HEAD: usize = 0x2000;
const COMMAND_TAIL: usize = 0x2008;
const EVENT_HEAD: usize = 0x2010;
const EVENT_TAIL: usize = 0x2018;
const STATUS: usize = 0x2020;
const CONTROL_EVENT_LOG: u64 = 1 << 2;
const CONTROL_EVENT_INT: u64 = 1 << 3;
const EVENT_OVERFLOW: u64 = 1 << 0;
const EVENT_INTERRUPT: u64 = 1 << 1;
const EVENT_LOG_RUN: u64 = 1 << 3;
/// Interrupt remapping (DTE bits 191:128 as word 2): IV, a 256-entry table (IntTabLen 8), the table's
/// address (bits 51:6) and IntCtl. IntCtl 0 aborts fixed and arbitrated interrupts, 2 remaps them.
const DTE_IV: u64 = 1;
const DTE_INT_TABLE_256: u64 = 8 << 1;
const DTE_INT_TABLE: u64 = 0x000f_ffff_ffff_ffc0;
const DTE_INT_REMAP: u64 = 2 << 60;
/// The firmware's INIT, ExtInt, NMI and LINT0/1 pass bits, kept in word 2.
const DTE_INT_PASS: u64 = 7 << 56 | 3 << 62;
/// Legacy (32-bit) table entries; the MSI data is the index, and with 256 entries its delivery-mode bits
/// 10:8 are zero (fixed).
const IRT_ENTRIES: u16 = 256;
/// At most this many device events are printed per window; the rest are counted.
const EVENT_LOG_BURST: u32 = 16;
const EVENT_LOG_WINDOW_NS: u64 = 1_000_000_000;

struct Unit {
    bdf: u16,
    regs: u64,
    devices: u64,
    commands: u64,
    events: u64,
    completion: u64,
    tail: Cell<u64>,
    sequence: Cell<u64>,
    covered: Vec<bool>,
    msi: Cell<Option<EventMsi>>,
    saved_control: Cell<Option<u64>>,
    features: u64,
    log_window: Cell<u64>,
    logged: Cell<u32>,
    suppressed: Cell<u64>,
    /// Requester IDs whose interrupts pass through untranslated (IV=0): firmware-only and interrupt-source
    /// IDs (IOAPIC, HPET) and the IOMMU itself. Every other ID has IV=1.
    special: Vec<bool>,
    remap: bool,
    tables: BTreeMap<u16, RemapTable>,
}

/// One device's interrupt remapping table: a page, of which the first `IRT_ENTRIES` entries are used.
struct RemapTable {
    phys: u64,
    used: [u64; IRT_ENTRIES as usize / 64],
}

#[derive(Clone, Copy)]
struct EventMsi { config: u64, cap: u64, control: u16, address: u32, data_offset: u64 }

static UNIT: Mutex<Option<Unit>> = Mutex::new(None);
static PRESENT: AtomicBool = AtomicBool::new(false);
/// Device-originated events seen, whether or not they were printed.
pub static FAULTS: AtomicU64 = AtomicU64::new(0);
static EVENT_RESTARTS: AtomicU64 = AtomicU64::new(0);
static REMAP: AtomicBool = AtomicBool::new(false);

fn table(phys: u64) -> &'static mut [u64; 512] {
    // SAFETY: page-table pages allocated and retained by this driver.
    unsafe { &mut *(mem::virt(phys) as *mut [u64; 512]) }
}

impl Unit {
    fn read(&self, offset: usize) -> u64 {
        // SAFETY: aligned accesses inside the mapped 16 KiB register aperture.
        unsafe { ((self.regs + offset as u64) as *const u64).read_volatile() }
    }
    fn write(&self, offset: usize, value: u64) {
        unsafe { ((self.regs + offset as u64) as *mut u64).write_volatile(value) };
    }
    fn dte(&self, bdf: u16) -> *mut u64 {
        (mem::virt(self.devices) + bdf as u64 * 32) as *mut u64
    }
    fn enqueue(&self, command: [u64; 2]) {
        let tail = self.tail.get();
        let next = (tail + 16) % PAGE;
        let deadline = crate::time::now_ns() + 100_000_000;
        while self.read(COMMAND_HEAD) == next {
            assert!(
                crate::time::now_ns() < deadline,
                "AMD IOMMU command queue stuck"
            );
            core::hint::spin_loop();
        }
        let at = (mem::virt(self.commands) + tail) as *mut u64;
        // SAFETY: UNIT serializes the producer. The ring has space for this entry.
        unsafe {
            at.write_volatile(command[0]);
            at.add(1).write_volatile(command[1]);
            core::arch::asm!("sfence", options(nostack));
        }
        self.tail.set(next);
        self.write(COMMAND_TAIL, next);
    }
    fn sync(&self) {
        let sequence = self
            .sequence
            .get()
            .checked_add(1)
            .expect("AMD command sequence overflow");
        self.sequence.set(sequence);
        self.enqueue([1 << 60 | self.completion | 1, sequence]);
        let deadline = crate::time::now_ns() + 100_000_000;
        let done = mem::virt(self.completion) as *const u64;
        // A timeout must stop the kernel before it can reclaim DMA-reachable memory.
        while unsafe { done.read_volatile() } != sequence {
            assert!(
                crate::time::now_ns() < deadline,
                "AMD IOMMU completion timed out"
            );
            core::hint::spin_loop();
        }
        core::sync::atomic::fence(Ordering::Acquire);
        self.drain_events();
    }
    fn invalidate_device(&self, bdf: u16) {
        self.enqueue([2 << 60 | bdf as u64, 0]);
    }
    fn invalidate_interrupts(&self, bdf: u16) {
        self.enqueue([5 << 60 | bdf as u64, 0]);
    }
    fn invalidate_domain(&self, id: u16) {
        // All pages, including intermediate page-directory entries (S=1, PDE=1).
        self.enqueue([3 << 60 | (id as u64) << 32, 0x7fff_ffff_ffff_f003]);
        self.sync();
    }
    fn drain_events(&self) {
        let mut head = self.read(EVENT_HEAD);
        let tail = self.read(EVENT_TAIL);
        assert!(
            head < PAGE && tail < PAGE && (head | tail) & 15 == 0,
            "bad AMD event offsets"
        );
        while head != tail {
            let at = (mem::virt(self.events) + head) as *const u32;
            let event = unsafe {
                [
                    at.read_volatile(),
                    at.add(1).read_volatile(),
                    at.add(2).read_volatile(),
                    at.add(3).read_volatile(),
                ]
            };
            self.event(event);
            head = (head + 16) % PAGE;
        }
        self.write(EVENT_HEAD, head);
        let status = self.read(STATUS);
        if status & EVENT_OVERFLOW != 0 {
            self.restart_event_log();
        }
        // EventLogInt is write-1-to-clear; the overflow bit was handled above.
        self.write(STATUS, status & EVENT_INTERRUPT);
    }

    /// Classifies one event record (event types in spec 48882's event log). Only the
    /// IOMMU's own command processing can report types 5-7; a hung or rejected
    /// invalidation means mappings may still be live, so DMA backing cannot be
    /// trusted to be unreachable. Every other type is raised by a device
    /// request and is logged at a bounded rate.
    fn event(&self, event: [u32; 4]) {
        let kind = event[1] >> 28;
        let address = event[2] as u64 | (event[3] as u64) << 32;
        if matches!(kind, 5..=7) {
            panic!(
                "AMD IOMMU {} at {address:#x}; retaining DMA backing",
                match kind {
                    5 => "illegal command",
                    6 => "command hardware error",
                    _ => "IOTLB invalidation timeout",
                }
            );
        }
        FAULTS.fetch_add(1, Ordering::Relaxed);
        let now = crate::time::now_ns();
        if now.saturating_sub(self.log_window.get()) >= EVENT_LOG_WINDOW_NS {
            if self.suppressed.get() != 0 {
                println!("iommu: {} more AMD events not logged", self.suppressed.get());
            }
            self.log_window.set(now);
            self.logged.set(0);
            self.suppressed.set(0);
        }
        if self.logged.get() >= EVENT_LOG_BURST {
            self.suppressed.set(self.suppressed.get() + 1);
            return;
        }
        self.logged.set(self.logged.get() + 1);
        let bdf = event[0] as u16;
        println!(
            "iommu: fault: {:02x}:{:02x}.{} {} at iova {:#x}, AMD event {:#x} domain {} flags {:#x}",
            bdf >> 8,
            bdf >> 3 & 31,
            bdf & 7,
            if event[1] & (1 << 21) != 0 {
                "write"
            } else {
                "read"
            },
            address,
            kind,
            event[1] & 0xffff,
            event[1] >> 16 & 0xfff
        );
    }

    /// The unit stops logging once the log fills and sets EventOverflow.
    /// Re-arm it as Linux amd_iommu_restart_log does: disable logging and
    /// its interrupt, clear EventOverflow, then enable both again. The
    /// caller has already consumed every entry, so head equals tail.
    fn restart_event_log(&self) {
        let control = self.read(CONTROL);
        self.write(CONTROL, control & !(CONTROL_EVENT_LOG | CONTROL_EVENT_INT));
        let deadline = crate::time::now_ns() + 100_000_000;
        while self.read(STATUS) & EVENT_LOG_RUN != 0 {
            assert!(crate::time::now_ns() < deadline, "AMD IOMMU event log did not stop");
            core::hint::spin_loop();
        }
        // Every entry was consumed; start the empty log from offset 0 as
        // initialization does, while logging is off.
        self.write(EVENT_HEAD, 0);
        self.write(EVENT_TAIL, 0);
        self.write(STATUS, EVENT_OVERFLOW);
        self.write(CONTROL, control & !CONTROL_EVENT_LOG);
        self.write(CONTROL, control);
        EVENT_RESTARTS.fetch_add(1, Ordering::Relaxed);
        println!("iommu: AMD event log overflowed and was restarted");
    }
}

pub fn present() -> bool {
    PRESENT.load(Ordering::Acquire)
}

fn coverage(h: Hardware<'_>) -> Vec<bool> {
    (0..=u16::MAX).map(|bdf| h.device_policy(bdf).expect("invalid/unsupported IVHD routing").attachable()).collect()
}

pub fn init(acpi: &Acpi) {
    let ivrs = Ivrs::parse(acpi.ivrs.as_ref().unwrap()).expect("bad IVRS");
    let mut selected: Option<Hardware<'_>> = None;
    // Type 10 and type 11 can describe the same unit. Prefer its longer descriptor.
    for block in ivrs.blocks() {
        match block.expect("invalid IVRS block") {
            Block::Hardware(h) => {
                assert_eq!(h.segment, 0, "AMD IOMMU supports only PCI segment zero");
                if let Some(old) = selected {
                    assert!(
                        h.base == old.base && h.bdf == old.bdf,
                        "multiple AMD IOMMUs need routing support"
                    );
                    if h.kind > old.kind {
                        selected = Some(h);
                    }
                } else {
                    selected = Some(h);
                }
            }
            Block::Memory { .. } => panic!("AMD IOMMU firmware reserved DMA regions need support"),
            Block::Other(kind) => panic!("unsupported IVRS block {kind:#x}"),
        }
    }
    let h = selected.expect("IVRS has no IOMMU");
    assert!(
        h.base != 0 && h.base & 0x3fff == 0,
        "unaligned AMD IOMMU base"
    );
    let covered = coverage(h); // Validate all firmware requirements before changing hardware.
    // 16 KiB of control registers, and up to 512 KiB with performance counters (Linux's MMIO_CNTR_CONF_OFFSET).
    super::reserve_registers(h.base, 0x80000);
    let mut u = Unit {
        bdf: h.bdf,
        regs: mem::map_mmio(h.base, 0x4000),
        devices: mem::alloc_zeroed(512, PAGE) - bootinfo::DIRECT_MAP,
        commands: mem::alloc_phys_zeroed(1),
        events: mem::alloc_phys_zeroed(1),
        completion: mem::alloc_phys_zeroed(1),
        tail: Cell::new(0),
        sequence: Cell::new(0),
        covered,
        msi: Cell::new(None),
        saved_control: Cell::new(None),
        features: 0,
        log_window: Cell::new(0),
        logged: Cell::new(0),
        suppressed: Cell::new(0),
        special: (0..=u16::MAX).map(|bdf| h.device_policy(bdf).unwrap().special).collect(),
        remap: h.describes_ioapic(),
        tables: BTreeMap::new(),
    };
    assert_eq!(
        u.read(CONTROL) & 1,
        0,
        "AMD IOMMU already active; firmware takeover needs support"
    );
    let features = u.read(FEATURES);
    u.features=features;
    assert!(features != u64::MAX, "AMD IOMMU MMIO unavailable");
    assert!(
        features & (1 << 6) != 0,
        "AMD IOMMU needs invalidate-all support"
    );
    // V=0 means passthrough on AMD. Retain firmware interrupt/System Management
    // policy while blocking ordinary DMA; protected requester IDs cannot attach.
    // With remapping, every requester a driver could control starts with IV=1 and IntCtl=0: its MSIs are
    // refused until IRQ_MSI gives it a table. IOAPIC, HPET and firmware-only IDs keep IV=0 (their
    // interrupts pass unchanged, as before remapping): the kernel keeps the IOAPIC masked and never
    // delegates those IDs.
    for bdf in 0..=u16::MAX {
        let mut dte = h.device_policy(bdf).unwrap().blocked_dte();
        if u.remap && !u.special[bdf as usize] {
            dte[2] |= DTE_IV;
        }
        for (word, value) in dte.into_iter().enumerate() {
            unsafe { u.dte(bdf).add(word).write_volatile(value) };
        }
    }
    unsafe { core::arch::asm!("sfence", options(nostack)) };
    u.write(CONTROL, 0);
    u.write(EXCLUSION, 0);
    u.write(DEVICE_TABLE, u.devices | 511);
    u.write(COMMAND_BASE, u.commands | 8 << 56);
    u.write(EVENT_BASE, u.events | 8 << 56);
    u.write(COMMAND_HEAD, 0);
    u.write(COMMAND_TAIL, 0);
    u.write(EVENT_HEAD, 0);
    u.write(EVENT_TAIL, 0);
    u.msi.set(Some(enable_event_msi(acpi, h)));
    // Coherent table access, command buffer, event log and event interrupts, then DMA translation.
    u.write(CONTROL, 1 << 10 | 1 << 12 | 1 << 2 | 1 << 3 | 1);
    u.enqueue([8 << 60, 0]);
    for bdf in 0..=u16::MAX {
        // Also invalidate protected/aliased requester IDs, whose initial policy changed.
        u.invalidate_device(bdf);
    }
    u.sync();
    println!(
        "iommu: AMD-Vi at {:#x}, IVHD type {:#x}, 4-level tables, {} covered functions; unattached devices blocked; interrupt remapping {}",
        h.base,
        h.kind,
        u.covered.iter().filter(|v| **v).count(),
        if u.remap { "on" } else { "off (no IOAPIC in IVRS)" }
    );
    REMAP.store(u.remap, Ordering::Release);
    super::set_domain_ids(1 << 16);
    *UNIT.lock() = Some(u);
    PRESENT.store(true, Ordering::Release);
}

fn enable_event_msi(acpi: &Acpi, h: Hardware<'_>) -> EventMsi {
    let ecam = acpi
        .mcfg
        .as_ref()
        .and_then(|t| acpi::mcfg::ranges(t).ok())
        .and_then(|mut rs| {
            rs.find(|r| {
                r.segment == 0
                    && r.function(
                        (h.bdf >> 8) as u8,
                        (h.bdf >> 3 & 31) as u8,
                        (h.bdf & 7) as u8,
                    )
                    .is_some()
            })
        })
        .expect("AMD IOMMU needs ECAM");
    let phys = ecam
        .function(
            (h.bdf >> 8) as u8,
            (h.bdf >> 3 & 31) as u8,
            (h.bdf & 7) as u8,
        )
        .unwrap();
    let base = mem::map_mmio(phys, PAGE);
    assert_eq!(h.info & 31, 0, "AMD IOMMU MSI event message index not zero");
    let apic = crate::cpu::this().apic_id;
    assert!(
        apic <= 255,
        "AMD IOMMU event MSI requires an 8-bit destination"
    );
    // SAFETY: this driver owns the IOMMU's PCI function, not a delegated device.
    unsafe {
        let r8 = |off| ((base + off) as *const u8).read_volatile();
        let mut cap = (r8(0x34) & !3) as u64;
        for _ in 0..48 {
            assert!((0x40..=0xfc).contains(&cap), "no AMD IOMMU MSI capability");
            if r8(cap) == 5 {
                let ctrl = (base + cap + 2) as *mut u16;
                let v = ctrl.read_volatile();
                ((base + cap + 4) as *mut u32).write_volatile(0xfee0_0000 | apic << 12);
                let data = if v & 0x80 != 0 {
                    ((base + cap + 8) as *mut u32).write_volatile(0);
                    cap + 12
                } else {
                    cap + 8
                };
                ((base + data) as *mut u16).write_volatile(crate::interrupts::IOMMU_FAULT as u16);
                let control=v & !(7 << 4) | 1;
                ctrl.write_volatile(control);
                return EventMsi{config:base,cap,control,address:0xfee0_0000 | apic << 12,data_offset:data};
            }
            cap = (r8(cap + 1) & !3) as u64;
        }
    }
    panic!("AMD IOMMU MSI capability chain too long");
}

/// The PM owner must have quiesced every DMA engine, disabled device bus
/// mastering and parked the other CPUs. Preserve every DTE, domain root and
/// allocation; firmware must be able to run without the OS translation unit.
pub unsafe fn suspend() -> Result<(), Error> {
    without_interrupts(|| {
        let unit=UNIT.lock();let u=unit.as_ref().ok_or(Error::NotFound)?;
        if u.saved_control.get().is_some(){return Err(Error::Busy);}
        u.sync();
        let control=u.read(CONTROL);
        if control&1==0{return Err(Error::Busy);}
        let msi=u.msi.get().ok_or(Error::NotFound)?;
        unsafe{((msi.config+msi.cap+2) as *mut u16).write_volatile(msi.control&!1);}
        // Stop command fetch before event logging, then translation. All
        // backing remains pinned even if a controller fails to acknowledge.
        u.write(CONTROL,control&!(1<<12));
        u.write(CONTROL,control&!(1<<12|1<<3|1<<2));
        u.write(CONTROL,control&!(1<<12|1<<3|1<<2|1));
        u.saved_control.set(Some(control));
        let end=crate::time::now_ns()+100_000_000;
        while u.read(STATUS)&0x18!=0 {
            if crate::time::now_ns()>=end{return Err(Error::TimedOut);}
            core::hint::spin_loop();
        }
        println!("iommu: AMD-Vi suspended; device tables and domains retained");
        Ok(())
    })
}

/// Restore translation before any PCI bus master or driver is resumed. A
/// failed restore retains all mappings and leaves devices quiesced.
pub unsafe fn resume() -> Result<(), Error> {
    without_interrupts(|| {
        let unit=UNIT.lock();let u=unit.as_ref().ok_or(Error::NotFound)?;
        let control=u.saved_control.get().ok_or(Error::Busy)?;
        if u.read(FEATURES)!=u.features{return Err(Error::NotFound);}
        u.write(CONTROL,0);
        u.write(EXCLUSION,0);
        u.write(DEVICE_TABLE,u.devices|511);
        u.write(COMMAND_BASE,u.commands|8<<56);
        u.write(EVENT_BASE,u.events|8<<56);
        u.write(COMMAND_HEAD,0);u.write(COMMAND_TAIL,0);u.tail.set(0);
        u.write(EVENT_HEAD,0);u.write(EVENT_TAIL,0);u.write(STATUS,u.read(STATUS)&3);
        let msi=u.msi.get().ok_or(Error::NotFound)?;
        unsafe {
            ((msi.config+msi.cap+2) as *mut u16).write_volatile(msi.control&!1);
            ((msi.config+msi.cap+4) as *mut u32).write_volatile(msi.address);
            if msi.control&0x80!=0 {((msi.config+msi.cap+8) as *mut u32).write_volatile(0);}
            ((msi.config+msi.data_offset) as *mut u16).write_volatile(crate::interrupts::IOMMU_FAULT as u16);
        }
        core::sync::atomic::fence(Ordering::Release);
        u.write(CONTROL,control);
        if u.read(CONTROL)&control!=control || u.read(DEVICE_TABLE)!=u.devices|511 {
            return Err(Error::NotFound);
        }
        // Invalidate-all is required and checked at boot. It covers DTE,
        // translation and interrupt caches while preserving every domain ID.
        u.enqueue([8<<60,0]);u.sync();
        unsafe{((msi.config+msi.cap+2) as *mut u16).write_volatile(msi.control);}
        u.saved_control.set(None);
        println!("iommu: AMD-Vi resumed with original device tables and domains");
        Ok(())
    })
}

pub fn fault_interrupt() {
    // Mapping and invalidation also hold this lock with local interrupts disabled.
    let g = UNIT.lock();
    if let Some(u) = g.as_ref() {
        u.drain_events();
    }
}

/// PCI configuration ownership stays in the kernel even though pcid inventories
/// this function. It must never be delegated or frozen as a peripheral.
pub fn controller_bdf() -> Option<u16> {
    without_interrupts(|| UNIT.lock().as_ref().map(|unit| unit.bdf))
}

/// Whether device MSIs go through per-device remapping tables.
pub fn interrupt_remapping() -> bool {
    REMAP.load(Ordering::Acquire)
}

/// Gives `bdf` a remapping entry that delivers `vector` to `apic_id` (fixed, physical) and returns its index,
/// which is the MSI data the device must send (to address 0xfee00000). Only requesters that may hold a DMA
/// domain qualify; their table is created on first use.
pub fn remap_msi(bdf: u16, apic_id: u32, vector: u8) -> Result<u16, Error> {
    if apic_id > 255 {
        return Err(Error::NotFound);
    }
    without_interrupts(|| {
        let mut g = UNIT.lock();
        let u = g.as_mut().ok_or(Error::NotFound)?;
        if !u.remap || !u.covered[bdf as usize] {
            return Err(Error::NotFound);
        }
        let new = !u.tables.contains_key(&bdf);
        if new {
            let phys = mem::try_alloc_phys_zeroed(1)?;
            u.tables.insert(bdf, RemapTable { phys, used: [0; IRT_ENTRIES as usize / 64] });
        }
        let table = u.tables.get_mut(&bdf).unwrap();
        let index = (0..IRT_ENTRIES).find(|&i| table.used[i as usize / 64] & 1 << (i % 64) == 0).ok_or(Error::NoResources)?;
        table.used[index as usize / 64] |= 1 << (index % 64);
        let phys = table.phys;
        // RemapEn, fixed, physical destination.
        let entry = 1 | apic_id << 8 | (vector as u32) << 16;
        unsafe {
            ((mem::virt(phys) + index as u64 * 4) as *mut u32).write_volatile(entry);
            core::arch::asm!("sfence", options(nostack));
        }
        if new {
            let word = unsafe { u.dte(bdf).add(2).read_volatile() } & DTE_INT_PASS;
            unsafe {
                u.dte(bdf).add(2).write_volatile(word | DTE_IV | DTE_INT_TABLE_256 | phys & DTE_INT_TABLE | DTE_INT_REMAP);
                core::arch::asm!("sfence", options(nostack));
            }
            u.invalidate_device(bdf);
        }
        u.invalidate_interrupts(bdf);
        u.sync();
        Ok(index)
    })
}

/// Clears an entry from `remap_msi`. Once this returns the device can no longer raise its vector.
pub fn unmap_msi(bdf: u16, index: u16) {
    without_interrupts(|| {
        let mut g = UNIT.lock();
        let u = g.as_mut().expect("AMD IOMMU");
        let table = u.tables.get_mut(&bdf).expect("remapping table");
        assert!(table.used[index as usize / 64] & 1 << (index % 64) != 0, "remapping entry freed twice");
        unsafe {
            ((mem::virt(table.phys) + index as u64 * 4) as *mut u32).write_volatile(0);
            core::arch::asm!("sfence", options(nostack));
        }
        u.invalidate_interrupts(bdf);
        u.sync();
        // The table and the DTE stay: a device with no live entry has every MSI refused.
        u.tables.get_mut(&bdf).unwrap().used[index as usize / 64] &= !(1 << (index % 64));
    })
}

struct Inner {
    mappings: BTreeMap<u64, (u64, Arc<Memory>)>,
    devices: Vec<u16>,
}

pub struct Domain {
    pub(super) id: u16,
    root: u64,
    inner: Mutex<Inner>,
}

impl Domain {
    pub fn new() -> Result<Self, Error> {
        let root = mem::try_alloc_phys_zeroed(1)?;
        let id = match super::alloc_domain_id() {
            Ok(id) => id,
            Err(e) => {
                mem::free_phys(root, 1);
                return Err(e);
            }
        };
        Ok(Self {
            id,
            root,
            inner: Mutex::new(Inner {
                mappings: BTreeMap::new(),
                devices: Vec::new(),
            }),
        })
    }
    pub fn iova_limit(&self) -> u64 {
        1 << (12 + 9 * LEVELS)
    }

    fn prepare(&self, iova: u64, added: &mut Vec<(u64, u64)>) -> Result<(), Error> {
        let mut at = self.root;
        for level in (1..LEVELS).rev() {
            let e = &mut table(at)[(iova >> (12 + 9 * level) & 511) as usize];
            if *e & 1 == 0 {
                added.try_reserve(1).map_err(|_| Error::NoMemory)?;
                let next = mem::try_alloc_phys_zeroed(1)?;
                *e = next | 1 | (level as u64) << 9 | READ | WRITE;
                added.push((e as *mut u64 as u64, next));
            }
            at = *e & ADDRESS;
        }
        Ok(())
    }
    fn leaf(&self, iova: u64) -> *mut u64 {
        let mut at = self.root;
        for level in (1..LEVELS).rev() {
            let entry = table(at)[(iova >> (12 + 9 * level) & 511) as usize];
            assert!(entry & 1 != 0, "missing AMD DMA page table");
            at = entry & ADDRESS;
        }
        &mut table(at)[(iova >> 12 & 511) as usize]
    }
    pub fn map(
        &self,
        memory: Arc<Memory>,
        offset: u64,
        len: u64,
        iova: u64,
        flags: u64,
    ) -> Result<(), Error> {
        if len == 0 || (offset | len | iova) & (PAGE - 1) != 0 || flags & 3 == 0 {
            return Err(Error::InvalidArgs);
        }
        if offset.checked_add(len).is_none_or(|e| e > memory.size())
            || iova.checked_add(len).is_none_or(|e| e > self.iova_limit())
            || super::reserved_iova(iova, len, true)
        {
            return Err(Error::OutOfRange);
        }
        without_interrupts(|| {
            let g = UNIT.lock();
            let u = g.as_ref().ok_or(Error::NotFound)?;
            let mut inner = self.inner.lock();
            if inner
                .mappings
                .range(..iova + len)
                .next_back()
                .is_some_and(|(&start, &(size, _))| start + size > iova)
            {
                return Err(Error::Busy);
            }
            let mut added = Vec::new();
            for page in 0..len / PAGE {
                if let Err(e) = self.prepare(iova + page * PAGE, &mut added) {
                    for &(entry, _) in added.iter().rev() {
                        unsafe { (entry as *mut u64).write_volatile(0) };
                    }
                    if !added.is_empty() {
                        u.invalidate_domain(self.id);
                    }
                    for (_, phys) in added {
                        mem::free_phys(phys, 1);
                    }
                    return Err(e);
                }
            }
            let permissions = 1
                | 1 << 60
                | if flags & dma::READ != 0 { READ } else { 0 }
                | if flags & dma::WRITE != 0 { WRITE } else { 0 };
            for page in 0..len / PAGE {
                let phys = memory.page_phys(((offset / PAGE) + page) as usize);
                assert_eq!(phys & !ADDRESS, 0, "AMD DMA page exceeds address width");
                unsafe {
                    self.leaf(iova + page * PAGE)
                        .write_volatile(phys | permissions)
                };
            }
            inner.mappings.insert(iova, (len, memory));
            u.invalidate_domain(self.id);
            Ok(())
        })
    }
    pub fn unmap(&self, iova: u64, len: u64) -> Result<(), Error> {
        without_interrupts(|| {
            let g = UNIT.lock();
            let u = g.as_ref().ok_or(Error::NotFound)?;
            let mut inner = self.inner.lock();
            if !inner
                .mappings
                .get(&iova)
                .is_some_and(|&(size, _)| size == len)
            {
                return Err(Error::NotFound);
            }
            for page in 0..len / PAGE {
                unsafe { self.leaf(iova + page * PAGE).write_volatile(0) };
            }
            u.invalidate_domain(self.id);
            // Completion drains outstanding accesses before the last backing reference can go away.
            let memory = inner.mappings.remove(&iova);
            drop(inner);
            drop(g);
            drop(memory);
            Ok(())
        })
    }
    pub fn attach(&self, bdf: u16) -> Result<(), Error> {
        without_interrupts(|| {
            let g = UNIT.lock();
            let u = g.as_ref().ok_or(Error::NotFound)?;
            if !u.covered[bdf as usize] {
                return Err(Error::NotFound);
            }
            let mut inner = self.inner.lock();
            inner.devices.try_reserve(1).map_err(|_| Error::NoMemory)?;
            let dte = u.dte(bdf);
            unsafe {
                if dte.read_volatile() != 1 {
                    return Err(Error::Busy);
                }
                dte.add(1).write_volatile(self.id as u64);
                dte.write_volatile(self.root | 3 | (LEVELS as u64) << 9 | READ | WRITE);
            }
            u.invalidate_device(bdf);
            u.invalidate_domain(self.id);
            inner.devices.push(bdf);
            Ok(())
        })
    }
}

impl Drop for Domain {
    fn drop(&mut self) {
        without_interrupts(|| {
            let g = UNIT.lock();
            if let Some(u) = g.as_ref() {
                for &bdf in &self.inner.lock().devices {
                    unsafe {
                        u.dte(bdf).write_volatile(1);
                        u.dte(bdf).add(1).write_volatile(0);
                    }
                    u.invalidate_device(bdf);
                }
                u.invalidate_domain(self.id);
            }
            drop(g);
            super::free_domain_id(self.id);
            fn free(phys: u64, level: u32) {
                if level > 1 {
                    for &entry in table(phys).iter() {
                        if entry & 1 != 0 {
                            free(entry & ADDRESS, level - 1);
                        }
                    }
                }
                mem::free_phys(phys, 1);
            }
            free(self.root, LEVELS);
        });
    }
}

#[cfg(feature = "audit-test")]
pub fn audit_test(acpi: &Acpi) {
    let domain = Domain::new().unwrap();
    let memory = Arc::new(Memory::anonymous(PAGE, false, false).unwrap());
    let before = mem::free_bytes();
    mem::fail_after(1);
    assert!(matches!(
        domain.map(memory.clone(), 0, PAGE, PAGE, dma::READ | dma::WRITE),
        Err(Error::NoMemory)
    ));
    mem::fail_after(-1);
    assert_eq!(mem::free_bytes(), before);
    assert!(domain.inner.lock().mappings.is_empty());
    domain
        .map(memory, 0, PAGE, PAGE, dma::READ | dma::WRITE)
        .unwrap();
    domain.unmap(PAGE, PAGE).unwrap();
    println!("iommu: AMD allocation failure rollback passed");
    audit_unattached_dma(acpi);
}

/// QEMU's edu device deliberately writes to a real backing frame before it is
/// attached and again after domain teardown. A bogus passthrough DTE corrupts
/// this sentinel, so a fault message alone cannot make this test pass.
#[cfg(feature = "audit-test")]
fn audit_unattached_dma(acpi: &Acpi) {
    if !crate::cpu::Features::detect().hypervisor {
        return;
    }
    let Some(ecam) = acpi
        .mcfg
        .as_ref()
        .and_then(|t| acpi::mcfg::ranges(t).ok())
        .and_then(|mut r| r.next())
    else {
        return;
    };
    let Some(phys) = ecam.function(0, 2, 0) else {
        return;
    };
    let cfg = mem::map_mmio(phys, PAGE);
    unsafe {
        if (cfg as *const u32).read_volatile() != 0x11e8_1234 {
            return;
        }
        let bar = ((cfg + 0x10) as *const u32).read_volatile() as u64 & !15;
        assert!(bar != 0, "edu BAR not assigned");
        let regs = mem::map_mmio(bar, PAGE);
        let command = (cfg + 4) as *mut u16;
        let old_command = command.read_volatile();
        command.write_volatile(old_command | 6);
        let memory = Arc::new(Memory::anonymous(PAGE, true, true).unwrap());
        let frame = memory.page_phys(0);
        let sentinel = mem::virt(frame) as *mut u32;
        let attempt = || {
            sentinel.write_volatile(0xaabb_ccdd);
            ((regs + 0x80) as *mut u32).write_volatile(0x40000);
            ((regs + 0x88) as *mut u32).write_volatile(frame as u32);
            ((regs + 0x90) as *mut u32).write_volatile(4);
            ((regs + 0x98) as *mut u32).write_volatile(3); // to RAM, no completion interrupt
            let deadline = crate::time::now_ns() + 1_000_000_000;
            while ((regs + 0x98) as *const u32).read_volatile() & 1 != 0 {
                assert!(crate::time::now_ns() < deadline, "edu test DMA timed out");
                core::hint::spin_loop();
            }
            assert_eq!(
                sentinel.read_volatile(),
                0xaabb_ccdd,
                "unattached device bypassed AMD IOMMU"
            );
        };
        attempt();
        // SysMgt=1 needs IW for interrupt delivery on affected AMD parts. TV=0
        // must still deny ordinary DMA, even with those firmware-only flags.
        for (word0, word1) in [(1 | WRITE, 1 << 40), (1, 0)] {
            without_interrupts(|| {
                let g = UNIT.lock();
                let u = g.as_ref().unwrap();
                u.dte(0x10).write_volatile(word0);
                u.dte(0x10).add(1).write_volatile(word1);
                core::arch::asm!("sfence", options(nostack));
                u.invalidate_device(0x10);
                u.sync();
            });
            attempt();
        }
        let domain = Domain::new().unwrap();
        domain.attach(0x10).unwrap();
        domain
            .map(memory.clone(), 0, PAGE, frame, dma::READ | dma::WRITE)
            .unwrap();
        // Confirm the same physical target is reachable while explicitly granted.
        sentinel.write_volatile(0xaabb_ccdd);
        ((regs + 0x98) as *mut u32).write_volatile(3);
        let deadline = crate::time::now_ns() + 1_000_000_000;
        while ((regs + 0x98) as *const u32).read_volatile() & 1 != 0 {
            assert!(
                crate::time::now_ns() < deadline,
                "edu granted DMA timed out"
            );
            core::hint::spin_loop();
        }
        assert_eq!(
            sentinel.read_volatile(),
            0,
            "granted edu DMA did not reach its target"
        );
        audit_event_overflow(regs, frame);
        audit_interrupt_remapping(cfg, regs);
        audit_retained_pm(acpi, &domain);
        // Exercise the original live domain again after translation was
        // disabled and restored. Recreating it would hide lost DTE state.
        sentinel.write_volatile(0xaabb_ccdd);
        ((regs + 0x98) as *mut u32).write_volatile(3);
        let deadline = crate::time::now_ns() + 1_000_000_000;
        while ((regs + 0x98) as *const u32).read_volatile() & 1 != 0 {
            assert!(crate::time::now_ns() < deadline, "retained-domain DMA timed out");
            core::hint::spin_loop();
        }
        assert_eq!(sentinel.read_volatile(), 0, "retained-domain DMA failed");
        drop(domain);
        attempt();
        command.write_volatile(old_command);
    }
    println!("iommu: AMD blocks unattached DMA and revokes domain teardown access");
}

/// Fills the 256-entry event log from the attached edu device with no drain in
/// between, then checks the overflow is cleared and later faults are logged.
/// Each edu DMA takes QEMU's 100 ms timer, so this costs about 30 s.
#[cfg(feature = "audit-test")]
fn audit_event_overflow(regs: u64, frame: u64) {
    let unmapped: u64 = if frame == 0x7000_0000 { 0x7100_0000 } else { 0x7000_0000 };
    let fault = || unsafe {
        ((regs + 0x80) as *mut u32).write_volatile(0x40000);
        ((regs + 0x88) as *mut u32).write_volatile(unmapped as u32);
        ((regs + 0x90) as *mut u32).write_volatile(4);
        ((regs + 0x98) as *mut u32).write_volatile(3);
        let deadline = crate::time::now_ns() + 1_000_000_000;
        while ((regs + 0x98) as *const u32).read_volatile() & 1 != 0 {
            assert!(crate::time::now_ns() < deadline, "edu fault DMA timed out");
            core::hint::spin_loop();
        }
    };
    let drain = || without_interrupts(|| UNIT.lock().as_ref().unwrap().drain_events());
    drain();
    let restarts = EVENT_RESTARTS.load(Ordering::Relaxed);
    for _ in 0..PAGE / 16 + 64 {
        fault();
    }
    let overflowed = without_interrupts(|| UNIT.lock().as_ref().unwrap().read(STATUS) & EVENT_OVERFLOW != 0);
    drain();
    assert!(overflowed && EVENT_RESTARTS.load(Ordering::Relaxed) == restarts + 1, "AMD event log overflow not restarted");
    let before = FAULTS.load(Ordering::Relaxed);
    fault();
    drain();
    assert!(FAULTS.load(Ordering::Relaxed) > before, "AMD event log silent after overflow restart");
    // The later checks start the edu DMA without reprogramming it: point it back at the granted frame.
    unsafe { ((regs + 0x88) as *mut u32).write_volatile(frame as u32) };
    println!("iommu: AMD event log overflow restarted and logging resumed");
}

/// The edu device (00:02.0) raises MSIs through its remapping table: an allocated entry delivers, an index
/// it was never given doesn't, and a freed entry stops delivering even once its vector has a new owner.
#[cfg(feature = "audit-test")]
fn audit_interrupt_remapping(cfg: u64, regs: u64) {
    use crate::{ipc::Notification, irq::Interrupt};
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
    let raise = |value: u32| unsafe {
        ((data) as *mut u16).write_volatile(value as u16);
        ((regs + 0x60) as *mut u32).write_volatile(1);
    };
    let lower = || unsafe { ((regs + 0x64) as *mut u32).write_volatile(1) };
    let first = Arc::new(Notification::new().unwrap());
    let irq = Interrupt::msi(1, first.clone(), 1, Some(0x10)).expect("edu remapped MSI");
    assert_eq!(irq.msi_address, 0xfee0_0000);
    unsafe {
        ((cfg + cap + 4) as *mut u32).write_volatile(irq.msi_address as u32);
        if old_control & 0x80 != 0 {
            ((cfg + cap + 8) as *mut u32).write_volatile(0);
        }
        control.write_volatile(old_control & !(7 << 4) | 1);
    }
    raise(irq.msi_data);
    assert!(signalled(&first), "remapped edu MSI not delivered");
    lower();
    raise(irq.msi_data + 1);
    assert!(!signalled(&first), "MSI with an unallocated remapping index delivered");
    lower();
    let freed = irq.msi_data;
    drop(irq);
    let other = without_interrupts(|| {
        let g = UNIT.lock();
        (0..=u16::MAX).find(|&bdf| bdf != 0x10 && g.as_ref().unwrap().covered[bdf as usize]).expect("second requester")
    });
    let second = Arc::new(Notification::new().unwrap());
    let reuse = Interrupt::msi(1, second.clone(), 1, Some(other)).expect("second remapped MSI");
    raise(freed);
    assert!(!signalled(&second) && !signalled(&first), "MSI delivered through a freed remapping entry");
    lower();
    drop(reuse);
    unsafe { control.write_volatile(old_control) };
    println!("iommu: AMD remapped MSI delivered; unallocated and freed entries refused");
}

/// Early QEMU-only retained-domain check. No OS device driver has started;
/// firmware has exited boot services and the one test DMA engine is idle.
#[cfg(feature = "audit-test")]
fn audit_retained_pm(acpi: &Acpi, domain: &Domain) {
    assert!(crate::cpu::Features::detect().hypervisor);
    let ranges: Vec<_> = acpi.mcfg.as_ref().and_then(|t| acpi::mcfg::ranges(t).ok())
        .expect("PM audit ECAM").collect();
    let mut commands = Vec::new();
    for range in ranges {
        assert_eq!(range.segment, 0);
        let config = mem::map_mmio(range.base, (range.end_bus as u64 - range.start_bus as u64 + 1) << 20);
        for bus in range.start_bus..=range.end_bus {
            for dev in 0..32u64 {
                for function in 0..8u64 {
                    let at = config + ((bus as u64 - range.start_bus as u64) << 20 | dev << 15 | function << 12);
                    unsafe {
                        if (at as *const u16).read_volatile() == 0xffff { continue; }
                        let command = ((at + 4) as *const u16).read_volatile();
                        commands.push((at + 4, command));
                        ((at + 4) as *mut u16).write_volatile(command & !4);
                        assert_eq!(((at + 4) as *const u16).read_volatile() & 4, 0);
                    }
                }
            }
        }
    }
    let (table, roots, dte) = without_interrupts(|| {
        let unit = UNIT.lock(); let u = unit.as_ref().unwrap();
        let dte = unsafe { core::array::from_fn::<_, 4, _>(|i| u.dte(0x10).add(i).read_volatile()) };
        (u.devices, (domain.id, domain.root), dte)
    });
    crate::pm::park_aps(crate::time::now_ns() + 2_000_000_000).expect("PM audit park APs");
    // SAFETY: every PCI bus master is verified off, the test DMA completed,
    // and no AP or driver can touch translation/domain state in this window.
    unsafe {
        super::suspend_for_pm().expect("AMD PM suspend");
        super::resume_for_pm().expect("AMD PM resume");
    }
    without_interrupts(|| {
        let unit = UNIT.lock(); let u = unit.as_ref().unwrap();
        assert_eq!(u.devices, table, "PM replaced the device table");
        assert_eq!((domain.id, domain.root), roots, "PM replaced the live domain");
        let after = unsafe { core::array::from_fn::<_, 4, _>(|i| u.dte(0x10).add(i).read_volatile()) };
        assert_eq!(dte, after, "PM changed the attached DTE");
    });
    crate::pm::abort_park().expect("PM audit release APs");
    for (at, command) in commands {
        unsafe { (at as *mut u16).write_volatile(command); }
    }
    crate::smp::ipi_check();
    println!("iommu: AMD retained PM restored original DTE, domain and mappings");
}
