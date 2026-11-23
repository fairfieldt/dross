//! I/O APICs: wired device interrupts (GSIs), routed one at a time to a vector on a chosen CPU when a driver binds
//! the line (irq.rs `Interrupt::bind`). Every entry starts masked and is masked again when its binding goes.
//!
//! Trigger and polarity come from the MADT's interrupt source overrides for ISA lines, from ACPI's rule for the SCI
//! (level, active low) and PCI (level, active low) otherwise, or from the binder when it knows better (its `_CRS`).
//! A level-triggered line is masked when it fires and its EOI sent to the I/O APIC at once (explicitly where the I/O
//! APIC has an EOI register, version 0x20 and later; by switching the entry to edge and back otherwise), so a line
//! still asserted can't storm; IRQ_ACK unmasks it once the driver has served the device. With VT-d interrupt
//! remapping the entry is in remappable format and names a remapping entry that accepts only that I/O APIC's source
//! ID (iommu::remap_ioapic). AMD-Vi passes the I/O APIC's interrupts through unremapped (amd.rs: its device ID keeps
//! IV=0), so there the entry is in the ordinary format.
//!
//! Register layout and EOI: 82093AA I/O APIC datasheet; Linux arch/x86/kernel/apic/io_apic.c (`__eoi_ioapic_pin`).

use acpi::madt::{Entry, Madt};
use alloc::vec::Vec;
use dross_abi::Error;
use spin::Mutex;

use crate::firmware::Acpi;
use crate::println;

const IOREGSEL: usize = 0x00;
const IOWIN: usize = 0x10;
const EOI: usize = 0x40;
const MASKED: u64 = 1 << 16;
const LEVEL: u64 = 1 << 15;
const ACTIVE_LOW: u64 = 1 << 13;
const DELIVERY_PENDING: u32 = 1 << 12;
/// Remappable format (VT-d): the entry names a remapping entry, not a CPU.
const REMAPPABLE: u64 = 1 << 48;

/// How a line signals.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Trigger {
    pub level: bool,
    pub active_low: bool,
}

struct IoApic {
    id: u8,
    regs: u64,
    gsi_base: u32,
    count: u32,
    version: u8,
    /// What each entry holds, for a resume to write back.
    entries: Vec<u64>,
}

impl IoApic {
    fn read(&self, register: u32) -> u32 {
        // SAFETY: the I/O APIC's index/data window, mapped at init; IOAPICS's lock serializes the pair.
        unsafe {
            ((self.regs + IOREGSEL as u64) as *mut u32).write_volatile(register);
            ((self.regs + IOWIN as u64) as *mut u32).read_volatile()
        }
    }
    fn write(&self, register: u32, value: u32) {
        // SAFETY: as in `read`.
        unsafe {
            ((self.regs + IOREGSEL as u64) as *mut u32).write_volatile(register);
            ((self.regs + IOWIN as u64) as *mut u32).write_volatile(value);
        }
    }
    /// Writes entry `pin`: the high half first while it stays masked, so it never fires half written.
    fn set(&mut self, pin: u32, value: u64) {
        let low = 0x10 + 2 * pin;
        self.write(low, (self.read(low) | MASKED as u32) & !(LEVEL as u32));
        self.write(low + 1, (value >> 32) as u32);
        self.write(low, value as u32);
        self.entries[pin as usize] = value;
    }
}

static IOAPICS: Mutex<Vec<IoApic>> = Mutex::new(Vec::new());
/// ISA IRQ overrides: (source, gsi, MPS INTI flags).
static OVERRIDES: Mutex<Vec<(u8, u32, u16)>> = Mutex::new(Vec::new());
/// The SCI's GSI (FADT), which is level and active low unless an override says otherwise.
static SCI: Mutex<Option<u32>> = Mutex::new(None);

