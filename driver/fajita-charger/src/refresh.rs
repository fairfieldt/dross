// SPDX-License-Identifier: GPL-2.0-only
//! Admission of *one* possible watchdog refresh for qualification. No register or timer operations here.
//! Arm/zero/restore remain with the exclusive owner. Do not extend a session on a cached reading, on the
//! pet command returning success, or on this predicate alone. A hardware trace must also establish a later
//! bark/bite and both currents dropping while the positive FCC is still requested on the same attachment.
use super::{External, Refusal, Summary, recovery, regs};

#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Observe,
    ReduceOnce,
    RefreshOnce,
}

/// Clock values are from the owner, not a service-provided clock. References: R11 smb-lib.c:5362,
/// smb-reg.h:909–910. Unrefreshed zero-FCC hardware: WD status bit0 = 1 then 0 (+16s) then 1 and
/// disabled (+24s), results/cell-2250/zero-85-live.log. Inflow settling: pulse-87-live.log.
pub struct Gate {
    start: u64,
    last: u64,
    since: Option<u64>,
    seen_counting: bool,
    used: bool,
    refused: bool,
    reduced: bool,
    managed: bool,
    awake: bool,
    recovery: bool,
    epoch: u64,
    renewals: u8,
}
impl Gate {
    pub const fn new(start: u64) -> Self {
        Self {
            start,
            last: start,
            since: None,
            seen_counting: false,
            used: false,
            refused: false,
            reduced: false,
            managed: false,
            awake: false,
            recovery: false,
            epoch: start,
            renewals: 0,
        }
    }
    /// Five minutes of monitored recovery. A fixed absolute life and an independent per-cycle
    /// deadline. A failed/stale monitor cannot issue one final refresh or restart this instance.
    pub fn recovery(start: u64) -> Self {
        Self { recovery: true, ..Self::new(start) }
    }
    pub fn managed(start: u64) -> Self {
        Self { managed: true, ..Self::recovery(start) }
    }
    pub fn sample(&mut self, s: &Summary, p: External, began: u64, now: u64) -> Result<Action, Refusal> {
        if self.refused {
            return Err(Refusal::Owner);
        }
        let r = self.next(s, p, began, now);
        if r.is_err() {
            self.refused = true;
        }
        r
    }
    fn next(&mut self, s: &Summary, p: External, began: u64, now: u64) -> Result<Action, Refusal> {
        if began < self.last || now.checked_sub(self.last).is_none_or(|dt| dt == 0 || dt > 1500) {
            return Err(Refusal::Stale);
        }
        self.last = now;
        let age = now.checked_sub(self.start).ok_or(Refusal::Time)?;
        if age >= if self.recovery { 300_000 } else { 46_000 } {
            return Err(Refusal::Time);
        }
        match (if self.recovery { recovery::check_external_fg } else { recovery::check })(s, p, began, now) {
            // A 500 mA port defending its own ceiling is its normal operating state, not an
            // input fault: it may drop the delivered current to zero within the limit. R11
            // smb-lib.c only logs TYPEC_VBUS_ERROR and reads CHGR STATUS_2 bit 7; it does not
            // end charging. Keep the fixed 50 mA request and supervise the real faults.
            Err(Refusal::InputLimit) if self.managed && recovery::stable_supply(&s.charger) => (),

            other => other?,
        }
        let c = s.charger;
        let ma = -(s.gauge.microamps() / 1000);
        if (c.wd_cfg, c.wd_timeouts, c.fcc_raw) != (1, 0x83, if self.reduced { 2 } else { 3 })
            || !(i32::from(lowest_ma(self.managed))..=95).contains(&ma)
            || !(lowest_ma(self.managed)..=95).contains(&p.ma)
        {
            return Err(Refusal::Protection);
        }
        // Require agreement well above the observed idle offsets. Don't call pet to escape a droop.
        let inflow = c.status[4] != 0
            && (25..=95).contains(&ma)
            && (25..=95).contains(&p.ma)
            && ma.abs_diff(i32::from(p.ma)) <= 20;
        if inflow {
            self.since.get_or_insert(now);
            self.awake = true;
        } else {
            self.since = None;
            if age >= 5000 && !self.managed {
                return Err(Refusal::NoInflow);
            }
        }
        // The pack can sleep below its comparator threshold. At 75 mA it woke with
        // actual +72/+63 mA (results/cell-2250/mode75-live.log). Once awake, leave
        // 25 mA more USB headroom. This only ever lowers the load; an asserted
        // input limit, including here, already failed `check`. No timer extension.
        // No second confirmation is needed to *lower* demand. On the installed cable
        // input limiting occurred 411 ms after the first confirmed inflow sample
        // (results/cell-2250/standby-derate-live.log). Renewal still needs 5 s.
        if !self.reduced && inflow {
            self.reduced = true;
            return Ok(Action::ReduceOnce);
        }
        if self.recovery && self.renewals != 0 && c.fcc_raw != 2 {
            return Err(Refusal::Readback);
        }
        if self.used && !self.recovery {
            return Ok(Action::Observe);
        }
        let counting = c.wdog_status & regs::BARK_BITE_STATUS_BIT != 0;
        let epoch = now.checked_sub(self.epoch).ok_or(Refusal::Time)?;
        if epoch < 15_000 {
            if !counting && self.recovery && self.renewals > 0 && !self.seen_counting && epoch <= 1500 {
                return Ok(Action::Observe);
            }
            if !counting {
                return Err(Refusal::Cutoff);
            }
            self.seen_counting = true;
            return Ok(Action::Observe);
        }
        if epoch > 19_000 || !self.seen_counting {
            return Err(Refusal::Cutoff);
        }
        if counting {
            return Ok(Action::Observe);
        }
        let started = if self.managed {
            self.since.is_some_and(|t| now - t >= 5000) || self.awake
        } else {
            self.since.is_some_and(|t| now - t >= 5000)
        };
        if !started {
            return Err(Refusal::NoInflow);
        }
        if self.recovery {
            if self.renewals >= 18 || !self.reduced {
                return Err(Refusal::Cutoff);
            }
            self.renewals += 1;
            self.seen_counting = false;
            self.epoch = now;
            self.since = None;
        }
        self.used = true;
        Ok(Action::RefreshOnce)
    }
}

