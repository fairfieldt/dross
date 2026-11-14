// SPDX-License-Identifier: GPL-2.0-only
//! Named PMIC control operations: key interrupts, the vibration motor and the restart reason. Nothing here is a
//! general register write. Each profile has a fixed list of writable registers; the transport refuses every other
//! address (and `0xd0` always), and every write that can be read back is read back and compared.
//!
//! Sequences follow Linux v6.12 `spmi-pmic-arb.c` (`qpnpint_irq_unmask/mask/ack/set_type`) and the OnePlus R11
//! `leds-qpnp-haptics.c` (buffer mode, LRA); see PROVENANCE.md. Values for this phone come from the stock tree and the
//! pmic-inv-2 console (results/oneplus-6/port-20261111/buttons/pmic-inv-2/console-transcript.txt).
use crate::{Arbiter, Error, Regs, MAX_PERIPHS};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Profile {
    Irq,
    Vibra,
    /// The restart reason the bootloader reads (`reboot_mode`).
    Reboot,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CtlError {
    Spmi(Error),
    /// The address is not writable under this profile.
    NotAllowed,
    /// A register read back differently from what was written (slave, address, wanted, got).
    Readback(u8, u16, u8, u8),
    /// A precondition read refused the operation (nothing was written for it).
    Refused(&'static str),
    Invalid,
}
impl From<Error> for CtlError {
    fn from(e: Error) -> Self {
        CtlError::Spmi(e)
    }
}

/// Whether `profile` may write the register at `slave`:`address`.
pub fn write_allowed(profile: Profile, slave: u8, address: u16) -> bool {
    if address & 0xff == crate::UNLOCK_OFFSET as u16 {
        return false;
    }
    let (page, low) = ((address >> 8) as u8, (address & 0xff) as u8);
    match profile {
        // Interrupt type, polarity, latched clear, enable set and clear of the key sources only.
        Profile::Irq => slave == 0 && matches!(page, 0x08 | 0xc4 | 0xc5) && (0x11..=0x16).contains(&low),
        Profile::Vibra => {
            slave == 3 && page == 0xc0 && matches!(low, 0x46 | 0x4e | 0x54 | 0x55 | 0x5e | 0x60..=0x67 | 0x70)
        }
        Profile::Reboot => slave == 0 && address == PON_SOFT_RB_SPARE,
    }
}

pub struct Guard<'a, R> {
    pub arb: &'a mut Arbiter<R>,
    pub profile: Profile,
}
impl<'a, R: Regs> Guard<'a, R> {
    pub fn new(arb: &'a mut Arbiter<R>, profile: Profile) -> Self {
        Guard { arb, profile }
    }
    pub fn read(&mut self, slave: u8, address: u16, bytes: usize) -> Result<[u8; 8], CtlError> {
        let mut b = [0u8; 8];
        self.arb.read(slave, address, &mut b[..bytes])?;
        Ok(b)
    }
    pub fn read1(&mut self, slave: u8, address: u16) -> Result<u8, CtlError> {
        Ok(self.read(slave, address, 1)?[0])
    }
    /// Write `data`, then compare each byte with the read-back under `masks` (a zero mask skips that byte).
    pub fn write(&mut self, slave: u8, address: u16, data: &[u8], masks: &[u8]) -> Result<(), CtlError> {
        if data.is_empty() || data.len() != masks.len() || data.len() > 8 {
            return Err(CtlError::Invalid);
        }
        for i in 0..data.len() {
            if !write_allowed(self.profile, slave, address + i as u16) {
                return Err(CtlError::NotAllowed);
            }
        }
        self.arb.write(slave, address, data)?;
        if masks.iter().any(|&m| m != 0) {
            let back = self.read(slave, address, data.len())?;
            for i in 0..data.len() {
                if back[i] & masks[i] != data[i] & masks[i] {
                    return Err(CtlError::Readback(slave, address + i as u16, data[i] & masks[i], back[i] & masks[i]));
                }
            }
        }
        Ok(())
    }
    /// Read, replace the bits in `mask` with `value`, write, read back (`regmap_update_bits`).
    pub fn update(&mut self, slave: u8, address: u16, mask: u8, value: u8) -> Result<(), CtlError> {
        let old = self.read1(slave, address)?;
        let new = old & !mask | value & mask;
        self.write(slave, address, &[new], &[mask])
    }
}

// ---------------------------------------------------------------------------------------------- key interrupts

/// A PMIC interrupt source: PPID of the peripheral and the interrupt bit inside it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IrqSource {
    pub name: &'static str,
    pub ppid: u16,
    pub bit: u8,
}
/// PON `KPDPWR` (interrupt 0), PM8998 GPIO5 and GPIO6 (interrupt 0): stock tree `qcom,power-on@800` and `gpio_keys`.
pub const IRQ_SOURCES: [IrqSource; 3] = [
    IrqSource { name: "power", ppid: 0x008, bit: 0 },
    IrqSource { name: "voldown", ppid: 0x0c4, bit: 0 },
    IrqSource { name: "volup", ppid: 0x0c5, bit: 0 },
];
const QPNP_TYPE: u16 = 0x11;
const QPNP_LATCHED_CLR: u16 = 0x14;
const QPNP_EN_SET: u16 = 0x15;
const QPNP_EN_CLR: u16 = 0x16;

