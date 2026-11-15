// SPDX-License-Identifier: GPL-2.0-or-later
//! T8110 DART stream groups. Only complete, privately owned 16 KiB granules may be mapped.
// Register/PTE definitions follow Linux apple-dart.c and io-pgtable-dart.c, copyright The Asahi Linux Contributors,
// at 067c5c24cef23d913b67eaaf71ae67e7169a6620. No identity/bypass fallback is provided.
use alloc::{sync::Arc, vec::Vec};
use core::{arch::asm, sync::atomic::Ordering};
use crate::{account, mem, memory::Memory};
use dross_abi::{Error, dma, io};
use spin::Mutex;

const PAGE: u64 = 16384;
const ENTRIES: usize = 2048;
const LEAF_END: u64 = 0xfff << 40;
#[path = "dart_groups.rs"]
mod groups;
#[path = "dart_fault.rs"]
mod fault;
#[path = "dart_admac.rs"]
mod admac;
use groups::{Master, Group, GROUPS};
pub use groups::{register, register_admac, register_asc, register_asc_streams, register_adopted_asc, register_isp};
pub(crate) use groups::{sio_available, reserve_sio, pcie_available, reserve_pcie,pcie_reserved_exclusive,pcie_geometry};
pub fn present() -> bool { pcie::present() || !GROUPS.lock().groups.is_empty() }
pub fn bdf_kernel_owned(bdf: u16) -> bool { pcie::bdf_kernel_owned(bdf) }
pub fn kernel_mmio_owned(phys: u64, len: u64) -> bool {
    sio::kernel_mmio_owned(phys,len) || pcie::kernel_mmio_owned(phys,len) || GROUPS.lock().groups.iter().any(|g| g.streams.iter().any(|&(base, _)| phys < base + 0x4000 && phys.saturating_add(len) > base))
}
pub fn owns_irq(source: u32) -> bool { sio::owns_irq(source) || pcie::owns_irq(source) || GROUPS.lock().groups.iter().any(|g| g.irq == source) }

#[derive(Clone, Copy)]
struct Stream { base: u64, sid: u32 }
impl Stream {
    fn flush(self) -> Result<(), Error> {
        unsafe { asm!("dsb oshst"); }
        io::write32(self.base + 0x80, 0x100 | self.sid);
        let until = crate::platform::ticks().saturating_add(crate::time::tick_hz() / 10);
        while io::read32(self.base + 0x80) & (1 << 31) != 0 {
            if crate::platform::ticks() >= until { return Err(Error::TimedOut); }
            core::hint::spin_loop();
        }
        unsafe { asm!("dsb sy"); }
        Ok(())
    }
    fn disable(self) {
        io::write32(self.base + 0xc20 + (self.sid / 32) as u64 * 4, 1 << (self.sid % 32));
        io::write32(self.base + 0x1000 + self.sid as u64 * 4, 0);
    }
}

/// `charge` is None for a root another owner allocated: it is never freed here.
struct Table { physical: u64, at: u64, index: usize, charge: Option<account::Charge> }
/// Where the kernel reaches a 16 KiB table page another owner placed: in RAM
/// through the direct map, or in a firmware carveout of DRAM (iBoot keeps the
/// display DARTs' tables above the RAM it hands over) through an uncached
/// mapping. Never MMIO: T8112's DRAM starts at 0x8_0000_0000.
fn foreign_table(physical: u64) -> Option<u64> {
    const DRAM: u64 = 0x8_0000_0000;
    if physical % PAGE != 0 || physical < DRAM || physical >= 1 << 39 { return None; }
    let frames = (0..4).filter(|i| mem::overlaps_ram(physical + i * 4096, 4096)).count();
    match frames {
        4 => Some(mem::virt(physical)),
        0 => Some(mem::map_mmio(physical, PAGE)),
        _ => None,
    }
}
/// A stream's table base: TTBR holds the address shifted right 14, at bit 2 (Linux apple-dart.c, T8110).
fn ttbr_root(ttbr: u32) -> Option<u64> {
    (ttbr & 1 != 0).then_some(((ttbr >> 2) as u64) << 14)
}
impl Table {
    fn new(index: usize) -> Result<Self, Error> {
        let charge = account::current().reserve(PAGE)?;
        let physical = mem::alloc_phys(4, PAGE, u64::MAX).ok_or(Error::NoMemory)?;
        mem::zero_phys(physical, 4);
        Ok(Self { physical, at: mem::virt(physical), index, charge: Some(charge) })
    }
    fn entry(&self, index: usize) -> *mut u64 {
        assert!(index < ENTRIES);
        (self.at + index as u64 * 8) as *mut u64
    }
}
impl Drop for Table { fn drop(&mut self) { if self.charge.is_some() { mem::free_phys(self.physical, 4); } } }
struct Mapping { memory: Arc<Memory>, iova: u64, len: u64 }
/// `devices` are register windows the kernel itself maps for the coprocessor: never user-mappable or unmappable.
struct State { tables: Vec<Table>, mappings: Vec<Mapping>, devices: Vec<(u64, u64)> }
// A dead driver cannot prove its bus master quiescent. Keep backing and table frames until reboot, after blocking its streams.
static QUARANTINE: Mutex<Vec<State>> = Mutex::new(Vec::new());
/// `window` bounds device addresses. An adopted domain shares a running
/// coprocessor's root table: it never rewrites stream configuration, adds
/// second-level tables only in empty root slots and never disables the stream.
struct LegacyDomain { group: Arc<Group>, streams: Vec<Stream>, state: Mutex<State>, window: (u64, u64), adopted: bool }

