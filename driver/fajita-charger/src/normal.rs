// SPDX-License-Identifier: GPL-2.0-only
//! Normal charging on Fajita: the PMI8998's own charger does constant current, constant voltage,
//! termination, recharge and JEITA, from the float voltage and JEITA setup the OEM left (4.35 V,
//! hard and soft limits on). The owner only sets the fast-charge current (FCC, 0x1061) and keeps
//! the PMIC's charge watchdog fed (bite disables charging, 0x1653 = 0x83; timer on, 0x1651 = 1)
//! while the paired readings are sane. If the owner stops feeding it (a crash, a hang, readings it
//! won't vouch for) the bite turns charging off by itself within one bark-plus-bite period.
//!
//! The owner sets the input current limit the source offers (`icl_for`, AICL left on) and the OEM's
//! charge current for the pack's temperature region (`fcc_for`), as the stock phone does. Nothing
//! here changes the float voltage, JEITA, termination, recharge or the charger's enable command.
//!
//! `check` decides whether one sample is sane. One bad sample never stops charging: the owner
//! counts consecutive bad samples (`BAD_SAMPLES`) and only stops after that many.
use super::{Access, External, Refusal, Summary, cutoff::put, regs};
use pmi8998_battery::decode::{Advertised, IclMode, Source};

pub const STEP_MA: u32 = regs::CURRENT_STEP_UA / 1000;
/// The OEM's charge current per temperature region (DTBO 21 qpnp-smb2, applied by R11
/// smb-lib.c op_check_battery_temp / handle_batt_temp_*): pre-normal, 12.0-16.0 C,
/// ibatmax-pre-normal-ma 1625; normal, 16.0-45.0 C, ibatmax-normal-ma 1950. Both regions'
/// vbatmax is 4.40 V, above the PMIC's 4.35 V float, which stays as the OEM left it. Below 12 C
/// and from 45 C the OEM lowers the current or the float; this owner doesn't charge there.
pub const PRE_NORMAL_RAW: u8 = 65;
pub const NORMAL_RAW: u8 = 78;
pub const MAX_RAW: u8 = NORMAL_RAW;
/// little-cool-bat-decidegc, pre-normal-bat-decidegc, warm-bat-decidegc.
pub const LITTLE_COOL_DECIC: i16 = 120;
pub const PRE_NORMAL_DECIC: i16 = 160;
pub const WARM_DECIC: i16 = 450;
/// The input current limit from what the source offers (USBIN_CURRENT_LIMIT_CFG, 25 mA steps):
/// a Type-C source's advertisement (1.5 A; 3.0 A capped at DTBO 21's qcom,usb-icl-ua 1.8 A), a
/// BC1.2 charging port's 1.5 A, else USB 2.0's 500 mA. AICL stays on and backs off if the source
/// sags. USB-PD and HVDCP negotiation are not done here.
pub const ICL_MAX_RAW: u8 = 72;
/// Consecutive bad samples (at the owner's 400 ms poll, 4 s) before charging stops.
pub const BAD_SAMPLES: u32 = 10;
/// Neither gauge may read above the OEM's 4.35 V float plus 50 mV.
pub const MAX_MV: u32 = 4400;
/// Largest normal gap between the TI pack voltage and the PMIC's (results/charge-2300: within
/// 5 mV at 220 mA, 18 mV in a load burst); widened for IR drop at full current.
pub const VOLTAGE_GAP_MV: u32 = 100;
/// Largest normal gap between the TI's one-second average current and the PMIC's (averaged by the
/// owner over its last samples): 200 mA, or a fifth of the current, whichever is more.
pub const CURRENT_GAP_MA: i32 = 200;
/// Neither gauge may show more current into the pack than requested plus this.
pub const OVER_MA: i32 = 150;

/// The OEM's charge current for this pack temperature, or None outside 12-45 C.
pub fn fcc_for(decic: i16) -> Option<u8> {
    match decic {
        t if (LITTLE_COOL_DECIC..PRE_NORMAL_DECIC).contains(&t) => Some(PRE_NORMAL_RAW),
        t if (PRE_NORMAL_DECIC..WARM_DECIC).contains(&t) => Some(NORMAL_RAW),
        _ => None,
    }
}

