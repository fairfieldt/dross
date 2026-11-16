//! Intel VT-d DMA remapping. Every device starts blocked (no context entry); a device can DMA only after it is
//! attached to a domain, and then only to the IOVAs mapped there. Domains are objects: a driver gets one for its
//! device from pcid and maps its memory objects into it. Faults are logged, with the device and address.
//!
//! The Mac Pro 6,1 has one unit for all devices and one reserved region (RMRR) for its USB controllers, which gets
//! an identity-mapped domain so firmware's USB DMA keeps working. Interrupt remapping is used only where firmware
//! declares it (DMAR INTR_REMAP, as Linux's dmar_ir_support requires) and the unit has IR and queued invalidation;
//! then every device MSI must name a remapping entry set up for its requester ID. The Mac Pro's unit reports IR
//! (ECAP 0xf020de) but its DMAR flag is clear, so it runs without remapping, as Linux does there: the MSI window
//! reservation and the vector 16-31 hardening are its mitigation.

use acpi::dmar::{scopes, Dmar, Remapping};
use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
use dross_abi::{dma, Error};
use spin::Mutex;

use crate::firmware::Acpi;
use crate::memory::Memory;
use crate::{cpu, mem, println};

const VER: usize = 0x00;
const CAP: usize = 0x08;
const ECAP: usize = 0x10;
const GCMD: usize = 0x18;
const GSTS: usize = 0x1c;
const RTADDR: usize = 0x20;
const CCMD: usize = 0x28;
const FSTS: usize = 0x34;
const FECTL: usize = 0x38;
const FEDATA: usize = 0x3c;
const FEADDR: usize = 0x40;
const FEUADDR: usize = 0x44;
const IQT: usize = 0x88;
const IQA: usize = 0x90;
const IRTA: usize = 0xb8;

const GCMD_TE: u32 = 1 << 31;
const GCMD_SRTP: u32 = 1 << 30;
const GCMD_WBF: u32 = 1 << 27;
const GCMD_QIE: u32 = 1 << 26;
const GCMD_IRE: u32 = 1 << 25;
const GCMD_SIRTP: u32 = 1 << 24;
/// Interrupt remapping table entries: 256 of 16 bytes, one page (IRTA.S = 7).
const IRT_ENTRIES: usize = 256;
/// GSTS bits that persist and must be written back with each command.
const GSTS_PERSIST: u32 = 0x96ff_ffff;

const PAGE: u64 = 4096;
/// Bound on each register-based command or invalidation, as AMD-Vi's command waits.
const WAIT_NS: u64 = 100_000_000;

/// The invalidation queue: one page of 256 descriptors, and a status word the wait descriptor writes.
struct Queue {
    base: u64,
    tail: u64,
    status: u64,
    sequence: u32,
}

/// The interrupt remapping table, shared by every device: each entry names the one requester ID it accepts.
struct Remap {
    table: u64,
    used: [u64; IRT_ENTRIES / 64],
    x2apic: bool,
}

struct Unit {
    regs: u64,
    cap: u64,
    ecap: u64,
    queue: Option<Queue>,
    remap: Option<Remap>,
    /// Page-table levels (3: 39-bit, 4: 48-bit IOVAs).
    levels: u32,
    root: u64,
    /// Context table of each bus (physical, 0: none yet).
    context: [u64; 256],
}

impl Unit {
    fn r32(&self, off: usize) -> u32 {
        // SAFETY: the unit's register page, mapped uncached.
        unsafe { ((self.regs as usize + off) as *const u32).read_volatile() }
    }
    fn w32(&self, off: usize, v: u32) {
        // SAFETY: as above.
        unsafe { ((self.regs as usize + off) as *mut u32).write_volatile(v) }
    }
    fn r64(&self, off: usize) -> u64 {
        // SAFETY: as above.
        unsafe { ((self.regs as usize + off) as *const u64).read_volatile() }
    }
    fn w64(&self, off: usize, v: u64) {
        // SAFETY: as above.
        unsafe { ((self.regs as usize + off) as *mut u64).write_volatile(v) }
    }