fn irq_reg(s: &IrqSource, reg: u16) -> (u8, u16) {
    ((s.ppid >> 8) as u8, (s.ppid & 0xff) << 8 | reg)
}

/// The channel carrying a source, which must be interrupt-owned and write-owned by this EE.
pub fn irq_apid<R: Regs>(arb: &Arbiter<R>, i: usize) -> Result<u16, CtlError> {
    let s = IRQ_SOURCES.get(i).ok_or(CtlError::Invalid)?;
    let apid = arb.apid_for(s.ppid).ok_or(Error::NoPeripheral)?;
    let e = arb.entry(apid).ok_or(Error::NoPeripheral)?;
    if !e.irq_owner || e.write_owner != arb.ee() {
        return Err(CtlError::Spmi(Error::NotOwner));
    }
    Ok(apid)
}

/// Both-edge interrupt, enabled: `qpnpint_irq_set_type` then `qpnpint_irq_unmask`. Refuses a source already enabled.
pub fn irq_arm<R: Regs>(arb: &mut Arbiter<R>, i: usize) -> Result<u16, CtlError> {
    let s = IRQ_SOURCES[i];
    let apid = irq_apid(arb, i)?;
    let mut g = Guard::new(arb, Profile::Irq);
    let (slave, base) = irq_reg(&s, 0);
    let bit = 1u8 << s.bit;
    if g.read1(slave, base | QPNP_EN_SET)? & bit != 0 {
        return Err(CtlError::Refused("interrupt already enabled"));
    }
    g.arb.acc_enable(apid, true)?;
    // Type, polarity high, polarity low: edge on both transitions.
    let cur = g.read(slave, base | QPNP_TYPE, 3)?;
    g.write(slave, base | QPNP_TYPE, &[cur[0] | bit, cur[1] | bit, cur[2] | bit], &[bit, bit, bit])?;
    // Clear the latch and enable together, so no stale edge fires.
    g.write(slave, base | QPNP_LATCHED_CLR, &[bit, bit], &[0, bit])?;
    Ok(apid)
}

/// Disable the source (`qpnpint_irq_mask`) and clear anything latched.
pub fn irq_disarm<R: Regs>(arb: &mut Arbiter<R>, i: usize) -> Result<(), CtlError> {
    let s = IRQ_SOURCES[i];
    let apid = irq_apid(arb, i)?;
    let (slave, base) = irq_reg(&s, 0);
    let bit = 1u8 << s.bit;
    let mut g = Guard::new(arb, Profile::Irq);
    g.write(slave, base | QPNP_EN_CLR, &[bit], &[0])?;
    if g.read1(slave, base | QPNP_EN_SET)? & bit != 0 {
        return Err(CtlError::Readback(slave, base | QPNP_EN_SET, 0, bit));
    }
    g.write(slave, base | QPNP_LATCHED_CLR, &[bit], &[0])?;
    g.arb.irq_clear(apid, bit)?;
    Ok(())
}

/// Acknowledge one edge: arbiter clear, then the peripheral's latched clear (`qpnpint_irq_ack`).
pub fn irq_ack<R: Regs>(arb: &mut Arbiter<R>, i: usize) -> Result<(), CtlError> {
    let s = IRQ_SOURCES[i];
    let apid = irq_apid(arb, i)?;
    let (slave, base) = irq_reg(&s, 0);
    let bit = 1u8 << s.bit;
    arb.irq_clear(apid, bit)?;
    Guard::new(arb, Profile::Irq).write(slave, base | QPNP_LATCHED_CLR, &[bit], &[0])
}

// ------------------------------------------------------------------------------------------------ vibration motor

