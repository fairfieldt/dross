//! Kernel owner for the Deck's unused LPC/8237 DMA paths. All mappings are
//! retained before init; no allocation or remapping is needed on firmware wake.
use super::fch_policy::{self as policy, Io, Proof};
use crate::{firmware::Acpi, mem, time};
use core::sync::atomic::{AtomicBool, Ordering};
use dross_abi::Error;
use spin::Mutex;
use x86_64::instructions::{interrupts, port::Port};

struct BoardIo {
    cfg: u64,
    pm: u64,
    espi: u64,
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
}
struct Owner {
    io: BoardIo,
    proof: Proof,
}
static OWNER: Mutex<Option<Owner>> = Mutex::new(None);
static OWNED: AtomicBool = AtomicBool::new(false);
static PORTS_RESERVED: AtomicBool = AtomicBool::new(false);

pub fn owned_bdf() -> Option<u16> {
    OWNED.load(Ordering::Acquire).then_some(policy::LPC_BDF)
}
pub fn controller_io_owned(base: u64, size: u64) -> bool {
    PORTS_RESERVED.load(Ordering::Acquire) && policy::controller_ports_overlap(base, size)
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
    interrupts::without_interrupts(|| {
        // Log the complete read-only diagnostic even if an independent DMA
        // path is unknown/active. Never treat zero/all-ones decode as inactive.
        crate::println!("pm: LPC DMA probe {:x?}", policy::observe(&mut io));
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
                *OWNER.lock() = Some(Owner { io, proof });
                OWNED.store(true, Ordering::Release);
                crate::println!("pm: kernel owns LPC 00:14.3, unused ISA DMA reset/masked");
            }
            Err(error) => {
                let _ = report(error);
            }
        }
    });
}
/// Read-only: preflight must never repair state changed by AML or another owner.
pub fn check() -> Result<(), Error> {
    let mut guard = OWNER.lock();
    if let Some(owner) = guard.as_mut() {
        policy::check(&mut owner.io, owner.proof).map_err(report)?;
    }
    Ok(())
}
/// Firmware may reset unused legacy controllers on S3. Re-establish our known
/// parked state before retained AMDVI resumes. Independent ROM/eSPI activity,
/// changed identity/decode or failed readback must instead fail-stop the caller.
pub fn resume() -> Result<(), Error> {
    let mut guard = OWNER.lock();
    if let Some(owner) = guard.as_mut() {
        policy::park(&mut owner.io, Some(owner.proof)).map_err(report)?;
    }
    Ok(())
}
