// SPDX-License-Identifier: GPL-2.0-only
//! Normal charging on Fajita: the PMI8998's own charger does constant current, constant voltage,
//! termination, recharge and JEITA, from the float voltage and JEITA setup the OEM left (4.35 V,
//! hard and soft limits on). The owner only sets the fast-charge current (FCC, 0x1061) and keeps
//! the PMIC's charge watchdog fed (bite disables charging, 0x1653 = 0x83; timer on, 0x1651 = 1)
//! while the paired readings are sane. If the owner stops feeding it (a crash, a hang, readings it
//! won't vouch for) the bite turns charging off by itself within one bark-plus-bite period.
//!
//! The current rises in steps (`STEPS`: 100, 200, 350, then 500 mA, the 500 mA SDP input's own
//! limit; R11 DTBO 21's `qcom,fcc-max-ua` is also 500 mA). Nothing here changes the USB input
//! limit, the float voltage, JEITA or the charger's enable command.
//!
//! `check` decides whether one sample is sane. One bad sample never stops charging: the owner
//! counts consecutive bad samples (`BAD_SAMPLES`) and only stops after that many.
use super::{Access, External, Refusal, Summary, cutoff::put, regs};
use core::ops::RangeInclusive;

/// FCC steps in raw 25 mA units: 100, 200, 350, 500 mA.
pub const STEPS: [u8; 4] = [4, 8, 14, 20];
pub const STEP_MA: u32 = regs::CURRENT_STEP_UA / 1000;
/// The highest FCC the owner (and spmid) will set: the 500 mA SDP input's limit.
pub const MAX_RAW: u8 = 20;
/// How long a step must stay sane before the next one.
pub const STEP_MS: u64 = 240_000;
/// Consecutive bad samples (at the owner's 400 ms poll, 4 s) before charging stops.
pub const BAD_SAMPLES: u32 = 10;
/// The OEM's normal and pre-normal regions (DTBO 21 qpnp-smb2: pre-normal-bat-decidegc 160,
/// warm-bat-decidegc 450), where it allows 1625-1950 mA and 4.40 V; below or above it lowers the
/// current or the float voltage, which this owner doesn't change, so it doesn't charge there.
pub const PACK_DECIC: RangeInclusive<i16> = 160..=450;
/// Neither gauge may read above the OEM's 4.35 V float plus 50 mV.
pub const MAX_MV: u32 = 4400;
/// Largest normal gap between the TI pack voltage and the PMIC's: 18 mV seen under a load burst
/// at 3.66 V (results/charge-2300/ram-4-diag); set from the ramp's measurements (battery-charging.md).
pub const VOLTAGE_GAP_MV: u32 = 100;
/// Largest normal gap between the TI's one-second average current and the PMIC's (averaged by
/// the owner over its last samples): a load burst showed 130 mA for one sample.
pub const CURRENT_GAP_MA: i32 = 200;
/// Neither gauge may show more current into the pack than requested plus this.
pub const OVER_MA: i32 = 150;

/// The PMIC's view of the charger right now, for the owner's decisions.
pub fn plugged(s: &Summary) -> bool {
    let c = s.charger;
    c.usb_online() && c.usb_present() && c.attached()
}