impl LegacyDomain {
    pub fn new() -> Result<Self, Error> { Err(Error::NotFound) }
    pub fn attach(&self, _: u16) -> Result<(), Error> { Err(Error::NotSupported) }

    pub fn new_platform(device: u64) -> Result<Self, Error> {
        let group = groups::lookup(device)?;
        group.busy.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).map_err(|_| Error::Busy)?;
        let (adopted, window) = match group.master {
            Master::AdoptedAsc { window, .. } => (true, window),
            Master::Isp { .. } => (false, (0, 1 << 32)),
            _ => (false, (PAGE, 1 << 32)),
        };
        // All checks and allocation precede hardware mutation. Never replace a running master's translations.
        let prepare = || -> Result<(Vec<Stream>, Table), Error> {
            match group.master {
                Master::Usb { controller, power, .. } => {
                    let power = mem::map_mmio(power, 4);
                    if io::read32(power) >> 4 & 15 != 15 { return Err(Error::NotSupported); }
                    let usb = mem::map_mmio(controller, 0x10000);
                    let cap = io::read32(usb) & 0xff;
                    if !(0x20..=0x100).contains(&cap) || io::read32(usb + 0xc110) >> 12 & 3 != 1
                        || io::read32(usb + cap as u64 + 4) & 1 == 0 { return Err(Error::Busy); }
                }
                Master::Asc { control } => {
                    if io::read32(mem::map_mmio(control, 4)) & (1 << 4) != 0 { return Err(Error::Busy); }
                }
                Master::Admac { .. } => {
                    // Unpowered, or powered with every channel stopped and no descriptor left: a crashed run
                    // leaves it powered, and the domain's release already stopped it.
                    if !admac_stopped(group.master) { return Err(Error::Busy); }
                }
                Master::AdoptedAsc { control, .. } => {
                    if io::read32(mem::map_mmio(control, 4)) & (1 << 4) == 0 { return Err(Error::NotSupported); }
                }
                Master::Isp { control, power, .. } => {
                    // isp_sys feeds the coprocessor and its DARTs. m1n1 leaves it off, and so does the last
                    // owner's release when it turned the inner domains off.
                    let power = mem::map_mmio(power, 4);
                    let word = io::read32(power);
                    if !pmgr_state(power, 0xf) { return Err(Error::TimedOut); }
                    crate::println!("dart: isp_sys power {word:#x} -> {:#x}", io::read32(power));
                    // The coprocessor's own registers are not read here: they answer only once the driver has
                    // raised the ISP's inner power domains, and a read before that never returns
                    // (results/apple-m2/m2-camera/run-3). The driver checks that it is stopped then.
                    let _ = control;
                }
            }
            let isp = matches!(group.master, Master::Isp { .. });
            let mut streams = Vec::new();
            streams.try_reserve(group.streams.len()).map_err(|_| Error::NoMemory)?;
            for &(physical, sid) in &group.streams {
                // A group's streams on one DART share its table: only another owner's stream is a conflict.
                let own = group.streams.iter().filter(|s| s.0 == physical && s.1 < 32).fold(0u32, |m, s| m | 1 << s.1);
                let base = mem::map_mmio(physical, 0x4000);
                if io::read32(base) >> 24 & 15 != 14 || sid >= 32 || sid >= (io::read32(base + 12) & 0x1ff) {
                    return Err(Error::NotSupported);
                }
                if adopted {
                    // Locked configuration is expected here: nothing below writes it.
                    // Translating, not bypassed; iBoot also sets the DAPF bypass on the display stream.
                    if io::read32(base + 0x1000 + sid as u64 * 4) & 3 != 1 || io::read32(base + 0x1400 + sid as u64 * 4) & 1 == 0 {
                        return Err(Error::NotSupported);
                    }
                } else {
                    if io::read32(base + 0x200) & 1 != 0 { return Err(Error::NotSupported); }
                    // The ISP's DARTs serve nothing else: turn every stream off first, as Linux's reset does.
                    if isp { io::write32(base + 0xc20, u32::MAX); }
                    if io::read32(base + 0xc00) & !own != 0 { return Err(Error::Busy); }
                }
                streams.push(Stream { base, sid });
            }
            if isp {
                // The ISP's engines use several streams of each of its DARTs, all in the firmware's one address space:
                // its firmware faulted with "no TTBR" on stream 15 of the second DART when only stream 0 was given the
                // table (results/apple-m2/m2-camera/run-270-first-start-2). Give every stream of the three the table.
                let bases: Vec<u64> = streams.iter().map(|s| s.base).collect();
                for base in bases {
                    let count = (io::read32(base + 12) & 0x1ff).min(32);
                    for sid in 0..count {
                        if !streams.iter().any(|s| s.base == base && s.sid == sid) {
                            streams.try_reserve(1).map_err(|_| Error::NoMemory)?;
                            streams.push(Stream { base, sid });
                        }
                    }
                }
            }
            if !adopted { return Ok((streams, Table::new(usize::MAX)?)); }
            let [stream] = streams[..] else { return Err(Error::NotSupported); };
            let root = ttbr_root(io::read32(stream.base + 0x1400 + stream.sid as u64 * 4)).ok_or(Error::NotSupported)?;
            let at = foreign_table(root).ok_or(Error::NotSupported)?;
            Ok((streams, Table { physical: root, at, index: usize::MAX, charge: None }))
        };
        let (streams, root) = match prepare() {
            Ok(value) => value,
            Err(error) => { group.busy.store(false, Ordering::Release); return Err(error); }
        };
        let mut tables = Vec::new();
        tables.push(root);
        let domain = Self { group, streams, state: Mutex::new(State { tables, mappings: Vec::new(), devices: Vec::new() }), window, adopted };
        let root = domain.state.lock().tables[0].physical;
        if adopted {
            for stream in &domain.streams { stream.flush()?; }
            crate::irq::enable_dart_irq(domain.group.irq);
            crate::println!("dart: device group {device} adopted at root {root:#x}, IOVA {:#x}..{:#x}", window.0, window.1);
            for &(physical, len, iova) in &domain.group.devices {
                match domain.map_device(physical, len, iova) {
                    Ok(()) => crate::println!("dart: device group {device} maps registers {physical:#x}+{len:#x} at {iova:#x}"),
                    Err(error) => crate::println!("dart: device group {device} registers {physical:#x} not mapped: {error:?}"),
                }
            }
            return Ok(domain);
        }
        for stream in &domain.streams {
            stream.disable();
            stream.flush()?;
            io::write32(stream.base + 0x1400 + stream.sid as u64 * 4, u32::try_from(root >> 12).map_err(|_| Error::OutOfRange)? | 1);
            io::write32(stream.base + 0x1000 + stream.sid as u64 * 4, 1);
            io::write32(stream.base + 0xc00 + (stream.sid / 32) as u64 * 4, 1 << (stream.sid % 32));
            stream.flush()?;
            assert_eq!(io::read32(stream.base + 0x1000 + stream.sid as u64 * 4), 1, "DART translation/bypass state");
        }
        if matches!(domain.group.master, Master::Isp { .. }) {
            // Freshly powered: clear whatever error state the DARTs came up with before their interrupt is enabled.
            for stream in &domain.streams {
                fault::fresh(|at| io::read32(stream.base + at), |at, value| io::write32(stream.base + at, value));
            }
        }
        for &(physical, len, iova) in &domain.group.firmware {
            domain.map_firmware(physical, len, iova)?;
            crate::println!("dart: device group {device} maps firmware memory {physical:#x}+{len:#x} at {iova:#x}");
        }
        crate::irq::enable_dart_irq(domain.group.irq);
        crate::println!("dart: device group {device}, {} streams, 16 KiB pages, translated DMA", domain.streams.len());
        Ok(domain)
    }

    pub fn map(&self, memory: Arc<Memory>, offset: u64, len: u64, iova: u64, flags: u64) -> Result<(), Error> {
        if self.group.failed.load(Ordering::Acquire) { return Err(Error::AccessDenied); }
        if len == 0 || (offset | len | iova) % PAGE != 0 || flags == 0 || flags & !(dma::READ | dma::WRITE) != 0
            || offset.checked_add(len).is_none_or(|end| end > memory.size())
            || iova < self.window.0 || iova.checked_add(len).is_none_or(|end| end > self.window.1) || !memory.is_ram() {
            return Err(Error::InvalidArgs);
        }
        // A 16 KiB PTE must not expose adjacent 4 KiB allocations. Every constituent frame belongs to this memory view.
        for position in (offset..offset + len).step_by(PAGE as usize) {
            let physical = memory.page_phys((position / 4096) as usize);
            if physical % PAGE != 0 || physical >> 44 != 0 { return Err(Error::InvalidArgs); }
            for page in 1..4 {
                if memory.page_phys((position / 4096) as usize + page) != physical + page as u64 * 4096 { return Err(Error::InvalidArgs); }
            }
        }
        let mut state = self.state.lock();
        if state.mappings.iter().any(|m| iova < m.iova + m.len && iova + len > m.iova)
            || state.devices.iter().any(|&(at, n)| iova < at + n && iova + len > at) { return Err(Error::Busy); }
        state.mappings.try_reserve(1).map_err(|_| Error::NoMemory)?;
        Self::second_level(&mut state, iova, len)?;
        for position in (0..len).step_by(PAGE as usize) {
            let address = iova + position;
            let table = state.tables.iter().find(|t| t.index == (address >> 25) as usize).unwrap();
            let physical = memory.page_phys(((offset + position) / 4096) as usize);
            let value = (physical >> 4) | LEAF_END | 1 | if flags & dma::READ == 0 { 8 } else { 0 }
                | if flags & dma::WRITE == 0 { 4 } else { 0 };
            unsafe { table.entry((address >> 14 & 2047) as usize).write_volatile(value); }
        }
        state.mappings.push(Mapping { memory, iova, len });
        for stream in &self.streams {
            if let Err(error) = stream.flush() { self.group.failed.store(true, Ordering::Release); return Err(error); }
        }
        Ok(())
    }

    /// Map one of the group's register windows, uncached as Linux's dma_map_resource does
    /// (DART2 bit 1, no cache). Only the kernel calls this, at adoption.
    fn map_device(&self, physical: u64, len: u64, iova: u64) -> Result<(), Error> {
        if len == 0 || (physical | len | iova) % PAGE != 0 || mem::overlaps_ram(physical, len)
            || iova < self.window.0 || iova.checked_add(len).is_none_or(|end| end > self.window.1) {
            return Err(Error::InvalidArgs);
        }
        let mut state = self.state.lock();
        if state.mappings.iter().any(|m| iova < m.iova + m.len && iova + len > m.iova)
            || state.devices.iter().any(|&(at, n)| iova < at + n && iova + len > at) { return Err(Error::Busy); }
        state.devices.try_reserve(1).map_err(|_| Error::NoMemory)?;
        Self::second_level(&mut state, iova, len)?;
        for position in (0..len).step_by(PAGE as usize) {
            let address = iova + position;
            let table = state.tables.iter().find(|t| t.index == (address >> 25) as usize).unwrap();
            unsafe { table.entry((address >> 14 & 2047) as usize).write_volatile(((physical + position) >> 4) | LEAF_END | 1 | 2); }
        }
        state.devices.push((iova, len));
        for stream in &self.streams { stream.flush()?; }
        Ok(())
    }

    /// Map firmware memory the boot loader kept out of RAM, read/write and cached. Only the kernel
    /// calls this, with ranges from the device tree's reserved memory; drivers cannot unmap it.
    fn map_firmware(&self, physical: u64, len: u64, iova: u64) -> Result<(), Error> {
        const DRAM: u64 = 0x8_0000_0000;
        if len == 0 || (physical | len | iova) % PAGE != 0 || physical < DRAM || physical >> 44 != 0 || mem::overlaps_ram(physical, len)
            || iova < self.window.0 || iova.checked_add(len).is_none_or(|end| end > self.window.1) {
            return Err(Error::InvalidArgs);
        }
        let mut state = self.state.lock();
        if state.mappings.iter().any(|m| iova < m.iova + m.len && iova + len > m.iova)
            || state.devices.iter().any(|&(at, n)| iova < at + n && iova + len > at) { return Err(Error::Busy); }
        state.devices.try_reserve(1).map_err(|_| Error::NoMemory)?;
        Self::second_level(&mut state, iova, len)?;
        for position in (0..len).step_by(PAGE as usize) {
            let address = iova + position;
            let table = state.tables.iter().find(|t| t.index == (address >> 25) as usize).unwrap();
            unsafe { table.entry((address >> 14 & 2047) as usize).write_volatile(((physical + position) >> 4) | LEAF_END | 1); }
        }
        state.devices.push((iova, len));
        for stream in &self.streams { stream.flush()?; }
        Ok(())
    }

    /// Second-level tables for `iova..iova + len`, added only under empty root slots.
    fn second_level(state: &mut State, iova: u64, len: u64) -> Result<(), Error> {
        let first = (iova >> 25) as usize;
        let last = ((iova + len - 1) >> 25) as usize;
        let mut added = Vec::new();
        for index in first..=last {
            if state.tables.iter().any(|t| t.index == index) { continue; }
            // A populated root slot belongs to whoever built the root; never write beneath it.
            if unsafe { state.tables[0].entry(index).read_volatile() } != 0 { return Err(Error::Busy); }
            added.push(Table::new(index)?);
        }
        state.tables.try_reserve(added.len()).map_err(|_| Error::NoMemory)?;
        for table in added {
            unsafe { asm!("dsb oshst"); state.tables[0].entry(table.index).write_volatile((table.physical >> 4) | 1); }
            state.tables.push(table);
        }
        Ok(())
    }

    pub fn unmap(&self, iova: u64, len: u64) -> Result<(), Error> {
        if self.group.failed.load(Ordering::Acquire) { return Err(Error::AccessDenied); }
        let mut state = self.state.lock();
        let index = state.mappings.iter().position(|m| m.iova == iova && m.len == len).ok_or(Error::NotFound)?;
        for address in (iova..iova + len).step_by(PAGE as usize) {
            let table = state.tables.iter().find(|t| t.index == (address >> 25) as usize).unwrap();
            unsafe { table.entry((address >> 14 & 2047) as usize).write_volatile(0); }
        }
        for stream in &self.streams {
            if let Err(error) = stream.flush() { self.group.failed.store(true, Ordering::Release); return Err(error); }
        }
        state.mappings.swap_remove(index);
        Ok(())
    }
}
/// One PMGR power-state word: request `target` (15 active, 0 off) as Linux's apple_pmgr_ps_set does (target in
/// bits 3:0, actual in 7:4, flags written zero), and wait up to 100 ms for the actual state to follow.
fn pmgr_state(word: u64, target: u32) -> bool {
    let value = io::read32(word);
    if value >> 4 & 15 == target && value & 15 == target { return true; }
    io::write32(word, value & !(0xf | 3 << 8 | 1 << 28) | target);
    let until = crate::platform::ticks().saturating_add(crate::time::tick_hz() / 10);
    while io::read32(word) >> 4 & 15 != target {
        if crate::platform::ticks() >= until { return false; }
        core::hint::spin_loop();
    }
    true
}

