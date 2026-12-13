//! Empty, unowned C1MSX socket only. Ricoh 5C475 data sheet rev 1.1a
//! (https://pcmcia-cs.sourceforge.net/specs/5C475E.pdf), §§5.4, 6.4–6.5, 7.5.
//! Use the standard type-2/Yenta registers, not undocumented Ricoh power modes.
//! In particular, an empty secondary bus does not exclude an unpowered or 16-bit card.
use super::{ConfigSpace, Fault, Result};

pub(crate) const BDF: u16 = 18 << 3;
pub(crate) const ID: u32 = 0x0475_1180;
const CLASS_REV: u32 = 0x06070080;
const SONY: u32 = 0x80ec_104d;

/// One observation; reads only, no force/test, clear-on-read ExCA CSC, or W1C.
#[derive(Clone, Copy, Debug)]
pub struct Socket {
    pub event: u32,
    pub mask: u32,
    pub state: u32,
    pub control: u32,
    pub exca_status: u8,
    pub exca_power: u8,
    pub exca_irq_mask: u8,
    pub exca_detect: u8,
}

impl Socket {
    fn empty(self) -> Result<()> {
        // Require *both* CCD# high (opposite polarity at ExCA 801h), both
        // voltage-capable socket bits, no card type, voltage sense, data loss,
        // active power or interrupt. Refuse stale indications rather than clear.
        if self.state != 0x3000_0006 || self.exca_status & 0x4c != 0 {
            return Err(Fault(BDF, "CardBus socket not proven empty and unpowered"));
        }
        // No Vcc/Vpp request (bit 7 only stops CCLK); no ExCA power request
        // or auto-power-on-detect (802h bit 5). Insertion cannot power a card.
        if self.control & !0x80 != 0 || self.exca_power & 0x3f != 0 {
            return Err(Fault(BDF, "CardBus socket power armed"));
        }
        if self.mask != 0 || self.exca_irq_mask & 0xf != 0 || self.exca_detect & 0x10 != 0 {
            return Err(Fault(BDF, "CardBus socket event delivery armed"));
        }
        // CCD events latch regardless of mask and are W1C. A remove/reinsert
        // (or contact bounce) is not equivalent to a stable empty socket.
        if self.event != 0 {
            return Err(Fault(BDF, "latched CardBus socket event"));
        }
        Ok(())
    }
}

pub(crate) fn identity(c: &mut impl ConfigSpace) -> bool {
    c.read32(BDF, 0) == ID
        && c.read32(BDF, 8) == CLASS_REV
        && c.read32(BDF, 0xc) >> 16 & 0xff == 2
        && c.read32(BDF, 0x40) == SONY
}

/// Never map low memory, including the C1MSX's hidden Crusoe RAM (384 MiB
/// max installed). Require a decoded, page-aligned firmware socket page.
pub(crate) fn valid_base(base: u32) -> bool {
    base >= 0x2000_0000 && base & 0xfff == 0 && base != 0xffff_f000
}

pub(super) fn verify(c: &mut impl ConfigSpace, base: u32, command: u16) -> Result<()> {
    if !identity(c) || c.read32(BDF, 0x10) != base || !valid_base(base) {
        return Err(Fault(BDF, "CardBus identity/socket base"));
    }
    // XP probe-1-xp/Pci.bin in results/vaio-c1msx-unattended-20261212:
    // type-2 capability list starts at dc (not the type-0 pointer at 34).
    // D0, PME disabled, no pending PME. Do not transition or acknowledge it.
    let cs = c.read32(BDF, 4);
    if cs as u16 != command
        || !matches!(command, 3 | 7)
        || cs & (1 << 20) == 0
        || c.read32(BDF, 0x14) as u8 != 0xdc
        || c.read32(BDF, 0xdc) as u16 != 1
        || c.read32(BDF, 0xe0) & 0x8103 != 0
    {
        return Err(Fault(BDF, "CardBus command/PM state"));
    }
    // 5C475 §5.4, Misc Control (82h) interface-busy: deasserted when
    // internal buffers are empty. Do not stop an outstanding transfer or
    // a bridge configured as a distributed DMA slave (90h bit 0).
    if c.read32(BDF, 0x80) & (1 << 18) != 0 || c.read32(BDF, 0x90) & 1 != 0 {
        return Err(Fault(BDF, "CardBus buffers busy or legacy DMA enabled"));
    }
    c.ricoh_socket(base)
        .ok_or(Fault(BDF, "no retained CardBus socket mapping"))?
        .empty()
}

/// Called *after* full PARK inventory, child walk and route checks. The final
/// event read in verify brackets the command write. Do not undo inhibition on
/// any path: after the last sample a card could be inserted at any time.
pub(super) fn inhibit(c: &mut impl ConfigSpace, base: u32, command: u16) -> Result<u16> {
    verify(c, base, command)?;
    let stopped = command & !4;
    if command != stopped {
        c.write16(BDF, 4, stopped); // PCI Command only, never Status
    }
    verify(c, base, stopped)?;
    Ok(stopped)
}

/// Retain only the firmware-assigned socket page for the lifetime of pcid.
/// Never rebase this mapping from config read after sleep, nor probe a BAR.
#[cfg(all(feature = "native", any(target_arch = "x86", target_arch = "x86_64")))]
#[derive(Clone, Copy)]
pub(crate) struct Mapping {
    base: u32,
    va: usize,
}

#[cfg(all(feature = "native", any(target_arch = "x86", target_arch = "x86_64")))]
impl Mapping {
    pub(crate) fn claim(
        c: &mut impl ConfigSpace,
        resource: Option<dross_rt::Handle>,
    ) -> Option<Self> {
        use dross_rt::{println, sys};
        if !identity(c) {
            return None;
        }
        let base = c.read32(BDF, 0x10);
        let result = (|| {
            if !valid_base(base) {
                return None;
            }
            let mem = sys::mem_physical(resource?, base.into(), 4096).ok()?;
            let va = sys::vm_map(mem, 0, 4096, 0, dross_abi::vm::READ);
            let _ = sys::close(mem);
            Some(Self {
                base,
                va: usize::try_from(va.ok()?).ok()?,
            })
        })();
        println!(
            "pcid: Ricoh CardBus socket base={base:08x} read-only mapping={}",
            result.is_some()
        );
        result
    }

    pub(crate) fn sample(self, base: u32) -> Option<Socket> {
        if self.base != base {
            return None;
        }
        // SAFETY: the read-only device mapping spans 4 KiB. Offsets and widths
        // below are fixed, aligned and in-page. Single pcid config owner.
        let word = |o: usize| unsafe { core::ptr::read_volatile((self.va + o) as *const u32) };
        let byte = |o: usize| unsafe { core::ptr::read_volatile((self.va + o) as *const u8) };
        let s = Socket {
            mask: word(4),
            state: word(8),
            control: word(0x10),
            exca_status: byte(0x801),
            exca_power: byte(0x802),
            exca_irq_mask: byte(0x805),
            exca_detect: byte(0x816),
            // Last: catches insertion/removal during the other reads. Only
            // read ExCA registers individually; 804h would acknowledge CSC.
            event: word(0),
        };
        if s.empty().is_err() {
            dross_rt::println!("pcid: Ricoh socket: {s:x?}");
        }
        Some(s)
    }
}