/// Finds every I/O APIC and masks all of its entries.
pub fn init(acpi: &Acpi) {
    let madt = Madt::parse(&acpi.madt).unwrap();
    let mut ioapics = IOAPICS.lock();
    let mut overrides = OVERRIDES.lock();
    for e in madt.entries().flatten() {
        match e {
            Entry::IoApic { id, address, gsi_base } => {
                let regs = crate::mem::map_mmio(address as u64, 0x1000);
                let mut ioapic = IoApic { id, regs, gsi_base, count: 0, version: 0, entries: Vec::new() };
                let version = ioapic.read(1);
                ioapic.count = (version >> 16 & 0xff) + 1;
                ioapic.version = version as u8;
                ioapic.entries = alloc::vec![MASKED; ioapic.count as usize];
                for pin in 0..ioapic.count {
                    ioapic.set(pin, MASKED);
                }
                println!("apic: ioapic {} at {:#x} version {:#x}, gsi {}-{}, all masked", id, address, ioapic.version, gsi_base,
                         gsi_base + ioapic.count - 1);
                ioapics.push(ioapic);
            }
            Entry::Override { bus: 0, source, gsi, flags } => overrides.push((source, gsi, flags)),
            _ => {}
        }
    }
    if let Some(f) = acpi.fadt.as_ref().and_then(|f| acpi::fadt::Fadt::parse(f).ok()) {
        let sci = overrides.iter().find(|o| o.0 as u16 == f.sci_irq).map_or(f.sci_irq as u32, |o| o.1);
        *SCI.lock() = Some(sci);
    }
}

/// How many GSIs the I/O APICs cover from 0: the size of the `gsi` resource.
pub fn gsi_count() -> u32 {
    IOAPICS.lock().iter().map(|a| a.gsi_base + a.count).max().unwrap_or(0)
}

/// The GSI an ISA IRQ arrives on, and how the firmware says it signals (MADT overrides; ISA's edge and active high
/// otherwise). For any other GSI: the SCI's level and active low, or PCI's.
pub fn default_trigger(gsi: u32) -> Trigger {
    // MPS INTI flags: polarity in bits 0-1 (1 high, 3 low), trigger in bits 2-3 (1 edge, 3 level); 0 conforms to the bus.
    let from_flags = |flags: u16, isa: bool| Trigger {
        active_low: match flags & 3 { 1 => false, 3 => true, _ => !isa },
        level: match flags >> 2 & 3 { 1 => false, 3 => true, _ => !isa },
    };
    if let Some(&(source, _, flags)) = OVERRIDES.lock().iter().find(|o| o.1 == gsi) {
        let isa = source < 16;
        let trigger = from_flags(flags, isa);
        // The SCI is level and active low (ACPI 5.2.9) unless its override says otherwise.
        if *SCI.lock() == Some(gsi) && flags == 0 {
            return Trigger { level: true, active_low: true };
        }
        return trigger;
    }
    if *SCI.lock() == Some(gsi) {
        return Trigger { level: true, active_low: true };
    }
    // ISA lines no override names are identity-mapped, edge and active high; anything above is PCI-like.
    if gsi < 16 { Trigger { level: false, active_low: false } } else { Trigger { level: true, active_low: true } }
}

/// The I/O APIC (its id) and pin for `gsi`.
pub fn locate(gsi: u32) -> Result<(u8, u32), Error> {
    IOAPICS.lock().iter().find(|a| (a.gsi_base..a.gsi_base + a.count).contains(&gsi)).map(|a| (a.id, gsi - a.gsi_base))
        .ok_or(Error::OutOfRange)
}

/// Where a routed line goes: straight to a CPU (`apic_id` and `vector`), or through VT-d remapping entry `index`.
pub enum Route {
    Direct { apic_id: u32, vector: u8 },
    Remapped { index: u16, vector: u8 },
}