/// Read the PMIC independently in the exclusive owner. Caller supplies a contemporaneous TI read;
/// a service cannot submit either gauge value. Command writes are not evidence of timer extension.
pub fn step<A: super::Access>(
    gate: &mut Gate,
    a: &mut A,
    p: External,
    start: u64,
    now: impl Fn() -> u64,
    refused: impl FnOnce(&Summary, Refusal),
) -> Result<u64, Refusal> {
    let s = Summary::decode(&super::Sample::take(&mut super::Raw(a)).map_err(|_| Refusal::Readback)?);
    apply(a, gate.sample(&s, p, start, now()).inspect_err(|e| refused(&s, *e))?)
}
pub(super) fn apply<A: super::Access>(a: &mut A, action: Action) -> Result<u64, Refusal> {
    match action {
        Action::Observe => Ok(0),
        Action::ReduceOnce => {
            super::cutoff::put(a, regs::FAST_CHARGE_CURRENT_CFG, 2)?;
            Ok(2)
        }
        Action::RefreshOnce => {
            a.write(0x1643, &[1]).map_err(|_| Refusal::Readback)?;
            Ok(1)
        }
    }
}

/// The most negative battery current (out of the pack) a window sample may show. The upper bound
/// (95 mA with at most 75 mA requested) is the protection; a discharge is not. On the 6T's 500 mA
/// port a load burst (a Wi-Fi join) took more than the port gives and the PMIC's instantaneous
/// reading showed -104 mA against the TI average's +26 mA, which ended every native window
/// (results/charge-2300/ram-4-diag). Native windows accept such a sample as no inflow at that
/// instant; the bounded recovery trials keep their narrow -40 mA bound.
pub const fn lowest_ma(managed: bool) -> i16 {
    if managed { -2000 } else { -40 }
}

/// SLUUAS7B tables 4-2/4-3, section 4.4: initialized, sealed, cell detected, no gauge
/// update/hibernate/thermal or calibration state. Sleep itself is observable at admission;
/// unlike hibernate it still measures autonomously (2.4.5). Never refresh on stale idle current.
pub fn pack_ready(combined: u32) -> bool {
    let ctl = combined as u16;
    let flags = (combined >> 16) as u16;
    (ctl & 0x2080) == 0x2080 && ctl & 0x9c40 == 0 && flags & 8 != 0 && flags & 0xc010 == 0
}