impl LegacyDomain {
    /// The owner has gone, cleanly or not, and the streams are disabled. True if registers only the kernel
    /// trusts show the master stopped, so the group can go to a new owner (DRIVER-RESTART.md §3).
    fn master_stopped(&self) -> bool {
        match self.group.master {
            // Unpowered, or powered with every channel stopped and its rings empty (dart_admac.rs). The kernel
            // never powers it off: apple-pmgr owns that word, and a next run that found ADMAC unpowered behind
            // its back would fault on its first register access, resetting the machine with no log.
            Master::Admac { .. } => admac_stopped(self.group.master),
            // A coprocessor whose CPU no longer runs. One still running stays reserved.
            Master::Asc { control } => io::read32(mem::map_mmio(control, 4)) & (1 << 4) == 0,
            Master::Usb { controller, power, reset } => {
                // Unpowered, its registers must not be read, and it cannot master the bus.
                if io::read32(mem::map_mmio(power, 4)) >> 4 & 15 == 0 { return true; }
                // Held in reset by its PHY, as an owner leaves it before a restart: it cannot master the bus, and
                // its registers don't answer. The next owner releases the reset before creating its domain.
                if reset.is_some_and(|reset| io::read32(mem::map_mmio(reset, 4)) & 1 == 0) { return true; }
                let usb = mem::map_mmio(controller, 0x10000);
                let cap = io::read32(usb) & 0xff;
                if !(0x20..=0x100).contains(&cap) { return false; }
                // xHCI: clear Run/Stop and wait for HCHalted, as creation requires (the spec allows 16 ms).
                let (command, status) = (usb + cap as u64, usb + cap as u64 + 4);
                io::write32(command, io::read32(command) & !1);
                let until = crate::platform::ticks().saturating_add(crate::time::tick_hz() / 10);
                while io::read32(status) & 1 == 0 {
                    if crate::platform::ticks() >= until { return false; }
                    core::hint::spin_loop();
                }
                true
            }
            // The ISP's coprocessor cannot run without its inner power domains (isp_set0..12), which its owner
            // turns off when a session ends and then gives the group back. Released when all thirteen read off,
            // or all read on and the coprocessor's run bit is clear; its registers are read only then, as with a
            // domain off a read never returns. The kernel never writes these domains. An owner that died with
            // the coprocessor running leaves the group reserved. With the domains off the release also turns
            // isp_sys off (see Drop).
            Master::Isp { control, sets, .. } => {
                let sets = mem::map_mmio(sets, 0x68);
                let actual = |index: u64| io::read32(sets + index * 8) >> 4 & 15;
                (0..13u64).all(|index| actual(index) == 0)
                    || (0..13u64).all(|index| actual(index) == 15) && io::read32(mem::map_mmio(control, 4)) & 0x10 == 0
            }
            // Its firmware keeps running on these tables: never released.
            Master::AdoptedAsc { .. } => false,
        }
    }
}

