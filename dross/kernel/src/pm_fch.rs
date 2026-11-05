//! Kernel owner for the Deck's unused LPC/8237 DMA paths. All mappings are
//! retained before init; no allocation or remapping is needed on firmware wake.
use super::espi_query;
use super::fch_policy::{self as policy, Io, Proof};
use crate::{cpu, firmware::Acpi, mem, time};
use core::sync::atomic::{AtomicBool, Ordering};
use dross_abi::Error;
use spin::Mutex;
use x86_64::instructions::{interrupts, port::Port};

struct BoardIo {
    cfg: u64,
    pm: u64,
    espi: u64,
    command_irq23: Option<(u64, u32)>,
    boot_claim: bool,
    config_owner: Option<espi_query::Owner>,
    query_failed: bool,
    firmware_wake: bool,
    query_phase: espi_query::Phase,
}
impl Io for BoardIo {
    fn cfg8(&mut self, offset: u16) -> u8 {
        unsafe { ((self.cfg + u64::from(offset)) as *const u8).read_volatile() }
    }
    fn cfg32(&mut self, offset: u16) -> u32 {
        unsafe { ((self.cfg + u64::from(offset)) as *const u32).read_volatile() }
    }
    fn write_cfg8(&mut self, offset: u16, value: u8) {
        unsafe { ((self.cfg + u64::from(offset)) as *mut u8).write_volatile(value) }
    }
    fn pm8(&mut self, offset: u16) -> u8 {
        unsafe { ((self.pm + u64::from(offset)) as *const u8).read_volatile() }
    }
    fn espi32(&mut self, offset: u16) -> u32 {
        unsafe { ((self.espi + u64::from(offset)) as *const u32).read_volatile() }
    }
    fn in8(&mut self, port: u16) -> u8 {
        unsafe { Port::<u8>::new(port).read() }
    }
    fn out8(&mut self, port: u16, value: u8) {
        unsafe { Port::<u8>::new(port).write(value) }
        // Conservative programming spacing for the legacy controller, not a
        // claim that this delay acknowledges or drains fabric transactions.
        time::delay_us(1);
    }
    fn fresh_slave_configuration(&mut self) -> Result<policy::SlaveConfig, policy::Error> {
        ESPI_RESERVED.store(true, Ordering::Release);
        if self.query_failed {
            return Err(policy::Error::EspiQuery);
        }
        self.query_phase = if self.config_owner.is_none() {
            espi_query::Phase::Boot
        } else if self.firmware_wake {
            espi_query::Phase::FirmwareWake
        } else {
            espi_query::Phase::Owned
        };
        self.firmware_wake = false;
        self.boot_claim = true;
        let result = if let Some(mut owner) = self.config_owner {
            let result = owner.refresh(self, self.query_phase);
            self.config_owner = Some(owner);
            result
        } else {
            espi_query::Owner::boot(self).map(|(owner, values)| {
                self.config_owner = Some(owner);
                values
            })
        };
        self.boot_claim = false;
        crate::println!("pm: eSPI {:?} validation {result:x?}", self.query_phase);
        if result == Err(espi_query::Error::InterruptRestore) {
            crate::log::emergency(format_args!(
                "pm: eSPI command interrupt restore unverified; retaining owner for watchdog recovery"
            ));
            cpu::halt_forever();
        }
        result
            .map(|values| policy::SlaveConfig {
                general: values[0],
                peripheral: values[1],
            })
            .map_err(|_| {
                self.query_failed = true;
                policy::Error::EspiQuery
            })
    }
}
impl espi_query::Io for BoardIo {
    fn read32(&mut self, offset: u16) -> u32 {
        self.espi32(offset)
    }
    fn write32(&mut self, offset: u16, value: u32) {
        unsafe { ((self.espi + u64::from(offset)) as *mut u32).write_volatile(value) }
    }
    fn now_us(&mut self) -> u64 {
        time::now_ns() / 1000
    }
    fn relax(&mut self) {
        core::hint::spin_loop();
    }
}
fn ioapic_read(at: u64, index: u32) -> u32 {
    unsafe {
        (at as *mut u32).write_volatile(index);
        ((at + 16) as *const u32).read_volatile()
    }
}
// Only before init: no other CPU/device driver uses the IOREGSEL window yet.
// Selector writes read the existing route; no redirection entry is changed.
fn command_irq23(acpi: &Acpi) -> Option<(u64, u32)> {
    if !acpi.madt.checksum_ok {
        return None;
    }
    let madt = acpi::madt::Madt::parse(&acpi.madt).ok()?;
    let mut found = None;
    for entry in madt.entries() {
        if let acpi::madt::Entry::IoApic {
            address, gsi_base, ..
        } = entry.ok()?
        {
            if gsi_base > 23 || address == 0 || address & 0xfff != 0 {
                continue;
            }
            let at = mem::map_mmio(u64::from(address), 0x20);
            let version = ioapic_read(at, 1);
            if version == 0 || version == u32::MAX {
                return None;
            }
            let count = ((version >> 16) & 255) + 1;
            if 23 - gsi_base < count {
                if found.is_some() {
                    return None;
                }
                found = Some((at, 0x10 + 2 * (23 - gsi_base)));
            }
        }
    }
    found
}
impl espi_query::BootIo for BoardIo {
    fn isolation(&mut self) -> espi_query::Isolation {
        let smi = self.pm - 0x100;
        espi_query::Isolation {
            exclusive_cpu0_irqs_off: self.boot_claim
                && cpu::index() == 0
                && !interrupts::are_enabled(),
            irq23_low: self.command_irq23.map(|(at, index)| ioapic_read(at, index)),
            smi_status90: unsafe { ((smi + 0x90) as *const u32).read_volatile() },
            smi_controlc4: unsafe { ((smi + 0xc4) as *const u32).read_volatile() },
        }
    }
    fn record_history(
        &mut self,
        historical: espi_query::Snapshot,
        isolation: espi_query::Isolation,
    ) {
        crate::println!(
            "pm: eSPI {:?} mailbox claiming, retained historical {historical:x?}, isolation {isolation:x?}",
            self.query_phase
        );
    }
    fn record_query(&mut self, address: u16, result: Result<u32, espi_query::Error>) {
        crate::println!("pm: eSPI fresh GET_CONFIGURATION {address:#04x} {result:x?}");
    }
}
struct Owner {
    io: BoardIo,
    proof: Proof,
    quarantined: bool,
}
static OWNER: Mutex<Option<Owner>> = Mutex::new(None);
static OWNED: AtomicBool = AtomicBool::new(false);
static PORTS_RESERVED: AtomicBool = AtomicBool::new(false);
static ESPI_RESERVED: AtomicBool = AtomicBool::new(false);

