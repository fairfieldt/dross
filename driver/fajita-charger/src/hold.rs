// SPDX-License-Identifier: GPL-2.0-only
//! Fixed, low-SOC recovery session. Back off to *zero* on an isolated input-budget indication
//! after proven inflow; no timer pet in backoff. No force-enable, generic setpoint, retry after
//! hardware trip, or retry after losing the monitor. The outer deadline never starts over.
use super::{Access, External, Raw, Refusal, Sample, Summary, pulse::Pulse, recovery, refresh::Gate};
const LIMIT: u64 = 300_000;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Fresh,
    Active,
    Draining { since: u64, quiet: Option<u64> },
    Idle { clean: Option<u64> },
    Closed,
}
pub struct Hold {
    state: State,
    managed: bool,
    campaign: Option<u64>,
    last_closed: u64,
    pulse: Pulse,
    gate: Option<Gate>,
    origin: u64,
    window: u64,
    last: u64,
    backoffs: u8,
    armed: bool,
    fingerprint: [u8; 5],
    inflow: Option<u64>,
    qualified: bool,
}
impl Hold {
    pub const fn cold() -> Self {
        Self {
            state: State::Fresh,
            managed: false,
            campaign: None,
            last_closed: 0,
            pulse: Pulse::cold(),
            gate: None,
            origin: 0,
            window: 0,
            last: 0,
            backoffs: 0,
            armed: false,
            fingerprint: [0; 5],
            inflow: None,
            qualified: false,
        }
    }
    pub const fn managed() -> Self {
        Self { managed: true, ..Self::cold() }
    }
    fn sample<A: Access>(a: &mut A) -> Result<Summary, Refusal> {
        Sample::take(&mut Raw(a)).map(|s| Summary::decode(&s)).map_err(|_| Refusal::Readback)
    }
    fn id(s: &Summary) -> [u8; 5] {
        let c = s.charger;
        [c.apsd_result, c.typec_1, c.typec_4, c.icl_options, c.icl_cfg_raw]
    }
    pub fn begin<A: Access>(
        &mut self,
        a: &mut A,
        p: External,
        start: u64,
        now: impl Fn() -> u64,
    ) -> Result<u64, Refusal> {
        if self.managed {
            if self.last_closed != 0 && start.saturating_sub(self.last_closed) < 30_000 {
                return Err(Refusal::Time);
            }
            // Ten hours from the first admitted window per boot, independent of service restarts
            // and ordinary five-minute window renewals (R11 smb-lib.c CHG_TIMEOUT_COUNT).
            if self.campaign.is_some_and(|since| start.saturating_sub(since) >= 36_000_000) {
                return Err(Refusal::Time);
            }
        }
        if self.state != State::Fresh {
            return Err(Refusal::Owner);
        }
        self.state = State::Closed;
        self.fingerprint = Self::id(&Self::sample(a)?);
        self.origin = start;
        self.campaign.get_or_insert(start);
        self.backoffs = 0;
        self.start_window(a, p, start, now)?;
        Ok(0)
    }
    fn start_window<A: Access>(
        &mut self,
        a: &mut A,
        p: External,
        start: u64,
        now: impl Fn() -> u64,
    ) -> Result<(), Refusal> {
        self.pulse = Pulse::cold();
        self.armed = true;
        self.state = State::Closed;
        self.window = start;
        if self.managed {
            self.pulse.begin_native(a, p, start, &now)?
        } else {
            self.pulse.begin_stock(a, p, start, &now)?
        }
        self.last = now();
        self.gate = Some(if self.managed { Gate::managed(start) } else { Gate::recovery(start) });
        self.state = State::Active;
        self.inflow = None;
        self.qualified = false;
        Ok(())
    }
    pub fn clear<A: Access>(&mut self, a: &mut A) -> Result<u64, Refusal> {
        self.state = State::Closed;
        self.gate = None;
        if self.armed && self.pulse.untouched() {
            let c = Self::sample(a)?.charger;
            if (c.wd_cfg, c.wd_timeouts, c.fcc_raw, c.status[4]) != (0, 0xf, 0, 0) {
                return Err(Refusal::UncertainStop);
            }
            self.armed = false;
        }
        if self.armed {
            self.pulse.clear(a)?
        } else if Self::sample(a)?.charger.fcc_raw != 0 {
            return Err(Refusal::UncertainStop);
        }
        Ok(0)
    }
    pub fn restore<A: Access>(
        &mut self,
        a: &mut A,
        p: External,
        start: u64,
        now: impl Fn() -> u64,
    ) -> Result<u64, Refusal> {
        if self.state != State::Closed {
            return Err(Refusal::Owner);
        }
        if self.armed {
            self.pulse.restore(a, p, start, &now)?;
            self.armed = false;
        } else {
            let c = Self::sample(a)?.charger;
            if (c.wd_cfg, c.wd_timeouts, c.fcc_raw, c.status[4]) != (0, 0x0f, 0, 0) {
                return Err(Refusal::UncertainStop);
            }
        }
        if self.managed {
            self.state = State::Fresh;
            self.last_closed = now();
        }
        Ok(0)
    }
    /// `save_budget` can only request a more conservative decision. It cannot manufacture
    /// a good source, shorten the rest window, refresh the timer or set a positive current.
    pub fn step<A: Access>(
        &mut self,
        a: &mut A,
        p: External,
        start: u64,
        now: impl Fn() -> u64,
        save_budget: bool,
    ) -> Result<u64, Refusal> {
        let r = self.next(a, p, start, now, save_budget);
        if r.is_err() {
            self.abort();
        }
        r
    }
    pub fn abort(&mut self) {
        self.state = State::Closed;
        self.gate = None;
    }
    fn next<A: Access>(
        &mut self,
        a: &mut A,
        p: External,
        start: u64,
        now: impl Fn() -> u64,
        save_budget: bool,
    ) -> Result<u64, Refusal> {
        let s = Self::sample(a)?;
        let t = now();
        let c = s.charger;
        let ma = -(s.gauge.microamps() / 1000);
        if start < self.last
            || t.checked_sub(self.last).is_none_or(|dt| dt == 0 || dt > 1500)
            || t.checked_sub(start).is_none_or(|dt| dt > 1000)
        {
            return Err(Refusal::Stale);
        }
        if t.checked_sub(self.origin).is_none_or(|dt| dt >= LIMIT) {
            return Err(Refusal::Time);
        }
        self.last = t;
        if Self::id(&s) != self.fingerprint {
            return Err(Refusal::Source);
        }
        let admission = recovery::check_external_fg(&s, p, start, t);
        if self.managed && !recovery::stable_supply(&c) {
            return Err(Refusal::Source);
        }
        // With an intact supply, the port defending its own 500 mA ceiling is not a fault even
        // when one sample reports it while another does not. R11 logs it and keeps charging.
        let admission = match admission {
            Err(Refusal::InputLimit) if self.managed && recovery::stable_supply(&c) => Ok(()),
            other => other,
        };
        if admission == Err(Refusal::Protection) {
            crate::diag!(&s);
        }
        let limited = match admission {
            Ok(()) => save_budget,
            Err(Refusal::InputLimit) => {
                // A resting window is judged by the supply being intact: the port already
                // regulated at 500 mA with zero battery demand. It is not a fresh fault, and
                // must not keep restarting the rest interval.
                !(self.managed
                    && !save_budget
                    && if self.state == State::Active {
                        t - self.window <= 5000 || recovery::regulated_input(&s, p)
                    } else if matches!(self.state, State::Idle { .. }) {
                        recovery::stable_supply(&c) && c.fcc_raw == 0 && c.status[4] == 0
                    } else {
                        false
                    })
            }
            Err(e) => return Err(e),
        };
        let low = super::refresh::lowest_ma(self.managed);
        if !(low..=95).contains(&p.ma) || !(i32::from(low)..=95).contains(&ma) {
            return Err(Refusal::Protection);
        }
        match self.state {
            State::Active => {
                if limited {
                    // A regulated port may still blink into its limit on a single sample. Rest at
                    // zero and re-enter only on a fresh qualifying window; do not end the service.
                    // Real faults (over/under voltage, AICL failure, temperature, path, gauge) were
                    // already classified above and still end the window.
                    if (c.fcc_raw, c.wd_cfg, c.wd_timeouts) != (2, 1, 0x83) || self.backoffs >= 2 {
                        return Err(Refusal::InputLimit);
                    }
                    self.gate = None;
                    self.pulse.clear(a)?;
                    self.backoffs += 1;
                    self.state = State::Draining { since: t, quiet: None };
                    return Ok(3);
                }
                // Same independently read PMIC record for protection classification and timer authorization.
                let action = match self.gate.as_mut().ok_or(Refusal::Owner)?.sample(&s, p, start, t) {
                    // No net inflow into a woken pack is a reason to stop asking, not a fault.
                    // Rest at zero and let a fresh window decide again; never extend a timer.
                    Err(Refusal::NoInflow)
                        if self.managed
                            && (c.fcc_raw, c.wd_cfg, c.wd_timeouts) == (2, 1, 0x83)
                            && self.backoffs < 2 =>
                    {
                        self.gate = None;
                        self.pulse.clear(a)?;
                        self.backoffs += 1;
                        self.state = State::Draining { since: t, quiet: None };
                        return Ok(3);
                    }
                    other => other?,
                };
                if c.fcc_raw == 2 && p.ma >= 25 && ma >= 25 && c.status[4] != 0 {
                    if t - *self.inflow.get_or_insert(t) >= 5000 {
                        self.qualified = true;
                    }
                } else {
                    self.inflow = None;
                }
                super::refresh::apply(a, action)
            }
            State::Draining { since, mut quiet } => {
                if t - since > 10_000 || (c.fcc_raw, c.wd_cfg, c.wd_timeouts) != (0, 1, 0x83) {
                    return Err(Refusal::UncertainStop);
                }
                if p.ma <= 10 && ma <= 10 && c.status[4] == 0 {
                    if t - *quiet.get_or_insert(t) >= 2500 {
                        self.pulse.restore(a, p, start, &now)?;
                        self.armed = false;
                        self.state = State::Idle { clean: None };
                        return Ok(4);
                    }
                } else {
                    quiet = None;
                }
                self.state = State::Draining { since, quiet };
                Ok(3)
            }
            State::Idle { mut clean } => {
                if (c.fcc_raw, c.status[4], c.wd_cfg, c.wd_timeouts) != (0, 0, 0, 0xf) {
                    return Err(Refusal::UncertainStop);
                }
                // A gauge can show one impossible sample. Nothing is commanded while resting and
                // no timer is extended, so keep supervising and wait for a quiet reading again
                // instead of ending the service. The independent hardware cutoff is unaffected.
                if p.ma > 10 || ma > 10 {
                    if !self.managed {
                        return Err(Refusal::UncertainStop);
                    }
                    self.state = State::Idle { clean: None };
                    return Ok(4);
                }
                if limited {
                    clean = None
                } else if t - *clean.get_or_insert(t) >= 30_000 * u64::from(self.backoffs) {
                    if t - self.origin + 30_000 >= LIMIT {
                        return Err(Refusal::Time);
                    }
                    self.start_window(a, p, start, now)?;
                    return Ok(5);
                }
                self.state = State::Idle { clean };
                Ok(4)
            }
            _ => Err(Refusal::Owner),
        }
    }
}