/// ADMAC proven stopped (dart_admac.rs): unpowered, or powered with every channel stopped by the kernel and no
/// descriptor left. Its stop bits and ring resets are the only writes; an engine in a power transition or held
/// by PMGR is left alone and counts as running.
fn admac_stopped(master: Master) -> bool {
    let Master::Admac { power, registers, channels } = master else { return false };
    let power = mem::map_mmio(power, 4);
    // Mapping touches no device register.
    let window = mem::map_mmio(registers, admac::desc_ring(channels));
    let result = admac::stop(|| io::read32(power), channels, |at| io::read32(window + at), |at, value| io::write32(window + at, value));
    match result {
        Some(Ok(admac::Stopped::Quiesced)) => crate::println!("dart: ADMAC was powered: all {channels} channels stopped, rings empty"),
        Some(Ok(admac::Stopped::Unpowered)) => {}
        Some(Err(ch)) => crate::println!("dart: ADMAC channel {ch} still holds a descriptor after its stop"),
        None => crate::println!("dart: ADMAC power {:#x}: neither off nor on, not touched", io::read32(power)),
    }
    matches!(result, Some(Ok(_)))
}

impl Drop for LegacyDomain {
    fn drop(&mut self) {
        // ADMAC stops while its owner's pages are still mapped: a crashed run leaves it running, and its last
        // bursts must land in those pages rather than fault the blocked stream, which would keep the group
        // reserved until reboot. Then 1 ms for bursts already issued.
        let early = matches!(self.group.master, Master::Admac { .. }) && !self.adopted;
        let stopped = early.then(|| {
            let stopped = self.master_stopped();
            let until = crate::platform::ticks().saturating_add(crate::time::tick_hz() / 1000 + 1);
            while crate::platform::ticks() < until { core::hint::spin_loop(); }
            stopped
        });
        // An adopted stream still serves its coprocessor: keep it translating and keep our pages mapped.
        if !self.adopted { for stream in &self.streams { stream.disable(); let _ = stream.flush(); } }
        let (base, sid) = self.streams.first().map_or((0, 0), |s| (s.base, s.sid));
        if !self.adopted && !self.group.failed.load(Ordering::Acquire) && stopped.unwrap_or_else(|| self.master_stopped()) {
            // Dropping the state frees the tables and unpins every mapping.
            *self.state.get_mut() = State { tables: Vec::new(), mappings: Vec::new(), devices: Vec::new() };
            // With isp_sys left on, the ISP's inner domains 1 and 2 did not come back after a session and the
            // firmware did not restart (results/apple-m2/m2-camera/run-277*). With all thirteen off, power-cycle
            // it as Linux does between sessions. The next take raises it and programs the DARTs afresh.
            if let Master::Isp { power, sets, .. } = self.group.master {
                let sets = mem::map_mmio(sets, 0x68);
                if (0..13u64).all(|index| io::read32(sets + index * 8) >> 4 & 15 == 0) {
                    // The fault handler reads the DARTs' registers, which do not answer without isp_sys. The
                    // next take enables the line again.
                    crate::irq::mask_reserved_dart_irq(self.group.irq);
                    let power = mem::map_mmio(power, 4);
                    let word = io::read32(power);
                    let off = pmgr_state(power, 0);
                    crate::println!("dart: isp_sys power {word:#x} -> {:#x}{}", io::read32(power), if off { "" } else { ": did not turn off" });
                }
            }
            self.group.busy.store(false, Ordering::Release);
            crate::println!("dart: group of stream {sid} at {base:#x} released: its master has stopped");
            return;
        }
        if !self.adopted {
            crate::println!("dart: group of stream {sid} at {base:#x} stays reserved until reboot: its master may still run");
        }
        let state = core::mem::replace(self.state.get_mut(), State { tables: Vec::new(), mappings: Vec::new(), devices: Vec::new() });
        QUARANTINE.lock().push(state);
        // Keep the group reserved: its master may still write, so reboot is the teardown boundary.
    }
}