#[cfg(feature="pm-no-sleep-write")]
#[derive(Clone,Copy,Debug)]
#[allow(dead_code)] // Named fields are intentionally inspected through Debug.
pub struct DiagnosticSnapshot {
    pub acpi_config:u32,
    pub reset_control1:u8,
    pub pci_control:u32,
    pub smi_control4:u32,
    pub watchdog_control:u32,
    pub watchdog_count:u32,
}
/// Read-only exact-owner snapshot. Never wait behind another CPU, acknowledge
/// SMI/status, change wake routing, or touch watchdog START/TRIGGER.
#[cfg(feature="pm-no-sleep-write")]
pub fn diagnostic_snapshot()->Option<DiagnosticSnapshot> {
    let guard=OWNER.try_lock()?;
    let pm=guard.as_ref()?.io.pm;
    let read32=|at:u64|unsafe{(at as *const u32).read_volatile()};
    Some(DiagnosticSnapshot {
        acpi_config:read32(pm+0x74),
        reset_control1:unsafe{((pm+0xbe) as *const u8).read_volatile()},
        pci_control:read32(pm+8),
        smi_control4:read32(pm-0x100+0xb0),
        watchdog_control:read32(pm+0x800),
        watchdog_count:read32(pm+0x804),
    })
}

/// Firmware leaves the recovery watchdog stopped after S3. Run it again before
/// restoring anything else, so a hang during restoration still resets the machine.
pub fn restart_watchdog_after_wake() {
    let Some(guard) = OWNER.try_lock() else { return };
    let Some(owner) = guard.as_ref() else { return };
    let (control, count) = ((owner.io.pm + 0x800) as *mut u32, (owner.io.pm + 0x804) as *mut u32);
    unsafe {
        let before = control.read_volatile();
        count.write_volatile(120);
        control.write_volatile((before | 1) & !(1 << 3));
        control.write_volatile(control.read_volatile() | 0x80);
    }
}

