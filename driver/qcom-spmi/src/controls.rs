// SPDX-License-Identifier: GPL-2.0-only
//! Named PMIC control operations: key interrupts, the notification LED and the vibration motor. Nothing here is a
//! general register write. Each profile has a fixed list of writable registers; the transport refuses every other
//! address (and `0xd0` always), and every write that can be read back is read back and compared.
//!
//! Sequences follow the OnePlus R11 `pwm-qpnp.c` and `leds-qpnp.c` for the LED (the stock driver for this phone's
//! LPG-lite channels; Linux v6.12 `leds-qcom-lpg.c` disagrees on two bits, see `led_set`), Linux v6.12 `spmi-pmic-arb.c`
//! (`qpnpint_irq_unmask/mask/ack/set_type`) and R11 `leds-qpnp-haptics.c` (buffer mode, LRA);
//! see PROVENANCE.md. Values for this phone come from the stock tree and the pmic-inv-2 console
//! (results/oneplus-6/port-20261111/buttons/pmic-inv-2/console-transcript.txt).
use crate::{Arbiter, Error, Regs, MAX_PERIPHS};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Profile {
    Irq,
    Led,
    Vibra,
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
        Profile::Led => {
            slave == 3 && (matches!(page, 0xb3 | 0xb4 | 0xb5) && (0x41..=0x47).contains(&low) || page == 0xd0 && matches!(low, 0x45 | 0x46))
        }
        Profile::Vibra => {
            slave == 3 && page == 0xc0 && matches!(low, 0x46 | 0x4e | 0x54 | 0x55 | 0x5e | 0x60..=0x67 | 0x70)
        }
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

// ------------------------------------------------------------------------------------------------------- LED

/// The notification LED's channels: LPG channel base page, TRILED enable bit. Linux `pmi8998_lpg_data`:
/// `0xb300` bit 5 (blue), `0xb400` bit 6 (green), `0xb500` bit 7 (red).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LedChannel {
    Blue,
    Green,
    Red,
}
impl LedChannel {
    pub const ALL: [LedChannel; 3] = [LedChannel::Blue, LedChannel::Green, LedChannel::Red];
    const fn base(self) -> u16 {
        match self {
            LedChannel::Blue => 0xb300,
            LedChannel::Green => 0xb400,
            LedChannel::Red => 0xb500,
        }
    }
    const fn triled(self) -> u8 {
        match self {
            LedChannel::Blue => 1 << 5,
            LedChannel::Green => 1 << 6,
            LedChannel::Red => 1 << 7,
        }
    }
}
/// Duty ceiling in 9-bit counts (25 % of 512); the LED is only ever driven dim.
pub const LED_MAX_DUTY: u16 = 128;
const TRILED_SRC_SEL: u16 = 0xd045;
const TRILED_EN_CTL: u16 = 0xd046;
const LPG_SIZE_CLK: u16 = 0x41;
const LPG_PREDIV: u16 = 0x42;
const PWM_TYPE: u16 = 0x43;
const PWM_VALUE: u16 = 0x44;
const PWM_ENABLE_CTL: u16 = 0x46;
const PWM_SYNC: u16 = 0x47;
/// R11 `QPNP_EN_GLITCH_REMOVAL_MASK`. R11 sets it to enable glitch removal after the PWM runs and clears it while
/// configuring; Linux v6.12 names the same bit the other way round. This phone runs R11.
const GLITCH_BIT: u8 = 1 << 5;
/// R11 `QPNP_SET_PWM_CLK` for a 9-bit PWM on clock 19.2 MHz writes `3 | (9 - 6) << 4 = 0x33` (stock `qcom,supported-sizes`
/// are 6 and 9). Bit 5 does not exist on this LPG-lite channel (led-4, results/oneplus-6/port-20261111/buttons/led-4: `0x33`
/// read back `0x13`; the channel reports type 0x13, subtype 0x11); the size field is bit 4 alone, as Linux v6.12 writes for
/// `LPG_SUBTYPE_LPG_LITE`. `0x13` is what the hardware latches from R11's value, so it is written directly and verified.
/// Pre-divider 1 and exponent 5 give 512 * 32 / 19.2 MHz = 0.853 ms, the largest period not above 1 ms.
const SIZE_CLK: u8 = 3 | 1 << 4;
const PREDIV_EXP: u8 = 5;
/// R11 `qpnp_set_control`: for this LPG-lite subtype (`QPNP_LPG_S_CHAN_SUB_TYPE`, 0x11) the output bit 5 is not used;
/// enabled PWM mode is high (bit 7), low (bit 6) and PWM source (bit 2); disabled is the source bit alone.
const CTL_OFF: u8 = 1 << 2;
const CTL_ON: u8 = CTL_OFF | 1 << 7 | 1 << 6;
/// led-2 and led-3 (results/oneplus-6/port-20261111/buttons/) read `0x04` after every control write, with or without the
/// sync: only the source bit reads back, so that is all the read-back can confirm; the light is the test of the rest.
const CTL_VERIFIED: u8 = 1 << 2;
/// R11 `RGB_LED_SRC_SEL` mask and `RGB_LED_SOURCE_VPH_PWR`.
const SRC_MASK: u8 = 0x03;
const SRC_VPH_PWR: u8 = 0x01;