    fn coherent(&self) -> bool {
        self.ecap & 1 != 0
    }

    /// Makes table writes visible to a unit that doesn't snoop the CPU caches.
    fn flush(&self, virt: u64, len: u64) {
        if self.coherent() {
            return;
        }
        let mut a = virt & !63;
        while a < virt + len {
            // SAFETY: a cache line of a page table in the direct map.
            unsafe { core::arch::asm!("clflush [{}]", in(reg) a) };
            a += 64;
        }
        // SAFETY: orders the flushes before the device is told.
        unsafe { core::arch::asm!("mfence") };
    }

    /// Sets an enable or one-shot command and waits for its status bit to be set.
    fn command(&self, bit: u32) {
        let s = self.r32(GSTS) & GSTS_PERSIST;
        self.w32(GCMD, s | bit);
        self.wait("status", || self.r32(GSTS) & bit != 0);
    }

    /// Hardware has a bounded time to finish any register-based operation. A
    /// unit that never finishes may still be walking stale tables, so stop
    /// before any memory it might reach can be reused.
    fn wait(&self, what: &str, done: impl Fn() -> bool) {
        let deadline = crate::time::now_ns() + WAIT_NS;
        while !done() {
            if crate::time::now_ns() >= deadline {
                panic!("iommu: {what} did not complete within {} ms; retaining DMA backing", WAIT_NS / 1_000_000);
            }
            core::hint::spin_loop();
        }
    }

    /// GSTS.WBFS is set while the flush is in progress and cleared when it
    /// completes; a fast unit may finish before the first read, so wait only
    /// for it to be clear (as Linux iommu_flush_write_buffer does).
    fn flush_write_buffer(&self) {
        if self.cap & 1 << 4 != 0 {
            let s = self.r32(GSTS) & GSTS_PERSIST;
            self.w32(GCMD, s | GCMD_WBF);
            self.wait("write buffer flush", || self.r32(GSTS) & GCMD_WBF == 0);
        }
    }

    /// Global context-cache invalidation, then a global IOTLB flush.
    fn invalidate_all(&mut self) {
        self.flush_write_buffer();
        if self.queue.is_some() {
            // Context cache, global; IOTLB, global, draining reads and writes.
            self.submit(&[[0x1 | 1 << 4, 0], [0x2 | 1 << 4 | 1 << 6 | 1 << 7, 0]]);
            return;
        }
        self.w64(CCMD, 1 << 63 | 1 << 61);
        self.wait("context-cache invalidation", || self.r64(CCMD) & 1 << 63 == 0);
        self.flush_iotlb();
    }

    fn flush_iotlb(&mut self) {
        self.flush_write_buffer();
        if self.queue.is_some() {
            self.submit(&[[0x2 | 1 << 4 | 1 << 6 | 1 << 7, 0]]);
            return;
        }
        let iotlb = ((self.ecap >> 8 & 0x3ff) * 16 + 8) as usize;
        // Global invalidation, draining reads and writes.
        self.w64(iotlb, 1 << 63 | 1 << 60 | 1 << 49 | 1 << 48);
        self.wait("IOTLB invalidation", || self.r64(iotlb) & 1 << 63 == 0);
    }

