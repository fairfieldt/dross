// SPDX-License-Identifier: GPL-2.0-only
//! Fajita 11.1.2.2 low-pack recovery. Policy only: the caller must own the charger exclusively and
//! have a separately qualified, independent cutoff. Neither a software timeout nor a successful
//! register write proves a cutoff. This module exports no MMIO, SPMI, temperature or watchdog override.
use crate::{
    decode::{Phase, Source, State, Summary},
    regs::*,
};

/// Fixed recovery setting, not the USB input limit. 100 mA is four 25-mA steps, below both the 500 mA
/// profile ceiling and the stock precharge setting (250 mA). Do not use it in precharge or deep discharge.
pub const TRIAL_MA: u16 = 100;
const TRIAL_RAW: u8 = (TRIAL_MA as u32 * 1000 / CURRENT_STEP_UA) as u8;
/// Measurements taken by the same owner in this call; never reconstruct using a cached UI reading.
#[derive(Clone, Copy, Debug)]
pub struct External {
    pub mv: u16,
    pub decic: i16,
    pub ma: i16,
    pub percent: u8,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Refusal {
    Stale,
    Identity,
    Pack,
    Temperature,
    Voltage,
    Source,
    /// Only the current-budget flag; phase, source and all other sensors must pass.
    InputLimit,
    ChargePath,
    Protection,
    Owner,
    Readback,
    Cutoff,
    Time,
    NoInflow,
    UncertainStop,
}

/// Deliberately operate well inside a single stock temperature region (normal: 16..45 C on DTBO
/// entry 21; R11 smb-lib.c:6750). Every other region stops, rather than attempting to reproduce
/// the stock warm/cold FV transitions. This is low-pack recovery, not a full-charge or float policy.
pub fn check(s: &Summary, p: External, start_ms: u64, now_ms: u64) -> Result<(), Refusal> {
    check_board(s, p, start_ms, now_ms, false)
}
/// Stock Fajita DTBO 21 selects the external gauge for FG temperature. Use this only when the
/// owner verified that profile, identified the BQ27411 and read a physical (not host) Temperature().
/// Preserve both absolute temperature windows and every hardware fault veto. Agreement between
/// those two different locations is not a board thermal limit: see results/cell-2250/thermal-93-live.log.
pub fn check_external_fg(s: &Summary, p: External, start_ms: u64, now_ms: u64) -> Result<(), Refusal> {
    check_board(s, p, start_ms, now_ms, true)
}
/// Normal current regulation isn't an input fault. R11 smb-reg.h CHGR STATUS_2 bit7 versus
/// AICL_STATUS bits4/2/1, USBIN OV/UV and TYPE_C_STATUS_4. No increase in either current
/// limit. Only a 50 mA request, with independently measured net inflow, can stay in regulation.
/// If history or present delivery is uncertain the owner must rest at zero instead.
pub fn stable_supply(c: &crate::decode::Charger) -> bool {
    c.icl_cfg_ma() == 500
        && c.icl_now_ma() == 500
        // R11 smb-lib.c:4779-4789 admits an attached sink on VBUS + debounce. At
        // 5216 it logs TYPEC_VBUS_ERROR, without voting input off. It is steadily set
        // (0x71) on this SDP even at zero FCC; results/cell-2250/regulated-shell-live.log.
        // Require the sink, debounce, attachment, no VCONN OC, real USB power path and
        // instantaneous voltage/current protection bits. Hold still detects a CC status change.
        && c.typec_4 & 0xd5 == 0x51 && c.usb_online() && !c.usb_suspended() && !c.dc_online()
        && c.usbin_rt_sts & 0x1f == 0x10
        && c.aicl_status & 0x1e == 0
}
/// Hitting a working 500 mA input regulator already happens at *zero* FCC in the full UI
/// (results/cell-2250/managed-shell-early-state.log). Do not confuse that with loss of power.
/// Admission can only arm the independent timer at zero and attempt the fixed low demand;
/// neither the input regulator nor its trip point is changed.
pub fn managed_baseline(s: &Summary, p: External, start: u64, now: u64) -> Result<(), Refusal> {
    let c = s.charger;
    let ma = -(s.gauge.microamps() / 1000);
    match check_external_fg(s, p, start, now) {
        Err(Refusal::InputLimit)
            if stable_supply(&c)
                && c.fcc_raw == 0
                && c.status[4] == 0
                && (-40..=10).contains(&p.ma)
                && (-40..=10).contains(&ma) =>
        {
            Ok(())
        }
        r => r,
    }
}
pub fn regulated_input(s: &Summary, p: External) -> bool {
    let c = s.charger;
    let ma = -(s.gauge.microamps() / 1000);
    c.fcc_raw == 2
        && c.status[4] == 2
        && stable_supply(&c)
        && (25..=70).contains(&p.ma)
        && (25..=70).contains(&ma)
        && ma.abs_diff(i32::from(p.ma)) <= 20
}
fn check_board(s: &Summary, p: External, start_ms: u64, now_ms: u64, external_fg: bool) -> Result<(), Refusal> {
    check_base(s, p, start_ms, now_ms, external_fg)?;
    let c = s.charger;
    let path = c.status[(BATTERY_CHARGER_STATUS_5 - BATTERY_CHARGER_STATUS_1) as usize];
    if c.state() != State::Charging
        || c.phase() != Phase::Fast
        || c.status[7] & (1<<5) == 0 // ENABLE_FAST_CHARGING_BIT, rather than another enabled stage
        || c.qnovo_cmd != 0
        || path
            & (VALID_INPUT_POWER_SOURCE_BIT
                | DISABLE_CHARGING_BIT
                | FORCE_ZERO_CHARGE_CURRENT_BIT
                | CHARGING_ENABLE_BIT)
            != (VALID_INPUT_POWER_SOURCE_BIT | CHARGING_ENABLE_BIT)
    {
        return Err(Refusal::ChargePath);
    }
    budget(c.input_limited())
}
fn budget(limited: bool) -> Result<(), Refusal> {
    if limited { Err(Refusal::InputLimit) } else { Ok(()) }
}
/// Verify inputs and battery protections even after a timer bite changes the charge phase.
/// This does not authorize starting or renewing a charge: use `check` for that.
pub fn check_inputs(s: &Summary, p: External, start_ms: u64, now_ms: u64) -> Result<(), Refusal> {
    check_base(s, p, start_ms, now_ms, false)?;
    budget(s.charger.input_limited())
}
fn check_base(s: &Summary, p: External, start_ms: u64, now_ms: u64, external_fg: bool) -> Result<(), Refusal> {
    if now_ms.checked_sub(start_ms).is_none_or(|age| age > 1000) {
        return Err(Refusal::Stale);
    }
    if s.problem().is_some() || (s.revision.major, s.revision.minor) != (2, 1) {
        return Err(Refusal::Identity);
    }
    let g = s.gauge;
    let c = s.charger;
    if g.missing()
        || !g.algorithm_enabled()
        || g.empty()
        || p.percent > 30
        || g.percent() > 30
        || p.percent.abs_diff(g.percent()) > 5
    {
        return Err(Refusal::Pack);
    }
    let t = g.decicelsius();
    if !(180..=380).contains(&p.decic)
        || !(180..=380).contains(&t)
        || (!external_fg && t.abs_diff(i32::from(p.decic)) > 50)
    {
        return Err(Refusal::Temperature);
    }
    let v = g.microvolts() / 1000;
    if !(3450..3800).contains(&p.mv) || !(3450..3800).contains(&v) || v.abs_diff(u32::from(p.mv)) > 50 {
        return Err(Refusal::Voltage);
    }
    if !c.attached()
        || !c.usb_online()
        || !c.usb_present()
        || c.usb_suspended()
        || c.usbin_rt_sts & 0x0c != 0 // USBIN OV/UV, R11 smb-reg.h:533-534
        || c.dc_online()
        || !matches!(c.source(), Source::Cdp | Source::Sdp)
        || c.icl_now_ma() != 500
        || c.icl_cfg_ma() != 500
    {
        return Err(Refusal::Source);
    }
    if !c.jeita_hard()
        || c.jeita_soft() != 15
        || c.jeita_cc_comp_ma() < u32::from(TRIAL_MA)
        || c.errors() != 0
        || c.temp_range != 0x02 // die explicitly below thermal range, no thermal regulation disabled or active
        || c.status[6] & 0x81 != 0 // STATUS_6: GF_BATT_OV / VBATT_LT_2V
        || c.status[7] & 0x0f != 0 // STATUS_7: hard/soft battery temperature ADC indications
        || c.battery_temp_status() != 0
        || g.temp_sts & JEITA_STS_MASK != 0
        || c.fv_microvolts() != 4_350_000
        || c.pre_ma() != 250
    {
        return Err(Refusal::Protection);
    }
    Ok(())
}

/// Private controller backend contract: no register address, arbitrary current, force-enable, voltage,
/// USB input-limit or temperature-limit operation. No platform backend may return `cutoff_covers`
/// based solely on a clock, DT flag or mock: it is an independent, already qualified hardware stop
/// for this attachment. It must remain armed through loss of the caller, AP or SPMI readback.
pub trait Port {
    fn now_ms(&self) -> u64;
    fn cutoff_covers(&self, absolute_end_ms: u64) -> bool;
    fn read(&mut self) -> Result<(Summary, External), Refusal>;
    fn set_trial_100ma(&mut self) -> Result<(), Refusal>;
    fn set_zero(&mut self) -> Result<(), Refusal>;
    /// A fresh direct read of FCC and STATUS_4 (the latter is raw, not decoded as mA).
    fn limits(&mut self) -> Result<(u8, u8), Refusal>;
    fn next_sample(&mut self);
}

/// One synchronous trial. No positive setting escapes a successful return. Even an errored write
/// can have landed, so *every* path after the first attempted write requests zero and verifies it.
/// A failed clear/readback is explicitly uncertain and the autonomous cutoff stays responsible.
/// The result proves only current during this interval; a sustained charge needs separate evidence.
pub fn trial(port: &mut impl Port) -> Result<(), Refusal> {
    let start = port.now_ms();
    let end = start.checked_add(30_000).ok_or(Refusal::Time)?;
    let (s, p) = port.read()?;
    check(&s, p, start, port.now_ms())?;
    if !port.cutoff_covers(end) {
        return Err(Refusal::Cutoff);
    }
    // A different charging path, a large discharge, or a changing supply is not the observed
    // idle-on-USB state. Read-only diagnostics do not imply it is safe to take over.
    if !(-50..=20).contains(&-(s.gauge.microamps() / 1000)) || !(-50..=20).contains(&p.ma) {
        return Err(Refusal::Owner);
    }
    if s.charger.fcc_raw != 0 || port.limits()? != (0, 0) {
        return Err(Refusal::Owner);
    }
    // `limits` is a bus transaction too. An old sample cannot authorize a write after a blocked read.
    check(&s, p, start, port.now_ms())?;
    if !port.cutoff_covers(end) {
        return Err(Refusal::Cutoff);
    }
    let result = (|| {
        port.set_trial_100ma()?;
        if port.limits()?.0 != TRIAL_RAW {
            return Err(Refusal::Readback);
        }
        let mut prev = port.now_ms();
        let mut inflow = 0;
        let mut first_inflow = None;
        for _ in 0..30 {
            port.next_sample();
            let began = port.now_ms();
            if began <= prev || began - prev > 2500 || began >= end || !port.cutoff_covers(end) {
                return Err(Refusal::Time);
            }
            let (s, p) = port.read()?;
            let now = port.now_ms();
            check(&s, p, began, now)?;
            if now >= end || !port.cutoff_covers(end) {
                return Err(Refusal::Cutoff);
            }
            if s.charger.fcc_raw != TRIAL_RAW {
                return Err(Refusal::Readback);
            }
            let ma = -(s.gauge.microamps() / 1000);
            if !(-50..=125).contains(&ma) || !(-50..=125).contains(&p.ma) {
                return Err(Refusal::Protection);
            }
            if s.charger.status[(BATTERY_CHARGER_STATUS_4 - BATTERY_CHARGER_STATUS_1) as usize] != 0
                && ma >= 25
                && p.ma >= 25
            {
                inflow += 1;
                let since = *first_inflow.get_or_insert(now);
                if inflow >= 5 && now - since >= 5000 {
                    return Ok(());
                }
            } else {
                first_inflow = None;
                inflow = 0;
            }
            prev = now;
        }
        Err(Refusal::NoInflow)
    })();
    // Try the observation even if SPMI returned a write error, but don't turn that error into proof.
    let cleared = port.set_zero();
    let readback = port.limits();
    if cleared.is_err() || readback != Ok((0, 0)) {
        return Err(Refusal::UncertainStop);
    }
    result
}