pub fn owned_bdf() -> Option<u16> {
    OWNED.load(Ordering::Acquire).then_some(policy::LPC_BDF)
}
pub fn controller_io_owned(base: u64, size: u64) -> bool {
    PORTS_RESERVED.load(Ordering::Acquire) && policy::controller_ports_overlap(base, size)
}
pub fn configuration_mmio_owned(base: u64, size: u64) -> bool {
    ESPI_RESERVED.load(Ordering::Acquire) && policy::configuration_page_overlaps(base, size)
}
fn report(error: policy::Error) -> Error {
    crate::println!("pm: LPC DMA policy refused {error:?}");
    match error {
        policy::Error::Identity | policy::Error::Layout | policy::Error::EspiUnknown => {
            Error::NotFound
        }
        _ => Error::Busy,
    }
}
/// Called once before init can allocate an ISA client or enable controller I/O.
/// Dross has no ISA DMA allocator or clients. Preserve that invariant rather
/// than later trying to drain an unknown owner's programmed transfers.
pub fn configure(acpi: &Acpi) {
    let Some(cfg_phys) = acpi
        .mcfg
        .as_ref()
        .filter(|t| t.checksum_ok)
        .and_then(|t| acpi::mcfg::ranges(t).ok())
        .and_then(|mut ranges| {
            ranges.find_map(|r| {
                (r.segment == 0 && r.base & 0xfffff == 0)
                    .then(|| r.function(0, 0x14, 3))
                    .flatten()
            })
        })
    else {
        return;
    };
    let cfg = mem::map_mmio(cfg_phys, 0x1000);
    // Identify before accessing fixed FCH/eSPI mappings. BAR0 on this function
    // is a write-only IOAPIC base, not an endpoint BAR: never probe it.
    let mut io = BoardIo {
        cfg,
        pm: 0,
        espi: 0,
        command_irq23: None,
        boot_claim: false,
        config_owner: None,
        query_failed: false,
        firmware_wake: false,
        query_phase: espi_query::Phase::Boot,
    };
    if io.cfg32(0) != policy::LPC_ID {
        return;
    }
    if io.cfg32(8) != policy::LPC_CLASS_REV || io.cfg32(0x2c) != policy::LPC_SUBSYSTEM {
        crate::println!("pm: LPC DMA owner unsupported identity/class/subsystem");
        return;
    }
    let legacy = acpi
        .fadt
        .as_ref()
        .filter(|t| t.checksum_ok)
        .and_then(|t| acpi::fadt::Fadt::parse(t).ok())
        .is_some_and(|f| f.iapc_boot_arch & 1 != 0);
    let spi = io.cfg32(0xa0);
    if !legacy || spi & 0xffffff00 != policy::SPI_BASE {
        crate::println!("pm: LPC DMA owner unsupported legacy decode/SPI {spi:#x}");
        return;
    }
    io.pm = mem::map_mmio(0xfed80000, 0x1000) + 0x300;
    io.espi = mem::map_mmio(u64::from(spi & 0xffffff00) + 0x10000, 0x1000);
    io.command_irq23 = command_irq23(acpi);
    interrupts::without_interrupts(|| {
        // Log the complete read-only diagnostic even if an independent DMA
        // path is unknown/active. Never treat zero/all-ones decode as inactive.
        let snapshot = policy::observe(&mut io);
        crate::println!("pm: LPC DMA probe {snapshot:x?}");
        if snapshot.espi_cap == policy::ESPI_MASTER_CAP && snapshot.espi_control & 3 == 2 {
            // A host permission bit does not establish a running engine. Read
            // the slave's independent BME/channel configuration for diagnosis,
            // without changing either enable or claiming an upstream drain.
            crate::println!("pm: eSPI host probe {:x?}", espi_query::observe(&mut io));
            let decode = espi_query::observe_decode(&mut io);
            let lpc44 = io.cfg32(0x44);
            let lpc48 = io.cfg32(0x48);
            crate::println!(
                "pm: LPC PCI routing 44={lpc44:08x} 48={lpc48:08x}, ACPI62/66_enable={}",
                lpc44 & (1 << 30) != 0
            );
            crate::println!(
                "pm: eSPI IO decode {decode:x?}, explicit62={} explicit66={} subtractive={}",
                decode.explicit_io(0x62),
                decode.explicit_io(0x66),
                snapshot.espi_control & 4 != 0
            );
            // Read-only FCH SMI snapshot. In particular, do not acknowledge
            // the pending eSPI SMI bit or change global/source SMI enables.
            let smi = io.pm - 0x100;
            let (status90, trigger98, controlc4) = unsafe {
                (
                    ((smi + 0x90) as *const u32).read_volatile(),
                    ((smi + 0x98) as *const u32).read_volatile(),
                    ((smi + 0xc4) as *const u32).read_volatile(),
                )
            };
            crate::println!(
                "pm: FCH eSPI SMI status90={status90:08x} trigger98={trigger98:08x} controlc4={controlc4:08x}, pending146={} global_disabled={} route146={}",
                status90 & (1 << 18) != 0,
                trigger98 & (1 << 31) != 0,
                (controlc4 >> 4) & 3
            );
        }
        let proof = match policy::probe(&mut io) {
            Ok((_, proof)) => proof,
            Err(error) => {
                let _ = report(error);
                return;
            }
        };
        // Keep the reservation on any partial programming/readback failure.
        // This happens before init, so no existing userspace I/O bitmap exists.
        PORTS_RESERVED.store(true, Ordering::Release);
        match policy::park(&mut io, Some(proof)) {
            Ok(proof) => {
                crate::println!("pm: LPC DMA parked {:x?}", policy::observe(&mut io));
                *OWNER.lock() = Some(Owner {
                    io,
                    proof,
                    quarantined: false,
                });
                OWNED.store(true, Ordering::Release);
                crate::println!("pm: kernel owns LPC 00:14.3, unused ISA DMA reset/masked");
            }
            Err(error) => {
                let _ = report(error);
            }
        }
    });
}
/// Validation GETs only: never repair power/DMA state changed by AML or another owner.
pub fn check() -> Result<(), Error> {
    let mut guard = OWNER.lock();
    if let Some(owner) = guard.as_mut() {
        if owner.quarantined {
            return Err(Error::Busy);
        }
        if let Err(error) = policy::check(&mut owner.io, owner.proof) {
            owner.quarantined = true;
            if let Some(config) = owner.io.config_owner.as_mut() {
                config.quarantine();
            }
            return Err(report(error));
        }
    }
    Ok(())
}
/// Firmware may reset unused legacy controllers on S3. Re-establish our known
/// parked state before retained AMDVI resumes. Independent ROM/eSPI activity,
/// changed identity/decode or failed readback must instead fail-stop the caller.
pub fn resume(firmware_resumed: bool) -> Result<(), Error> {
    let mut guard = OWNER.lock();
    if let Some(owner) = guard.as_mut() {
        if owner.quarantined {
            return Err(Error::Busy);
        }
        owner.io.firmware_wake = firmware_resumed;
        if let Err(error) = policy::park(&mut owner.io, Some(owner.proof)) {
            owner.quarantined = true;
            if let Some(config) = owner.io.config_owner.as_mut() {
                config.quarantine();
            }
            return Err(report(error));
        }
    }
    Ok(())
}