    /// Queues `descriptors` and a wait descriptor, then waits for the wait's status write: every earlier
    /// descriptor has completed. With queued invalidation on, the register-based commands must not be used.
    fn submit(&mut self, descriptors: &[[u64; 2]]) {
        let mut written = [0u64; 4];
        assert!(descriptors.len() < written.len(), "too many queued descriptors");
        let q = self.queue.as_mut().unwrap();
        q.sequence = q.sequence.wrapping_add(1).max(1);
        let sequence = q.sequence;
        let status = q.status;
        // SAFETY: the status word is a frame this unit owns, in the direct map.
        unsafe { (mem::virt(status) as *mut u32).write_volatile(0) };
        // Status write (SW) of `sequence` to the status word, fencing earlier descriptors (FN).
        let wait = [0x5 | 1 << 5 | 1 << 6 | (sequence as u64) << 32, status];
        let (base, mut tail) = (q.base, q.tail);
        for (i, d) in descriptors.iter().chain(core::iter::once(&wait)).enumerate() {
            let at = mem::virt(base) + tail;
            written[i] = at;
            // SAFETY: the queue page; the unit has consumed this slot (the previous submit waited).
            unsafe {
                (at as *mut u64).write_volatile(d[0]);
                ((at + 8) as *mut u64).write_volatile(d[1]);
            }
            tail = (tail + 16) % PAGE;
        }
        q.tail = tail;
        for &at in written.iter().take(descriptors.len() + 1) {
            self.flush(at, 16);
        }
        // SAFETY: orders the descriptors before the tail update.
        unsafe { core::arch::asm!("sfence", options(nostack)) };
        self.w64(IQT, tail);
        self.wait("queued invalidation", || unsafe { (mem::virt(status) as *const u32).read_volatile() } == sequence);
    }

    /// Turns on queued invalidation (ECAP.QI): needed for interrupt-entry cache invalidation.
    fn enable_queue(&mut self) {
        let base = mem::alloc_phys_zeroed(1);
        let status = mem::alloc_phys_zeroed(1);
        self.flush(mem::virt(base), PAGE);
        self.w64(IQT, 0);
        // 128-bit descriptors, one page.
        self.w64(IQA, base);
        self.command(GCMD_QIE);
        self.queue = Some(Queue { base, tail: 0, status, sequence: 0 });
    }

    /// Turns on interrupt remapping with an empty table: from then on a device MSI in the old format, or naming an
    /// entry not set up for its requester, is blocked. Compatibility format stays off (GCMD.CFI clear).
    fn enable_remapping(&mut self) {
        let table = mem::alloc_phys_zeroed(1);
        self.flush(mem::virt(table), PAGE);
        // x2APIC destinations need extended interrupt mode (ECAP.EIM); IRTA.S = 7: 256 entries.
        let x2apic = crate::apic::x2apic() && self.ecap & 1 << 4 != 0;
        self.w64(IRTA, table | (x2apic as u64) << 11 | 7);
        self.command(GCMD_SIRTP);
        // Interrupt entry cache, global.
        self.submit(&[[0x4, 0]]);
        self.command(GCMD_IRE);
        self.remap = Some(Remap { table, used: [0; IRT_ENTRIES / 64], x2apic });
    }

    /// Writes entry `index` (zero clears it) and invalidates the unit's cached copy.
    fn set_entry(&mut self, index: usize, entry: [u64; 2]) {
        let table = self.remap.as_ref().unwrap().table;
        let at = mem::virt(table) + index as u64 * 16;
        // SAFETY: an entry of the table this unit owns. The present bit is in the low half: write it last when
        // setting, first when clearing.
        unsafe {
            if entry[0] & 1 != 0 {
                ((at + 8) as *mut u64).write_volatile(entry[1]);
                (at as *mut u64).write_volatile(entry[0]);
            } else {
                (at as *mut u64).write_volatile(entry[0]);
                ((at + 8) as *mut u64).write_volatile(entry[1]);
            }
        }
        self.flush(at, 16);
        // Interrupt entry cache, this index only.
        self.submit(&[[0x4 | 1 << 4 | (index as u64) << 32, 0]]);
    }

    /// The unit can force snooping per mapping (ECAP.SC).
    fn snoop_control(&self) -> bool {
        self.ecap & 1 << 7 != 0
    }

    fn caching_mode(&self) -> bool {
        self.cap & 1 << 7 != 0
    }
}

static UNIT: Mutex<Option<Unit>> = Mutex::new(None);
pub static FAULTS: AtomicU64 = AtomicU64::new(0);

