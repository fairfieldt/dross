//! The C1MSX's unused **legacy** RTL8139C. No writes to the device registers:
//! if firmware has left an engine active or a programmed buffer, it's not ours
//! to abort. See RTL8139-SLEEP.md for register semantics and scope.
use crate::function::ConfigSpace;
use dross_rt::pci::{Bar, Info};

pub const BDF: u16 = 0x0b << 3;
const ID: u32 = 0x8139_10ec;
const BASE: u16 = 0x2400;
type Result<T> = core::result::Result<T, &'static str>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    BeforeClients,
    Verify,
}

pub trait Registers {
    fn byte(&self, at: u16) -> u8;
    fn word(&self, at: u16) -> u16;
    fn dword(&self, at: u16) -> u32;
}

#[derive(PartialEq, Eq, Debug)]
pub struct Sample {
    cr: u8,
    imr: u16,
    cbr: u16,
    rbstart: u32,
    tsd: [u32; 4],
    tsad: [u32; 4],
    final_cr: u8,
}

impl Sample {
    fn read(r: &impl Registers) -> Self {
        Self {
            cr: r.byte(0x37),
            imr: r.word(0x3c), // Do not read/ack the adjacent ISR.
            cbr: r.word(0x3a),
            rbstart: r.dword(0x30),
            tsd: core::array::from_fn(|i| r.dword(0x10 + 4 * i as u16)),
            tsad: core::array::from_fn(|i| r.dword(0x20 + 4 * i as u16)),
            final_cr: r.byte(0x37),
        }
    }

    fn idle(&self) -> Result<()> {
        if self.cr != 1 || self.final_cr != 1 {
            return Err("RTL reset, Tx/Rx active, or receive buffer not empty");
        }
        if self.imr != 0 {
            return Err("RTL interrupts not masked");
        }
        if self.cbr != 0 || self.rbstart != 0 || self.tsad != [0; 4] {
            return Err("RTL firmware DMA buffer state");
        }
        if self.tsd != [1 << 13; 4] {
            return Err("RTL transmit descriptors not all unused/host-owned");
        }
        Ok(())
    }
}

fn command(c: &mut impl ConfigSpace) -> Result<u16> {
    if c.read32(0, 0) != 0x0395_1279
        || c.read32(7 << 3, 0) != super::ALI_M1533
        || c.read32(BDF, 0) != ID
        || c.read32(BDF, 8) != 0x0200_0010
        || c.read32(BDF, 0x0c) >> 16 & 0xff != 0
        || c.read32(BDF, 0x2c) != 0x80ec_104d
    {
        return Err("not the supported Sony RTL8139C");
    }
    let cs = c.read32(BDF, 4);
    if !matches!(cs as u16, 3 | 7) || c.read32(BDF, 0x10) != (u32::from(BASE) | 1) {
        return Err("RTL decode/command/BAR0 changed");
    }
    // Rev 1.4, sections 6.11 and 8: when exposed, the PM cap is at 50h.
    // Never wake or enable decode to obtain a sample.
    if super::power(c, BDF, cs).map_err(|_| "RTL PCI capabilities or power state")? != Some(0x50) {
        return Err("RTL D0 not proven");
    }
    Ok(cs as u16)
}

/// The only mutating call is before the first client request, never from a
/// sleep callback. Neither an owner release nor a wake re-enables BME.
pub fn examine<R: Registers>(
    c: &mut impl ConfigSpace,
    info: &Info,
    owned: bool,
    phase: Phase,
    claim: impl FnOnce(u16, u16) -> Result<R>,
    report: impl FnOnce(u32, Option<&Sample>),
) -> Result<()> {
    let bar = info.bars[0];
    if owned
        || info.bdf != BDF
        || info.vendor != 0x10ec
        || info.device != 0x8139
        || info.class != 0x020000
        || bar.flags != Bar::IO
        || bar.phys != u64::from(BASE)
        || bar.size != 0x100
    {
        return Err("RTL ownership/inventory/BAR0");
    }
    let old = command(c)?;
    if phase == Phase::Verify && old != 3 {
        return Err("RTL bus master not proven off");
    }
    let regs = claim(BASE, 0x44)?;
    let tcr = regs.dword(0x40);
    if tcr & 0x7cc0_0000 != 0x7400_0000 {
        report(tcr, None);
        return Err("not the supported RTL8139C TCR version");
    }
    let sample = Sample::read(&regs);
    if let Err(e) = sample.idle() {
        report(tcr, Some(&sample));
        return Err(e);
    }
    if command(c)? != old {
        return Err("RTL config changed during inspection");
    }
    if phase == Phase::BeforeClients && old == 7 {
        c.write16(BDF, 4, 3); // only BME; never echo Status (W1C).
        if c.read32(BDF, 4) as u16 != 3 {
            return Err("RTL bus master disable readback");
        }
    }
    if phase == Phase::BeforeClients {
        report(tcr, Some(&sample));
    }
    Ok(())
}

#[cfg(all(feature = "native", any(target_arch = "x86", target_arch = "x86_64")))]
impl Registers for dross_rt::port::Ports {
    fn byte(&self, at: u16) -> u8 {
        self.read8(at)
    }
    fn word(&self, at: u16) -> u16 {
        self.read16(at)
    }
    fn dword(&self, at: u16) -> u32 {
        self.read32(at)
    }
}

#[cfg(test)]
#[path = "rtl8139/tests.rs"]
mod tests;