/// The input limit the source offers, or None to leave the inherited one (not in register mode,
/// or AICL off, so a raise would have nothing to back it off).
pub fn icl_for(s: &Summary) -> Option<u8> {
    let c = s.charger;
    if c.icl_mode() != IclMode::Register || c.aicl_options & 0x04 == 0 {
        return None;
    }
    Some(match (c.advertised(), c.source()) {
        (Advertised::High, _) => ICL_MAX_RAW,
        (Advertised::Medium, _) | (_, Source::Cdp | Source::Dcp) => 60,
        _ => 20,
    })
}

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
    if fcc_for(p.decic).is_none() {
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
    let gap = CURRENT_GAP_MA.max(i32::from(p.ma).abs().max(pmic_avg_ma.abs()) / 5);
    if (i32::from(p.ma) - pmic_avg_ma).abs() > gap {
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

/// Start charging from the inherited state: watchdog armed first, then the input limit the
/// source offers, then the OEM's current for this temperature.
pub fn start<A: Access>(a: &mut A, s: &Summary, fcc: u8) -> Result<(), Refusal> {
    let c = s.charger;
    if (c.wd_cfg, c.wd_timeouts, c.fcc_raw) != (0, 0x0f, 0) || fcc > MAX_RAW {
        return Err(Refusal::Owner);
    }
    put(a, regs::SNARL_BARK_BITE_WD_CFG, 0x83)?;
    put(a, regs::WD_CFG, 1)?;
    if let Some(icl) = icl_for(s) {
        put(a, regs::USBIN_CURRENT_LIMIT_CFG, icl)?;
    }
    put(a, regs::FAST_CHARGE_CURRENT_CFG, fcc)
}

/// A new charge current (a temperature region change), never above `MAX_RAW`.
pub fn set<A: Access>(a: &mut A, raw: u8) -> Result<(), Refusal> {
    if raw > MAX_RAW {
        return Err(Refusal::Owner);
    }
    put(a, regs::FAST_CHARGE_CURRENT_CFG, raw)
}

/// The input limit back to what it was before the start.
pub fn restore_icl<A: Access>(a: &mut A, raw: u8) -> Result<(), Refusal> {
    put(a, regs::USBIN_CURRENT_LIMIT_CFG, raw)
}

/// A bitten charger stays disabled until the input goes away and comes back. R11 has no code that
/// clears it (stock never sets bite-disables-charging, qpnp-smb2.c:2157-2163, and pets on every
/// bark). Two writes to try, in this order, before asking for a cable reconnect: the watchdog's
/// reset command (WDOG_RST, MISC 0x40 bit 0, named in R11 smb-reg.h:900-901 and otherwise unused),
/// then the input suspend and resume the stock driver uses for its USB votes (USBIN_CMD_IL bit 0,
/// smb-lib.c:480 smblib_set_usb_suspend), the software form of a detach and reattach.
pub fn watchdog_reset<A: Access>(a: &mut A) -> Result<(), Refusal> {
    a.write(regs::MISC_BASE + 0x40, &[1]).map_err(|_| Refusal::Readback)
}
pub fn input_suspend<A: Access>(a: &mut A, on: bool) -> Result<(), Refusal> {
    put(a, regs::USBIN_CMD_IL, u8::from(on))
}
/// How long the input stays suspended, and how long each try waits to see the charger enabled.
pub const SUSPEND_MS: u64 = 1500;
pub const SETTLE_AFTER_TRY_MS: u64 = 3000;
/// Below this the pack doesn't carry the phone through a suspended input.
pub const SUSPEND_MIN_MV: u16 = 3500;

/// Feed the watchdog after its bark (WDOG_STATUS bit 0 clear), as R11's bark handler does.
pub fn barked(s: &Summary) -> bool {
    s.charger.wdog_status & regs::BARK_BITE_STATUS_BIT == 0
}
pub fn pet<A: Access>(a: &mut A) -> Result<(), Refusal> {
    a.write(0x1643, &[1]).map_err(|_| Refusal::Readback)
}

/// The inherited watchdog back (timer off, then 0x0f), only with FCC reading zero.
pub fn restore_watchdog<A: Access>(a: &mut A) -> Result<(), Refusal> {
    let mut f = [0];
    a.read(regs::FAST_CHARGE_CURRENT_CFG, &mut f).map_err(|_| Refusal::Readback)?;
    if f[0] != 0 {
        return Err(Refusal::UncertainStop);
    }
    put(a, regs::WD_CFG, 0).and_then(|_| put(a, regs::SNARL_BARK_BITE_WD_CFG, 0x0f))
}

/// At a planned stop the charger itself must show no current: FCC reading zero, the post-JEITA
/// status zero and the PMIC's instantaneous battery current not into the pack. The TI's one-second
/// average lags a step and kept a shutdown waiting past its bound (results/charge-2300/ram-10-latch-2).
pub fn charger_quiet(s: &Summary) -> bool {
    let c = s.charger;
    c.fcc_raw == 0 && c.status[4] == 0 && -(s.gauge.microamps() / 1000) <= 10
}
pub const QUIET_FOR_STOP_MS: u64 = 1000;

/// Zero current at once; the watchdog is put back by `unwind::Unwind` once both gauges are quiet.
pub fn stop<A: Access>(a: &mut A) -> Result<(), Refusal> {
    put(a, regs::FAST_CHARGE_CURRENT_CFG, 0).map_err(|_| Refusal::UncertainStop)
}