fn table(phys: u64) -> &'static mut [u64; 512] {
    // SAFETY: page tables are frames in the direct map.
    unsafe { &mut *(mem::virt(phys) as *mut [u64; 512]) }
}

pub fn present() -> bool {
    UNIT.lock().is_some()
}

/// Sets up the remapping unit and turns translation on. Devices are blocked until attached.
pub fn init(acpi: &Acpi) {
    let Some(t) = &acpi.dmar else {
        println!("iommu: no DMAR table, DMA is not remapped");
        return;
    };
    let d = Dmar::parse(t).unwrap();
    let units: Vec<_> = d.structures().flatten().filter_map(|s| match s {
        Remapping::Unit { base, include_all, .. } => Some((base, include_all)),
        _ => None,
    }).collect();
    // Each I/O APIC's source ID, which its remapped interrupts carry (DMAR device scope type 3).
    for s in d.structures().flatten() {
        if let Remapping::Unit { scopes: sc, .. } = s {
            for sc in scopes(sc).filter(|sc| sc.kind == 3 && sc.path.len() == 2) {
                let sid = (sc.start_bus as u16) << 8 | (sc.path[0] as u16) << 3 | sc.path[1] as u16;
                IOAPIC_SOURCES.lock().push((sc.enumeration_id, sid));
            }
        }
    }
    let Some(&(base, _)) = units.first() else { return };
    // One unit covers every device whether it says include-all (the Mac Pro) or lists scopes (QEMU 11).
    assert!(units.len() == 1, "iommu: only one remapping unit is supported: {:x?}", units);
    let regs = mem::map_mmio(base, 0x1000);
    super::reserve_registers(base, 0x1000);
    let mut u = Unit { regs, cap: 0, ecap: 0, queue: None, remap: None, levels: 0, root: 0, context: [0; 256] };
    u.cap = u.r64(CAP);
    u.ecap = u.r64(ECAP);
    let sagaw = u.cap >> 8 & 0x1f;
    u.levels = if sagaw & 1 << 2 != 0 { 4 } else if sagaw & 1 << 1 != 0 { 3 } else { panic!("iommu: no 3- or 4-level tables (sagaw {sagaw:#x})") };
    let iotlb_end = (u.ecap >> 8 & 0x3ff) * 16 + 16;
    let fro_end = (u.cap >> 24 & 0x3ff) * 16 + ((u.cap >> 40 & 0xff) + 1) * 16;
    assert!(iotlb_end <= 0x1000 && fro_end <= 0x1000, "iommu: registers beyond the first page");
    println!(
        "iommu: unit at {:#x} version {:#x} cap {:#x} ecap {:#x}, {}-level tables, {} domains, coherent {}, snoop control {}, caching mode {}, interrupt remapping {} (DMAR flags {:#x}), translation {}",
        base,
        u.r32(VER),
        u.cap,
        u.ecap,
        u.levels,
        1u64 << (4 + 2 * (u.cap & 7)),
        u.coherent(),
        u.snoop_control(),
        u.caching_mode(),
        if u.ecap & 1 << 3 != 0 { "supported" } else { "unsupported" },
        d.flags,
        if u.r32(GSTS) & GCMD_TE != 0 { "already on" } else { "off" }
    );
    // CAP.ND: 2^(4 + 2 * ND) domain IDs.
    super::set_domain_ids(1 << (4 + 2 * (u.cap & 7)).min(16));
    u.root = mem::alloc_phys_zeroed(1);
    u.flush(mem::virt(u.root), PAGE);
    u.w64(RTADDR, u.root);
    u.command(GCMD_SRTP);
    // Firmware's INTR_REMAP flag (DMAR flags bit 0) and the unit's IR and QI must all be present.
    let remap = d.flags & 1 != 0 && u.ecap & 1 << 3 != 0 && u.ecap & 1 << 1 != 0;
    if remap {
        u.enable_queue();
    }
    u.invalidate_all();

    // Faults to a vector on this CPU.
    let apic = cpu::this().hw_id;
    u.w32(FEDATA, crate::interrupts::IOMMU_FAULT as u32);
    u.w32(FEADDR, 0xfee0_0000 | apic << 12);
    u.w32(FEUADDR, 0);
    u.w32(FECTL, 0);
    *UNIT.lock() = Some(u);

    // Reserved regions: identity-mapped for their devices before translation starts.
    for s in d.structures().flatten() {
        if let Remapping::Reserved { base, limit, scopes: sc, .. } = s {
            let len = (limit + 1 - base).next_multiple_of(PAGE);
            let dom = Arc::new(Domain::new().expect("boot reserved DMA domain"));
            let m = Arc::new(Memory::device(base, len));
            dom.map(m, 0, len, base, dma::READ | dma::WRITE).expect("rmrr map");
            for sc in scopes(sc) {
                if sc.path.len() == 2 {
                    let bdf = (sc.start_bus as u16) << 8 | (sc.path[0] as u16) << 3 | sc.path[1] as u16;
                    let _ = dom.attach(bdf);
                    println!("iommu: reserved {:#x}-{:#x} identity-mapped for {:02x}:{:02x}.{}", base, limit, sc.start_bus, sc.path[0], sc.path[1]);
                }
            }
            core::mem::forget(dom);
        }
    }
    let mut g = UNIT.lock();
    let u = g.as_mut().unwrap();
    u.command(GCMD_TE);
    if remap {
        u.enable_remapping();
    }
    println!(
        "iommu: translation on; unattached devices are blocked; interrupt remapping {}",
        if remap {
            "on"
        } else if d.flags & 1 == 0 {
            "off (DMAR INTR_REMAP clear)"
        } else {
            "off (no ECAP.IR or QI)"
        }
    );
}