const HAP: u16 = 0xc000;
const HAP_STATUS: u16 = HAP | 0x0a;
const HAP_EN_CTL: u16 = HAP | 0x46;
const HAP_CFG1: u16 = HAP | 0x4c;
const HAP_SEL: u16 = HAP | 0x4e;
const HAP_VMAX: u16 = HAP | 0x51;
const HAP_RATE: u16 = HAP | 0x54;
const HAP_WF_REPEAT: u16 = HAP | 0x5e;
const HAP_WF_S1: u16 = HAP | 0x60;
const HAP_PLAY: u16 = HAP | 0x70;
/// Greatest voltage code (116 mV steps): stock `qcom,vmax-mv = 2088` is code 18.
pub const HAP_VMAX_CODE_MAX: u8 = 18;
/// Largest sample byte: stock amplitude 20 of 31 (`0x28`); bits 6 (overdrive) and 7 (sign) stay clear.
pub const HAP_SAMPLE_MAX: u8 = 0x28;
/// Longest pulse the kernel will run, milliseconds.
pub const HAP_MAX_MS: u32 = 200;
/// Stock `qcom,wave-play-rate-us = 4255`, in 5 us units: `0x353`.
const HAP_RATE_CODE: u16 = 4255 / 5;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VibraReport {
    pub status: u8,
    pub enable: u8,
    pub play: u8,
}

/// Check the block is idle, an LRA, within the voltage bound and short-circuit free, then write the fixed buffer-mode
/// configuration and start one play; returns what status, enable and play read right after the start. Nothing is
/// written if a precondition fails. The caller must call `vibra_stop`.
pub fn vibra_start<R: Regs>(arb: &mut Arbiter<R>, sample: u8, ms: u32) -> Result<VibraReport, CtlError> {
    if sample == 0 || sample > HAP_SAMPLE_MAX || sample & 0xc1 != 0 || ms == 0 || ms > HAP_MAX_MS {
        return Err(CtlError::Invalid);
    }
    let mut g = Guard::new(arb, Profile::Vibra);
    let status = g.read1(3, HAP_STATUS)?;
    if status & (1 << 1) != 0 {
        return Err(CtlError::Refused("haptics busy"));
    }
    if status & (1 << 3) != 0 {
        return Err(CtlError::Refused("haptics short circuit"));
    }
    if g.read1(3, HAP_CFG1)? & 1 != 0 {
        return Err(CtlError::Refused("not an LRA"));
    }
    let vmax = g.read1(3, HAP_VMAX)?;
    if vmax & (1 << 6) != 0 || (vmax >> 1) & 0x1f > HAP_VMAX_CODE_MAX {
        return Err(CtlError::Refused("voltage above stock"));
    }
    if g.read1(3, HAP_EN_CTL)? != 0 {
        return Err(CtlError::Refused("haptics already enabled"));
    }
    // Buffer mode, fixed play rate, as many passes of the 8-sample buffer as fit in the request (34 ms each).
    let passes_log2 = if ms >= 4 * 34 { 2 } else if ms >= 2 * 34 { 1 } else { 0 };
    g.update(3, HAP_SEL, 0x30, 0x10)?;
    g.write(3, HAP_RATE, &[HAP_RATE_CODE as u8, (HAP_RATE_CODE >> 8) as u8 & 0x0f], &[0xff, 0x0f])?;
    g.update(3, HAP_WF_REPEAT, 0x77, passes_log2 << 4)?;
    g.write(3, HAP_WF_S1, &[sample; 8], &[0xff; 8])?;
    // Enable and play are written without a hard read-back (R11 writes them unchecked, and whether the enable bit reads
    // back on this phone is unknown); what they read right after is reported, and the stop always checks the result.
    g.write(3, HAP_EN_CTL, &[0x80], &[0])?;
    g.write(3, HAP_PLAY, &[0x80], &[0])?;
    Ok(VibraReport { status: g.read1(3, HAP_STATUS)?, enable: g.read1(3, HAP_EN_CTL)?, play: g.read1(3, HAP_PLAY)? })
}

/// Stop play and switch the module off, both always attempted; reads status, enable and play afterwards.
pub fn vibra_stop<R: Regs>(arb: &mut Arbiter<R>) -> Result<VibraReport, CtlError> {
    let mut g = Guard::new(arb, Profile::Vibra);
    let a = g.write(3, HAP_PLAY, &[0], &[0]);
    let b = g.write(3, HAP_EN_CTL, &[0], &[0xff]);
    let report = VibraReport { status: g.read1(3, HAP_STATUS)?, enable: g.read1(3, HAP_EN_CTL)?, play: g.read1(3, HAP_PLAY)? };
    a?;
    b?;
    Ok(report)
}