/// Points `gsi` at `route`, masked. `unmask` lets it fire.
pub fn route(gsi: u32, route: Route, trigger: Trigger) -> Result<(), Error> {
    let mut ioapics = IOAPICS.lock();
    let a = ioapics.iter_mut().find(|a| (a.gsi_base..a.gsi_base + a.count).contains(&gsi)).ok_or(Error::OutOfRange)?;
    let mut value = MASKED | if trigger.level { LEVEL } else { 0 } | if trigger.active_low { ACTIVE_LOW } else { 0 };
    match route {
        // Fixed delivery, physical destination: an 8-bit APIC ID.
        Route::Direct { apic_id, vector } => {
            if apic_id > 0xff {
                return Err(Error::NotFound);
            }
            value |= vector as u64 | (apic_id as u64) << 56;
        }
        // VT-d remappable format: the handle in bits 49-63 and 11; the vector field must match the remapping
        // entry's vector, which a level-triggered EOI is matched against.
        Route::Remapped { index, vector } => {
            value |= REMAPPABLE | (index as u64 & 0x7fff) << 49 | (index as u64 >> 15 & 1) << 11 | vector as u64;
        }
    }
    let pin = gsi - a.gsi_base;
    a.set(pin, value);
    Ok(())
}

fn with_entry<T>(gsi: u32, f: impl FnOnce(&mut IoApic, u32) -> T) -> Option<T> {
    let mut ioapics = IOAPICS.lock();
    let a = ioapics.iter_mut().find(|a| (a.gsi_base..a.gsi_base + a.count).contains(&gsi))?;
    let pin = gsi - a.gsi_base;
    Some(f(a, pin))
}

pub fn mask(gsi: u32) {
    with_entry(gsi, |a, pin| {
        let value = a.entries[pin as usize] | MASKED;
        a.entries[pin as usize] = value;
        a.write(0x10 + 2 * pin, value as u32);
    });
}

pub fn unmask(gsi: u32) {
    with_entry(gsi, |a, pin| {
        let value = a.entries[pin as usize] & !MASKED;
        a.entries[pin as usize] = value;
        a.write(0x10 + 2 * pin, value as u32);
    });
}

/// Masks a level-triggered line that just fired and ends it at the I/O APIC (clears Remote IRR), so it stays quiet
/// until `unmask` while the device still asserts it.
pub fn fired_level(gsi: u32) {
    with_entry(gsi, |a, pin| {
        let value = a.entries[pin as usize] | MASKED;
        a.entries[pin as usize] = value;
        let low = 0x10 + 2 * pin;
        a.write(low, value as u32);
        if a.version >= 0x20 {
            // SAFETY: the EOI register of an I/O APIC that has one; the lock is held.
            unsafe { ((a.regs + EOI as u64) as *mut u32).write_volatile(value as u32 & 0xff) };
        } else {
            // Older I/O APICs: an entry switched to edge drops its Remote IRR.
            a.write(low, (value & !LEVEL) as u32);
            a.write(low, value as u32);
        }
    });
}

/// Masks the source and waits for an in-flight delivery to leave the I/O APIC
/// before changing its route. A timeout keeps the masked route reserved.
pub fn release(gsi: u32) -> bool {
    with_entry(gsi, |a, pin| {
        let low = 0x10 + 2 * pin;
        let value = a.entries[pin as usize] | MASKED;
        a.entries[pin as usize] = value;
        a.write(low, value as u32);
        let deadline = crate::time::now_ns().saturating_add(1_000_000);
        while a.read(low) & DELIVERY_PENDING != 0 {
            if crate::time::now_ns() >= deadline {
                return false;
            }
            core::hint::spin_loop();
        }
        a.set(pin, MASKED);
        true
    }).unwrap_or(false)
}

/// After a resume: every entry as it was (the I/O APICs lost them).
pub fn restore() {
    let mut ioapics = IOAPICS.lock();
    for a in ioapics.iter_mut() {
        for pin in 0..a.count {
            let value = a.entries[pin as usize];
            a.set(pin, value);
        }
    }
}