pub fn interrupt_remapping() -> bool {
    UNIT.lock().as_ref().is_some_and(|u| u.remap.is_some())
}

/// Sets up a remapping entry that delivers `vector` to `apic_id` (fixed, physical, edge) only for MSIs from
/// requester `bdf` (SVT 1, all 16 SID bits compared). Returns its index and the remappable-format MSI address
/// (handle in bits 19:5 and 2, format bit 4, no subhandle) and data the device must use.
pub fn remap_msi(bdf: u16, apic_id: u32, vector: u8) -> Result<(u16, u64, u32), Error> {
    let mut g = UNIT.lock();
    let u = g.as_mut().ok_or(Error::NotFound)?;
    let r = u.remap.as_mut().ok_or(Error::NotFound)?;
    if !r.x2apic && apic_id > 0xff {
        return Err(Error::NotFound);
    }
    let index = (0..IRT_ENTRIES).find(|&i| r.used[i / 64] & 1 << (i % 64) == 0).ok_or(Error::NoResources)?;
    r.used[index / 64] |= 1 << (index % 64);
    let destination = if r.x2apic { (apic_id as u64) << 32 } else { (apic_id as u64) << 40 };
    u.set_entry(index, [1 | (vector as u64) << 16 | destination, bdf as u64 | 1 << 18]);
    let address = 0xfee0_0000 | (index as u64 & 0x7fff) << 5 | 1 << 4 | (index as u64 >> 15 & 1) << 2;
    Ok((index as u16, address, 0))
}

/// I/O APIC id and the source ID its interrupts carry, from the DMAR.
static IOAPIC_SOURCES: spin::Mutex<Vec<(u8, u16)>> = spin::Mutex::new(Vec::new());

/// The source ID of I/O APIC `id`'s interrupts, when they are remapped: an I/O APIC entry must then name a
/// remapping entry (ioapic.rs). None without remapping. With remapping and no scope for it, QEMU's fixed ff:00.0.
pub fn ioapic_source(id: u8) -> Option<u16> {
    if !interrupt_remapping() {
        return None;
    }
    Some(IOAPIC_SOURCES.lock().iter().find(|s| s.0 == id).map_or(0xff00, |s| s.1))
}