/// A running stream's own tables, which another owner built. Reads only; they may change after a read.
/// `root` is where the kernel reaches the stream's root table.
struct Foreign { root: u64 }
impl Foreign {
    const ADDRESS: u64 = 0x3f_ffff_fc00;
    fn of(base: u64, sid: u32) -> Option<Self> {
        let root = ttbr_root(io::read32(mem::map_mmio(base, 0x4000) + 0x1400 + sid as u64 * 4))?;
        Some(Self { root: foreign_table(root)? })
    }
    fn read(table: u64, index: usize) -> u64 {
        // SAFETY: `table` maps a whole 16 KiB table page and `index` < ENTRIES.
        unsafe { ((table + index as u64 * 8) as *const u64).read_volatile() }
    }
    /// Where the kernel reaches the second-level table an entry points to.
    fn table(entry: u64) -> Option<u64> {
        if entry & 1 == 0 { return None; }
        foreign_table((entry & Self::ADDRESS) << 4)
    }
    /// The 16 KiB page `iova` translates to.
    fn translate(&self, iova: u64) -> Option<u64> {
        let first = (iova >> 25) as usize;
        if first >= ENTRIES { return None; }
        let leaf = Self::read(Self::table(Self::read(self.root, first))?, (iova >> 14 & 2047) as usize);
        (leaf & 1 != 0).then_some((leaf & Self::ADDRESS) << 4)
    }
    /// The lowest device address that maps the 16 KiB page holding `physical`.
    fn find(&self, physical: u64) -> Option<u64> {
        let target = physical & !(PAGE - 1);
        for first in 0..ENTRIES {
            let Some(table) = Self::table(Self::read(self.root, first)) else { continue };
            for second in 0..ENTRIES {
                let leaf = Self::read(table, second);
                if leaf & 1 != 0 && (leaf & Self::ADDRESS) << 4 == target {
                    return Some(((first as u64) << 25 | (second as u64) << 14) + (physical - target));
                }
            }
        }
        None
    }
}

