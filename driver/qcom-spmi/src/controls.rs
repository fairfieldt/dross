// SPDX-License-Identifier: GPL-2.0-only
//! PMIC control sequences: key interrupts, the vibration motor and the restart reason. Each profile has a fixed list
//! of writable registers (`write_allowed`), which is also what a `PmicControl` grant lets its holder write through the
//! kernel's arbiter; every write that can be read back is read back and compared.
//!
//! The sequences run over [`Bus`]: the kernel's [`Arbiter`] for the restart reason, and the `PMIC_CONTROL` call in
//! the process that holds a profile's grant for the rest (the key worker's checks, the vibration service), so the
//! kernel runs no key or vibration sequence itself.
//!
//! Sequences follow Linux v6.12 `spmi-pmic-arb.c` (`qpnpint_irq_unmask/mask/ack/set_type`) and the OnePlus R11
//! `leds-qpnp-haptics.c` (buffer mode, LRA); see PROVENANCE.md. Values for this phone come from the stock tree and the
//! pmic-inv-2 console (results/oneplus-6/port-20261111/buttons/pmic-inv-2/console-transcript.txt).
use crate::{Arbiter, Error, Regs, MAX_PERIPHS};

/// PMIC access for the sequences: register reads and writes, and the arbiter's interrupt channel of a peripheral.
/// Peripherals are named by PPID (`slave << 8 | peripheral`).
pub trait Bus {
    fn read(&mut self, slave: u8, address: u16, out: &mut [u8]) -> Result<(), Error>;
    fn write(&mut self, slave: u8, address: u16, data: &[u8]) -> Result<(), Error>;
    /// Accumulate the peripheral's interrupts into the arbiter's line (`SPMI_PIC_ACC_ENABLE_BIT`), or stop.
    fn irq_enable(&mut self, ppid: u16, on: bool) -> Result<(), Error>;
    /// The peripheral's pending interrupts at the arbiter, one bit per interrupt 0..7.
    fn irq_status(&mut self, ppid: u16) -> Result<u8, Error>;
    /// Clear pending bits at the arbiter (the peripheral's latch is cleared separately).
    fn irq_clear(&mut self, ppid: u16, bits: u8) -> Result<(), Error>;
    /// Pending channels of other peripherals than `own` that can have raised the line (their accumulation is enabled,
    /// or can't be read): how many, and the APID of the last one.
    fn foreign_pending(&mut self, own: &[u16]) -> (u32, u16);
}

impl<R: Regs> Arbiter<R> {
    /// The channel carrying a peripheral's interrupts, which must be interrupt-owned and write-owned by this EE.
    pub fn irq_apid(&self, ppid: u16) -> Result<u16, Error> {
        let apid = self.apid_for(ppid).ok_or(Error::NoPeripheral)?;
        let e = self.entry(apid).ok_or(Error::NoPeripheral)?;
        if !e.irq_owner || e.write_owner != self.ee() {
            return Err(Error::NotOwner);
        }
        Ok(apid)
    }
}

impl<R: Regs> Bus for Arbiter<R> {
    fn read(&mut self, slave: u8, address: u16, out: &mut [u8]) -> Result<(), Error> {
        Arbiter::read(self, slave, address, out)
    }
    fn write(&mut self, slave: u8, address: u16, data: &[u8]) -> Result<(), Error> {
        Arbiter::write(self, slave, address, data)
    }
    fn irq_enable(&mut self, ppid: u16, on: bool) -> Result<(), Error> {
        let apid = self.irq_apid(ppid)?;
        self.acc_enable(apid, on)
    }
    fn irq_status(&mut self, ppid: u16) -> Result<u8, Error> {
        let apid = self.irq_apid(ppid)?;
        Ok(Arbiter::irq_status(self, apid))
    }
    fn irq_clear(&mut self, ppid: u16, bits: u8) -> Result<(), Error> {
        let apid = self.irq_apid(ppid)?;
        Arbiter::irq_clear(self, apid, bits)
    }
    fn foreign_pending(&mut self, own: &[u16]) -> (u32, u16) {
        let (mut count, mut last) = (0, 0);
        for word in 0..MAX_PERIPHS / 32 {
            let bits = self.acc_status(word);
            for bit in 0..32 {
                if bits & (1 << bit) == 0 {
                    continue;
                }
                let apid = (word * 32 + bit) as u16;
                if own.iter().any(|&p| self.irq_apid(p) == Ok(apid)) {
                    continue;
                }
                // Enabled by someone else (or unreadable): it may be what raised the line, and it is not ours.
                if self.acc_enabled(apid) != Some(false) {
                    count += 1;
                    last = apid;
                }
            }
        }
        (count, last)
    }
}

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