/// A remapping entry delivering `vector` to `apic_id` for I/O APIC source `sid`, level- or edge-triggered.
pub fn remap_ioapic(sid: u16, apic_id: u32, vector: u8, level: bool) -> Result<u16, Error> {
    let mut g = UNIT.lock();
    let u = g.as_mut().ok_or(Error::NotFound)?;
    let r = u.remap.as_mut().ok_or(Error::NotFound)?;
    if !r.x2apic && apic_id > 0xff {
        return Err(Error::NotFound);
    }
    let index = (0..IRT_ENTRIES).find(|&i| r.used[i / 64] & 1 << (i % 64) == 0).ok_or(Error::NoResources)?;
    r.used[index / 64] |= 1 << (index % 64);
    let destination = if r.x2apic { (apic_id as u64) << 32 } else { (apic_id as u64) << 40 };
    // TM (bit 4): level-triggered.
    u.set_entry(index, [1 | (level as u64) << 4 | (vector as u64) << 16 | destination, sid as u64 | 1 << 18]);
    Ok(index as u16)
}

/// Clears an entry from `remap_msi`; once this returns its requester can no longer raise the vector.
pub fn unmap_msi(index: u16) {
    let mut g = UNIT.lock();
    let u = g.as_mut().expect("VT-d unit");
    let index = index as usize;
    assert!(u.remap.as_ref().unwrap().used[index / 64] & 1 << (index % 64) != 0, "remapping entry freed twice");
    u.set_entry(index, [0, 0]);
    u.remap.as_mut().unwrap().used[index / 64] &= !(1 << (index % 64));
}

/// The fault event interrupt: log and clear every recorded fault.
pub fn fault_interrupt() {
    let g = UNIT.lock();
    let Some(u) = g.as_ref() else { return };
    let fsts = u.r32(FSTS);
    let fro = ((u.cap >> 24 & 0x3ff) * 16) as usize;
    let n = ((u.cap >> 40 & 0xff) + 1) as usize;
    for i in 0..n {
        let hi = u.r64(fro + i * 16 + 8);
        if hi & 1 << 63 == 0 {
            continue;
        }
        let lo = u.r64(fro + i * 16);
        let sid = hi & 0xffff;
        println!(
            "iommu: fault: {:02x}:{:02x}.{} {} at iova {:#x}, reason {:#x}",
            sid >> 8,
            sid >> 3 & 0x1f,
            sid & 7,
            if hi >> 62 & 1 != 0 { "read" } else { "write" },
            lo & !0xfff,
            hi >> 32 & 0xff
        );
        FAULTS.fetch_add(1, Ordering::Relaxed);
        u.w64(fro + i * 16 + 8, 1 << 63);
    }
    // Clear overflow and pending.
    u.w32(FSTS, fsts & 0x7f);
}

struct DomainInner {
    mappings: BTreeMap<u64, (u64, Arc<Memory>)>,
    devices: Vec<u16>,
}

/// A device address space: second-level page tables plus what is mapped in them.
pub struct Domain {
    pub(super) id: u16,
    root: u64,
    levels: u32,
    inner: Mutex<DomainInner>,
}

impl Domain {
    pub fn new() -> Result<Domain, Error> {
        let levels = UNIT.lock().as_ref().map_or(4, |u| u.levels);
        let root = mem::try_alloc_phys_zeroed(1)?;
        let id = match super::alloc_domain_id() {
            Ok(id) => id,
            Err(e) => { mem::free_phys(root, 1); return Err(e); }
        };
        Ok(Domain {
            id,
            root,
            levels,
            inner: Mutex::new(DomainInner { mappings: BTreeMap::new(), devices: Vec::new() }),
        })
    }

    pub fn iova_limit(&self) -> u64 {
        1 << (12 + 9 * self.levels)
    }