/// The device address at which a running stream's own tables map all of
/// `physical..physical + len` contiguously, as m1n1's dart_search finds
/// iBoot's framebuffer.
pub fn find_adopted(base: u64, sid: u32, physical: u64, len: u64) -> Option<u64> {
    let tables = Foreign::of(base, sid)?;
    let iova = tables.find(physical)?;
    let first = physical & !(PAGE - 1);
    let pages = (physical + len.max(1)).div_ceil(PAGE) - first / PAGE;
    (0..pages).all(|i| tables.translate((iova & !(PAGE - 1)) + i * PAGE) == Some(first + i * PAGE)).then_some(iova)
}

pub fn handle_fault(source: u32) -> bool {
    if sio::handle_fault(source) { return true; }
    if pcie::handle_fault(source) { return true; }
    let registry = GROUPS.lock();
    let sharing: Vec<_> = registry.groups.iter().filter(|g| g.irq == source).collect();
    if sharing.is_empty() { return false; }
    // Groups may share one fault line (the DCP and display DARTs do). Block the
    // groups whose DART reports the error; if none does, block them all.
    let flagged = |g: &Group| g.streams.iter().any(|&(base, _)| fault::flagged(io::read32(mem::map_mmio(base, 0x4000) + fault::ERROR)));
    let any = sharing.iter().any(|g| flagged(g));
    for group in sharing.into_iter().filter(|g| !any || flagged(g)) {
        let first = !group.failed.swap(true, Ordering::AcqRel);
        for &(base, sid) in &group.streams {
            let base = mem::map_mmio(base, 0x4000);
            // Blocked, acknowledged and masked: see dart_fault.rs. Before the full acknowledgement a faulting
            // ISP starved the machine (results/apple-m2/m2-camera/run-1).
            let (error, address) = fault::block(sid, |at| io::read32(base + at), |at, value| io::write32(base + at, value));
            if first {
                // The stream that faulted is in the error word (bits 27:20); `sid` is the group's registered one.
                crate::println!("dart: blocked faulting group at {base:#x}, stream {sid} (faulting stream {}), error {error:#x}, IOVA {address:#x}",
                    error >> 20 & 0xff);
            }
        }
    }
    true
}