// ---------------------------------------------------------------------------------------------- restart reason

/// PM8998 PON `SOFT_RB_SPARE`: PON at `0x800` (the stock and mainline trees' `pon@800`), register `0x8f`
/// (Linux `drivers/power/reset/qcom-pon.c` `PON_SOFT_RB_SPARE`).
pub const PON_SOFT_RB_SPARE: u16 = 0x088f;
/// PM8998 is a second-generation PON: the reason is in bits 7:1 (`qcom-pon.c` matches `qcom,pm8998-pon` to
/// `GEN2_REASON_SHIFT` 1; R11 `qpnp-power-on.c` writes `reason << 1` for gen2). Bit 0 is not ours.
const REASON_SHIFT: u8 = 1;
const REASON_MASK: u8 = 0xfe;
/// The bootloader's fastboot reason: mainline `sdm845-oneplus-common.dtsi` `mode-bootloader = <2>`, and ABL's
/// reboot-reason jump table (results/oneplus-6t/firmware/abl-findings.md, section 7: 1 recovery, 2 fastboot).
pub const REASON_BOOTLOADER: u8 = 2;

/// Sets the reason the bootloader reads after the next restart (`qcom_pon_reboot_mode_write`): reads the
/// register, replaces bits 7:1 and reads it back. Returns the register's value before and after.
pub fn reboot_reason<R: Regs>(arb: &mut Arbiter<R>, reason: u8) -> Result<(u8, u8), CtlError> {
    if reason > REASON_MASK >> REASON_SHIFT {
        return Err(CtlError::Invalid);
    }
    let mut g = Guard::new(arb, Profile::Reboot);
    let before = g.read1(0, PON_SOFT_RB_SPARE)?;
    g.update(0, PON_SOFT_RB_SPARE, REASON_MASK, reason << REASON_SHIFT)?;
    Ok((before, g.read1(0, PON_SOFT_RB_SPARE)?))
}

// ------------------------------------------------------------------------------------------ interrupt servicing

/// Counters for the key interrupt sources (`IRQ_SOURCES` order) and unexplained interrupts.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct IrqCounts {
    pub edges: [u32; 3],
    pub stray: u32,
    /// The channel of the latest foreign stray, or `u16::MAX` when the line was up with nothing pending.
    pub last_stray: u16,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Serviced {
    pub edges: u32,
    /// The interrupt line had no explanation among the armed sources; the caller leaves the GIC line masked.
    pub stray: bool,
}

/// Service one SPMI arbiter interrupt: read the accumulated status, count and acknowledge the armed sources that are
/// pending, and ignore pending bits that cannot have raised the line. The accumulated status shows every pending
/// peripheral interrupt of this EE, enabled or not (`pmic_arb_chained_irq` dispatches a channel only when its
/// accumulation is enabled), so a foreign channel is a stray only when its accumulation is enabled. irq-keys-2
/// (results/oneplus-6/port-20261111/buttons/irq-keys-2) masked the line at the first press because pending foreign
/// bits that had not raised it were counted as strays.
pub fn irq_service<R: Regs>(arb: &mut Arbiter<R>, armed: [bool; 3], counts: &mut IrqCounts) -> Serviced {
    let mut apids = [None; 3];
    for (i, slot) in apids.iter_mut().enumerate() {
        if armed[i] {
            *slot = irq_apid(arb, i).ok();
        }
    }
    let (mut edges, mut stray) = (0u32, false);
    for word in 0..MAX_PERIPHS / 32 {
        let bits = arb.acc_status(word);
        for bit in 0..32 {
            if bits & (1 << bit) == 0 {
                continue;
            }
            let apid = (word * 32 + bit) as u16;
            if let Some(i) = (0..3).find(|&i| apids[i] == Some(apid)) {
                let pending = arb.irq_status(apid);
                if pending & (1 << IRQ_SOURCES[i].bit) != 0 {
                    counts.edges[i] = counts.edges[i].wrapping_add(1);
                    edges += 1;
                    let _ = irq_ack(arb, i);
                }
                // Other bits of an armed peripheral are not ours to clear or count.
            } else if arb.acc_enabled(apid) != Some(false) {
                // Enabled by someone else (or unreadable): it may be what raised the line, and it is not ours.
                counts.stray += 1;
                counts.last_stray = apid;
                stray = true;
            }
        }
    }
    if edges == 0 && !stray {
        // The line was up with nothing pending that we can see.
        counts.stray += 1;
        counts.last_stray = u16::MAX;
        stray = true;
    }
    Serviced { edges, stray }
}