/// What the LED registers read back at the end: the channel's enable control and the TRILED enable.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LedReport {
    pub ctl: u8,
    pub triled: u8,
}

/// Write the TRILED enable bit and read it back. A mismatch is reported in the result, not an error: red did not read
/// back in led-3 (the charge indicator may own it), and the light itself is the test.
fn triled_update<R: Regs>(g: &mut Guard<'_, R>, mask: u8, value: u8) -> Result<u8, CtlError> {
    let old = g.read1(3, TRILED_EN_CTL)?;
    let new = old & !mask | value & mask;
    g.write(3, TRILED_EN_CTL, &[new], &[0])?;
    g.read1(3, TRILED_EN_CTL)
}

/// R11 `qpnp_rgb_init`: the TRILED source is the phone supply. Returns the previous value of the field so the caller
/// can put it back (it read 3 on the phone, not R11's 1).
pub fn led_source<R: Regs>(arb: &mut Arbiter<R>, value: u8) -> Result<u8, CtlError> {
    let mut g = Guard::new(arb, Profile::Led);
    let old = g.read1(3, TRILED_SRC_SEL)? & SRC_MASK;
    if old != value & SRC_MASK {
        g.update(3, TRILED_SRC_SEL, SRC_MASK, value & SRC_MASK)?;
    }
    Ok(old)
}
pub const LED_SOURCE_PHONE_SUPPLY: u8 = SRC_VPH_PWR;

/// R11 `qpnp_rgb_set` with `pwm_config` and `pwm_enable`: value and sync, clock and period, glitch removal off, PWM
/// source control, the TRILED enable bit, then PWM mode enabled (control), the value written again with a sync, and
/// glitch removal on.
pub fn led_set<R: Regs>(arb: &mut Arbiter<R>, ch: LedChannel, duty: u16) -> Result<LedReport, CtlError> {
    if duty == 0 {
        return led_off(arb, ch);
    }
    if duty > LED_MAX_DUTY {
        return Err(CtlError::Invalid);
    }
    let base = ch.base();
    let mut g = Guard::new(arb, Profile::Led);
    let value = [duty as u8, (duty >> 8) as u8];
    g.write(3, base | PWM_VALUE, &value, &[0xff, 0x01])?;
    g.write(3, base | PWM_SYNC, &[1], &[0])?;
    g.write(3, base | LPG_SIZE_CLK, &[SIZE_CLK], &[0xff])?;
    g.write(3, base | LPG_PREDIV, &[PREDIV_EXP], &[0xff])?;
    g.update(3, base | PWM_TYPE, GLITCH_BIT, 0)?;
    g.write(3, base | PWM_ENABLE_CTL, &[CTL_OFF], &[CTL_VERIFIED])?;
    let triled = triled_update(&mut g, ch.triled(), ch.triled())?;
    g.write(3, base | PWM_ENABLE_CTL, &[CTL_ON], &[0])?;
    g.write(3, base | PWM_VALUE, &value, &[0xff, 0x01])?;
    g.write(3, base | PWM_SYNC, &[1], &[0])?;
    g.update(3, base | PWM_TYPE, GLITCH_BIT, GLITCH_BIT)?;
    let ctl = g.read1(3, base | PWM_ENABLE_CTL)?;
    if ctl & CTL_VERIFIED != CTL_ON & CTL_VERIFIED {
        return Err(CtlError::Readback(3, base | PWM_ENABLE_CTL, CTL_ON & CTL_VERIFIED, ctl & CTL_VERIFIED));
    }
    Ok(LedReport { ctl, triled })
}

pub fn led_off<R: Regs>(arb: &mut Arbiter<R>, ch: LedChannel) -> Result<LedReport, CtlError> {
    let base = ch.base();
    let mut g = Guard::new(arb, Profile::Led);
    // `pwm_disable` (control back to the PWM source alone), then the TRILED enable bit off, even if the first fails.
    let ctl = g.write(3, base | PWM_ENABLE_CTL, &[CTL_OFF], &[CTL_VERIFIED]).and_then(|_| g.read1(3, base | PWM_ENABLE_CTL));
    let triled = triled_update(&mut g, ch.triled(), 0)?;
    Ok(LedReport { ctl: ctl?, triled })
}

/// Every channel off, whatever else fails; the first error is returned after all three were tried.
pub fn led_all_off<R: Regs>(arb: &mut Arbiter<R>) -> Result<(), CtlError> {
    let mut first = Ok(());
    for ch in LedChannel::ALL {
        let r = led_off(arb, ch).map(|_| ());
        if first.is_ok() {
            first = r;
        }
    }
    first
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