use crate::board::pcie_dma as pcie;
use crate::board::sio_admac_deny as sio;
pub(crate) use pcie::{resources as pcie_resources,process_dying as pcie_process_dying,msi_scope as pcie_msi_scope};
enum DomainKind {Legacy(LegacyDomain),Pcie(pcie::View)}
pub struct Domain(DomainKind);
impl Domain {
    pub fn new()->Result<Self,Error>{LegacyDomain::new().map(|d|Self(DomainKind::Legacy(d)))}
    pub fn new_platform_for(p:&Arc<crate::process::Process>,device:u64)->Result<Self,Error>{
        if device==pcie::SCOPE{return pcie::View::create(p,device).map(|v|Self(DomainKind::Pcie(v)))}
        LegacyDomain::new_platform(device).map(|d|Self(DomainKind::Legacy(d)))
    }
    pub fn retained_pcie(&self)->bool{matches!(self.0,DomainKind::Pcie(_))}
    /// A PCIe View handed to `p` by a driver's earlier run passes to it (owner.rs `adopt`).
    fn adopt(&self,p:&crate::process::Process){
        if let DomainKind::Pcie(v)=&self.0{let current=crate::sched::current_process();if core::ptr::eq(Arc::as_ptr(&current),p){v.adopt(&current)}}
    }
    pub fn authorize(&self,p:&crate::process::Process)->Result<(),Error>{self.adopt(p);match &self.0{DomainKind::Legacy(_)=>Ok(()),DomainKind::Pcie(v)=>v.authorize(p)}}
    pub fn attach(&self,bdf:u16)->Result<(),Error>{match &self.0{DomainKind::Legacy(d)=>d.attach(bdf),DomainKind::Pcie(_)=>Err(Error::NotSupported)}}
    pub fn map_for(&self,p:&crate::process::Process,m:Arc<Memory>,o:u64,l:u64,i:u64,f:u64)->Result<(),Error>{self.adopt(p);match &self.0{DomainKind::Legacy(d)=>d.map(m,o,l,i,f),DomainKind::Pcie(v)=>v.map(p,m,o,l,i,f)}}
    pub fn unmap(&self,i:u64,l:u64)->Result<(),Error>{match &self.0{DomainKind::Legacy(d)=>d.unmap(i,l),DomainKind::Pcie(_)=>Err(Error::NotSupported)}}
    pub fn close_for(&self,p:&crate::process::Process){if let DomainKind::Pcie(v)=&self.0{v.close_for(p)}}
}