    /// Prepare a path without granting device access. The caller rolls back every
    /// newly installed table on failure before returning the backing memory.
    fn prepare_leaf(&self, u: &Unit, iova: u64, added: &mut Vec<(u64, u64)>) -> Result<(), Error> {
        let mut t = self.root;
        for level in (1..self.levels).rev() {
            let idx = (iova >> (12 + 9 * level) & 511) as usize;
            let e = &mut table(t)[idx];
            if *e & 3 == 0 {
                added.try_reserve(1).map_err(|_| Error::NoMemory)?;
                let n = mem::try_alloc_phys_zeroed(1)?;
                u.flush(mem::virt(n), PAGE);
                *e = n | 3;
                u.flush(e as *mut u64 as u64, 8);
                added.push((e as *mut u64 as u64, n));
            }
            t = *e & 0x000f_ffff_ffff_f000;
        }
        Ok(())
    }

    /// Existing paths only: neither unmap nor the commit half of map allocates.
    fn leaf(&self, iova: u64) -> *mut u64 {
        let mut t = self.root;
        for level in (1..self.levels).rev() {
            let e = table(t)[(iova >> (12 + 9 * level) & 511) as usize];
            assert!(e & 3 != 0, "missing DMA page table");
            t = e & 0x000f_ffff_ffff_f000;
        }
        &mut table(t)[(iova >> 12 & 511) as usize]
    }

    fn rollback_tables(u: &mut Unit, added: Vec<(u64, u64)>) {
        for &(entry, _) in added.iter().rev() {
            // SAFETY: unpublished leaf access; UNIT and the domain lock exclude writers.
            unsafe { *(entry as *mut u64) = 0 };
            u.flush(entry, 8);
        }
        // Hardware may have walked the new, empty branches already.
        if !added.is_empty() { u.flush_iotlb(); }
        for (_, frame) in added { mem::free_phys(frame, 1); }
    }

    /// Maps `len` bytes of `m` from `offset` at device address `iova`.
    pub fn map(&self, m: Arc<Memory>, offset: u64, len: u64, iova: u64, flags: u64) -> Result<(), Error> {
        if len == 0 || offset % PAGE != 0 || len % PAGE != 0 || iova % PAGE != 0 || flags & 3 == 0 {
            return Err(Error::InvalidArgs);
        }
        if offset.checked_add(len).is_none_or(|e| e > m.size()) || iova.checked_add(len).is_none_or(|e| e > self.iova_limit())
            || super::reserved_iova(iova, len, false)
        {
            return Err(Error::OutOfRange);
        }
        let mut g = UNIT.lock();
        let u = g.as_mut().ok_or(Error::NotFound)?;
        let mut inner = self.inner.lock();
        if let Some((&s, &(l, _))) = inner.mappings.range(..iova + len).next_back() {
            if s + l > iova {
                return Err(Error::Busy);
            }
        }
        let mut perm = (flags & dma::READ != 0) as u64 | ((flags & dma::WRITE != 0) as u64) << 1;
        // Snoop: device writes marked no-snoop (a GPU's AGP aperture uses them) still go through the CPU caches,
        // so the CPU never reads a stale cached copy. Linux sets it for VFIO the same way.
        if u.snoop_control() {
            perm |= 1 << 11;
        }
        let mut added = Vec::new();
        for i in 0..len / PAGE {
            if let Err(e) = self.prepare_leaf(u, iova + i * PAGE, &mut added) {
                Self::rollback_tables(u, added);
                return Err(e);
            }
        }
        for i in 0..len / PAGE {
            let e = self.leaf(iova + i * PAGE);
            // SAFETY: an entry of this domain's tables.
            unsafe { *e = m.page_phys(((offset + i * PAGE) / PAGE) as usize) | perm };
            u.flush(e as u64, 8);
        }
        inner.mappings.insert(iova, (len, m));
        if u.caching_mode() {
            u.flush_iotlb();
        }
        Ok(())
    }