/// One sample: `p` the TI pack, `pmic_avg_ma` the owner's short average of the PMIC current
/// (positive into the pack), `fcc_raw` what the owner set, `armed` whether its watchdog is on.
pub fn check(s: &Summary, p: External, pmic_avg_ma: i32, fcc_raw: u8, armed: bool) -> Result<(), Refusal> {
    let c = s.charger;
    let g = s.gauge;
    if s.problem().is_some() || (s.revision.major, s.revision.minor) != (2, 1) || g.missing() {
        return Err(Refusal::Identity);
    }
    if !plugged(s) || c.usb_suspended() || c.usbin_rt_sts & 0x0c != 0 || c.dc_online() {
        return Err(Refusal::Source);
    }
    // The OEM's setup, untouched: float voltage, precharge, JEITA.
    if c.fv_microvolts() != 4_350_000 || c.pre_ma() != 250 || !c.jeita_hard() || c.jeita_soft() != 15 {
        return Err(Refusal::Identity);
    }
    if c.errors() != 0
        || c.status[6] & 0x81 != 0 // STATUS_6: GF_BATT_OV / VBATT_LT_2V
        || c.battery_temp_status() != 0
        || g.temp_sts & regs::JEITA_STS_MASK != 0
    {
        return Err(Refusal::Protection);
    }
    if !PACK_DECIC.contains(&p.decic) {
        return Err(Refusal::Temperature);
    }
    let pmic_mv = g.microvolts() / 1000;
    if u32::from(p.mv) > MAX_MV || pmic_mv > MAX_MV || pmic_mv.abs_diff(u32::from(p.mv)) > VOLTAGE_GAP_MV {
        return Err(Refusal::Voltage);
    }
    let pmic_ma = -(g.microamps() / 1000);
    let limit = (fcc_raw as u32 * STEP_MA) as i32 + OVER_MA;
    if i32::from(p.ma) > limit || pmic_ma > limit || pmic_avg_ma > limit {
        return Err(Refusal::Protection);
    }
    if (i32::from(p.ma) - pmic_avg_ma).abs() > CURRENT_GAP_MA {
        return Err(Refusal::Pack);
    }
    if armed && ((c.wd_cfg, c.wd_timeouts) != (1, 0x83) || c.fcc_raw != fcc_raw) {
        return Err(Refusal::Owner);
    }
    // Before a start: the charge path enabled. A watchdog bite leaves it disabled (phase 7) until
    // the cable is unplugged and plugged in (results/cell-2250/zero-86-after-reconnect.log); R11
    // has no software way out of it and this owner doesn't force-enable the charger.
    if !armed && bitten(s) {
        return Err(Refusal::ChargePath);
    }
    Ok(())
}

/// The charger disabled, as a watchdog bite leaves it until a cable reconnect.
pub fn bitten(s: &Summary) -> bool {
    s.charger.state() == pmi8998_battery::decode::State::NotCharging
}

/// Start charging from the inherited state: watchdog armed first, then the first step.
pub fn start<A: Access>(a: &mut A, s: &Summary) -> Result<(), Refusal> {
    let c = s.charger;
    if (c.wd_cfg, c.wd_timeouts, c.fcc_raw) != (0, 0x0f, 0) {
        return Err(Refusal::Owner);
    }
    put(a, regs::SNARL_BARK_BITE_WD_CFG, 0x83)?;
    put(a, regs::WD_CFG, 1)?;
    put(a, regs::FAST_CHARGE_CURRENT_CFG, STEPS[0])
}

/// A new step's current, never above `MAX_RAW`.
pub fn set<A: Access>(a: &mut A, raw: u8) -> Result<(), Refusal> {
    if raw > MAX_RAW {
        return Err(Refusal::Owner);
    }
    put(a, regs::FAST_CHARGE_CURRENT_CFG, raw)
}

/// Feed the watchdog after its bark (WDOG_STATUS bit 0 clear), as R11's bark handler does.
pub fn barked(s: &Summary) -> bool {
    s.charger.wdog_status & regs::BARK_BITE_STATUS_BIT == 0
}
pub fn pet<A: Access>(a: &mut A) -> Result<(), Refusal> {
    a.write(0x1643, &[1]).map_err(|_| Refusal::Readback)
}

/// Zero current at once; the watchdog is put back by `unwind::Unwind` once both gauges are quiet.
pub fn stop<A: Access>(a: &mut A) -> Result<(), Refusal> {
    put(a, regs::FAST_CHARGE_CURRENT_CFG, 0).map_err(|_| Refusal::UncertainStop)
}