/// Whether `profile` may read the register at `slave`:`address`: the pages it writes, whole.
pub fn read_allowed(profile: Profile, slave: u8, address: u16) -> bool {
    let page = (address >> 8) as u8;
    match profile {
        Profile::Irq => slave == 0 && matches!(page, 0x08 | 0xc4 | 0xc5),
        Profile::Vibra => slave == 3 && page == 0xc0,
        Profile::Reboot => slave == 0 && address == PON_SOFT_RB_SPARE,
    }
}

/// The peripherals whose arbiter interrupt channel `profile` may enable, read and clear.
pub fn irq_ppids(profile: Profile) -> &'static [u16] {
    match profile {
        Profile::Irq => &[IRQ_SOURCES[0].ppid, IRQ_SOURCES[1].ppid, IRQ_SOURCES[2].ppid],
        Profile::Vibra | Profile::Reboot => &[],
    }
}

/// The profile of a `PmicControl` grant (`dross_abi::pmic::control::PROFILE_*`).
pub fn profile(number: u64) -> Option<Profile> {
    match number {
        1 => Some(Profile::Irq),
        2 => Some(Profile::Vibra),
        _ => None,
    }
}

pub struct Guard<'a, B> {
    pub arb: &'a mut B,
    pub profile: Profile,
}
impl<'a, B: Bus> Guard<'a, B> {
    pub fn new(arb: &'a mut B, profile: Profile) -> Self {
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

/// Both-edge interrupt, enabled: `qpnpint_irq_set_type` then `qpnpint_irq_unmask`. Refuses a source already enabled.
pub fn irq_arm<B: Bus>(arb: &mut B, i: usize) -> Result<(), CtlError> {
    let s = *IRQ_SOURCES.get(i).ok_or(CtlError::Invalid)?;
    let mut g = Guard::new(arb, Profile::Irq);
    let (slave, base) = irq_reg(&s, 0);
    let bit = 1u8 << s.bit;
    if g.read1(slave, base | QPNP_EN_SET)? & bit != 0 {
        return Err(CtlError::Refused("interrupt already enabled"));
    }
    g.arb.irq_enable(s.ppid, true)?;
    // Type, polarity high, polarity low: edge on both transitions.
    let cur = g.read(slave, base | QPNP_TYPE, 3)?;
    g.write(slave, base | QPNP_TYPE, &[cur[0] | bit, cur[1] | bit, cur[2] | bit], &[bit, bit, bit])?;
    // Clear the latch and enable together, so no stale edge fires.
    g.write(slave, base | QPNP_LATCHED_CLR, &[bit, bit], &[0, bit])?;
    Ok(())
}

/// Disable the source (`qpnpint_irq_mask`) and clear anything latched.
pub fn irq_disarm<B: Bus>(arb: &mut B, i: usize) -> Result<(), CtlError> {
    let s = *IRQ_SOURCES.get(i).ok_or(CtlError::Invalid)?;
    let (slave, base) = irq_reg(&s, 0);
    let bit = 1u8 << s.bit;
    let mut g = Guard::new(arb, Profile::Irq);
    g.write(slave, base | QPNP_EN_CLR, &[bit], &[0])?;
    if g.read1(slave, base | QPNP_EN_SET)? & bit != 0 {
        return Err(CtlError::Readback(slave, base | QPNP_EN_SET, 0, bit));
    }
    g.write(slave, base | QPNP_LATCHED_CLR, &[bit], &[0])?;
    g.arb.irq_clear(s.ppid, bit)?;
    Ok(())
}

/// Acknowledge one edge: arbiter clear, then the peripheral's latched clear (`qpnpint_irq_ack`).
pub fn irq_ack<B: Bus>(arb: &mut B, i: usize) -> Result<(), CtlError> {
    let s = *IRQ_SOURCES.get(i).ok_or(CtlError::Invalid)?;
    let (slave, base) = irq_reg(&s, 0);
    let bit = 1u8 << s.bit;
    arb.irq_clear(s.ppid, bit)?;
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
/// Longest pulse, milliseconds.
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
pub fn vibra_start<B: Bus>(arb: &mut B, sample: u8, ms: u32) -> Result<VibraReport, CtlError> {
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
pub fn vibra_stop<B: Bus>(arb: &mut B) -> Result<VibraReport, CtlError> {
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
pub fn reboot_reason<B: Bus>(arb: &mut B, reason: u8) -> Result<(u8, u8), CtlError> {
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
pub fn irq_service<B: Bus>(arb: &mut B, armed: [bool; 3], counts: &mut IrqCounts) -> Serviced {
    let (mut edges, mut stray) = (0u32, false);
    let mut own = [0u16; 3];
    let mut owned = 0;
    for (i, s) in IRQ_SOURCES.iter().enumerate() {
        if !armed[i] {
            continue;
        }
        own[owned] = s.ppid;
        owned += 1;
        // Other bits of an armed peripheral are not ours to clear or count.
        if arb.irq_status(s.ppid).is_ok_and(|pending| pending & (1 << s.bit) != 0) {
            counts.edges[i] = counts.edges[i].wrapping_add(1);
            edges += 1;
            let _ = irq_ack(arb, i);
        }
    }
    let (foreign, last) = arb.foreign_pending(&own[..owned]);
    if foreign != 0 {
        counts.stray += foreign;
        counts.last_stray = last;
        stray = true;
    }
    if edges == 0 && !stray {
        // The line was up with nothing pending that we can see.
        counts.stray += 1;
        counts.last_stray = u16::MAX;
        stray = true;
    }
    Serviced { edges, stray }
}

/// One whole vibration pulse: `vibra_start`, then `wait(ms)`, then `vibra_stop`, which also runs when the start failed
/// after writing (only its precondition and bound refusals write nothing). Returns what the start and the stop read.
pub fn vibra_pulse<B: Bus>(arb: &mut B, sample: u8, ms: u32, wait: impl FnOnce(u32)) -> Result<(VibraReport, VibraReport), CtlError> {
    let started = match vibra_start(arb, sample, ms) {
        Ok(r) => r,
        Err(e @ (CtlError::Refused(_) | CtlError::Invalid)) => return Err(e),
        Err(e) => {
            let _ = vibra_stop(arb);
            return Err(e);
        }
    };
    wait(ms);
    Ok((started, vibra_stop(arb)?))
}

// ------------------------------------------------------------------------------------------- a grant's requests

/// One request a `PmicControl` grant's holder makes through the kernel's arbiter (`PMIC_CONTROL`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Request {
    /// 1..=8 bytes from `slave`:`address`, every one readable under the profile.
    Read { slave: u8, address: u16, len: usize },
    /// The first `len` (1..=8) bytes of `data`, every one writable under the profile. No read-back.
    Write { slave: u8, address: u16, data: [u8; 8], len: usize },
    IrqEnable { ppid: u16, on: bool },
    IrqStatus { ppid: u16 },
    IrqClear { ppid: u16, bits: u8 },
    /// `Bus::foreign_pending` with the profile's own peripherals.
    Foreign,
}

/// Answer one request under `profile`, refusing anything outside it with nothing done: reads and writes byte by byte
/// against `read_allowed` and `write_allowed`, interrupt channels against `irq_ppids`. Read bytes come back little
/// endian; `Foreign` as count | last APID << 32; the rest as 0.
pub fn serve<B: Bus>(bus: &mut B, profile: Profile, request: Request) -> Result<u64, CtlError> {
    let span = |address: u16, len: usize| (0..len).map(move |i| address.checked_add(i as u16));
    let irq = |ppid: u16| if irq_ppids(profile).contains(&ppid) { Ok(()) } else { Err(CtlError::NotAllowed) };
    match request {
        Request::Read { slave, address, len } => {
            if !(1..=8).contains(&len) {
                return Err(CtlError::Invalid);
            }
            if !span(address, len).all(|a| a.is_some_and(|a| read_allowed(profile, slave, a))) {
                return Err(CtlError::NotAllowed);
            }
            let mut bytes = [0u8; 8];
            bus.read(slave, address, &mut bytes[..len])?;
            Ok(u64::from_le_bytes(bytes))
        }
        Request::Write { slave, address, data, len } => {
            if !(1..=8).contains(&len) {
                return Err(CtlError::Invalid);
            }
            if !span(address, len).all(|a| a.is_some_and(|a| write_allowed(profile, slave, a))) {
                return Err(CtlError::NotAllowed);
            }
            bus.write(slave, address, &data[..len])?;
            Ok(0)
        }
        Request::IrqEnable { ppid, on } => {
            irq(ppid)?;
            bus.irq_enable(ppid, on)?;
            Ok(0)
        }
        Request::IrqStatus { ppid } => {
            irq(ppid)?;
            Ok(bus.irq_status(ppid)? as u64)
        }
        Request::IrqClear { ppid, bits } => {
            irq(ppid)?;
            bus.irq_clear(ppid, bits)?;
            Ok(0)
        }
        Request::Foreign => {
            if irq_ppids(profile).is_empty() {
                return Err(CtlError::NotAllowed);
            }
            let (count, last) = bus.foreign_pending(irq_ppids(profile));
            Ok(count as u64 | (last as u64) << 32)
        }
    }
}