    pub fn unmap(&self, iova: u64, len: u64) -> Result<(), Error> {
        let mut g = UNIT.lock();
        let u = g.as_mut().ok_or(Error::NotFound)?;
        let mut inner = self.inner.lock();
        match inner.mappings.get(&iova) {
            Some(&(l, _)) if l == len => {}
            _ => return Err(Error::NotFound),
        }
        for i in 0..len / PAGE {
            let e = self.leaf(iova + i * PAGE);
            // SAFETY: as in `map`.
            unsafe { *e = 0 };
            u.flush(e as u64, 8);
        }
        u.flush_iotlb();
        // The memory may go only once the device can no longer reach it.
        let m = inner.mappings.remove(&iova);
        drop(inner);
        drop(g);
        drop(m);
        Ok(())
    }

    /// Points device `bdf` (bus << 8 | dev << 3 | fn) at this domain.
    pub fn attach(&self, bdf: u16) -> Result<(), Error> {
        let mut g = UNIT.lock();
        let u = g.as_mut().ok_or(Error::NotFound)?;
        let mut inner = self.inner.lock();
        inner.devices.try_reserve(1).map_err(|_| Error::NoMemory)?;
        let bus = (bdf >> 8) as usize;
        if u.context[bus] == 0 {
            let ct = mem::try_alloc_phys_zeroed(1)?;
            u.flush(mem::virt(ct), PAGE);
            u.context[bus] = ct;
            let root = table(u.root);
            root[bus * 2] = ct | 1;
            u.flush(&root[bus * 2] as *const u64 as u64, 16);
        }
        let ctx = table(u.context[bus]);
        let i = (bdf & 0xff) as usize * 2;
        if ctx[i] & 1 != 0 {
            return Err(Error::Busy);
        }
        let aw = if self.levels == 4 { 2 } else { 1 };
        ctx[i + 1] = aw | (self.id as u64) << 8;
        ctx[i] = self.root | 1;
        u.flush(&ctx[i] as *const u64 as u64, 16);
        u.invalidate_all();
        inner.devices.push(bdf);
        Ok(())
    }
}

impl Drop for Domain {
    fn drop(&mut self) {
        let mut g = UNIT.lock();
        if let Some(u) = g.as_mut() {
            for &bdf in &self.inner.lock().devices {
                let ctx = table(u.context[(bdf >> 8) as usize]);
                let i = (bdf & 0xff) as usize * 2;
                ctx[i] = 0;
                ctx[i + 1] = 0;
                u.flush(&ctx[i] as *const u64 as u64, 16);
            }
            u.invalidate_all();
        }
        drop(g);
        super::free_domain_id(self.id);
        fn free(t: u64, level: u32) {
            if level > 1 {
                for &e in table(t).iter() {
                    if e & 3 != 0 {
                        free(e & 0x000f_ffff_ffff_f000, level - 1);
                    }
                }
            }
            mem::free_phys(t, 1);
        }
        free(self.root, self.levels);
    }
}

#[cfg(feature = "audit-test")]
pub fn audit_test() {
    if UNIT.lock().is_none() { return; }
    let domain = Domain::new().unwrap();
    let memory = Arc::new(Memory::anonymous(PAGE, false, false).unwrap());
    let before = mem::free_bytes();
    // Fail after installing one new branch, then verify the detached table is
    // reclaimed and retry on the same domain.
    mem::fail_after(1);
    assert!(matches!(domain.map(memory.clone(), 0, PAGE, PAGE, dma::READ | dma::WRITE), Err(Error::NoMemory)));
    mem::fail_after(-1);
    assert_eq!(mem::free_bytes(), before);
    assert!(domain.inner.lock().mappings.is_empty());
    domain.map(memory, 0, PAGE, PAGE, dma::READ | dma::WRITE).unwrap();
    domain.unmap(PAGE, PAGE).unwrap();
    crate::println!("iommu: allocation failure rollback passed");
}
