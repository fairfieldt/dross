// SPDX-License-Identifier: GPL-2.0-only
//! One bounded FCC pulse; never pet the autonomous PMIC timer. No caller-supplied setting.
use super::{Arbiter, External, Raw, Refusal, Regs, Sample, Summary, cutoff::Proof, recovery, regs};
pub struct Pulse {
    proof: Proof,
    attempted: bool,
    cleared: bool,
}
impl Pulse {
    pub const fn cold() -> Self {
        Self { proof: Proof::cold(), attempted: false, cleared: false }
    }
    pub(super) fn untouched(&self) -> bool {
        !self.attempted && !self.proof.dirty()
    }
    pub fn begin<R: Regs>(
        &mut self,
        a: &mut Arbiter<R>,
        p: External,
        start: u64,
        now: impl Fn() -> u64,
    ) -> Result<(), Refusal> {
        self.begin_raw(a, p, start, now, 4, recovery::check)
    }
    /// Limited host: request 75 mA of battery current instead of increasing USB input power.
    pub fn begin_recovery<R: Regs>(
        &mut self,
        a: &mut Arbiter<R>,
        p: External,
        start: u64,
        now: impl Fn() -> u64,
    ) -> Result<(), Refusal> {
        self.begin_raw(a, p, start, now, 3, recovery::check)
    }
    pub(super) fn begin_stock<R: Regs>(
        &mut self,
        a: &mut Arbiter<R>,
        p: External,
        start: u64,
        now: impl Fn() -> u64,
    ) -> Result<(), Refusal> {
        self.begin_raw(a, p, start, now, 3, recovery::check_external_fg)
    }
    pub(super) fn begin_native<R: Regs>(
        &mut self,
        a: &mut Arbiter<R>,
        p: External,
        start: u64,
        now: impl Fn() -> u64,
    ) -> Result<(), Refusal> {
        self.begin_raw(a, p, start, now, 3, recovery::managed_baseline)
    }
    fn begin_raw<R: Regs>(
        &mut self,
        a: &mut Arbiter<R>,
        p: External,
        start: u64,
        now: impl Fn() -> u64,
        raw: u8,
        check: fn(&Summary, External, u64, u64) -> Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        if self.attempted {
            return Err(Refusal::Owner);
        }
        let ap = a.apid_for(0x210).ok_or(Refusal::Owner)?;
        if a.entry(ap).is_none_or(|e| e.write_owner != 0)
            || !a.regs().map_channel(qcom_spmi::SDM845.chnls + qcom_spmi::CHNL_APID_STRIDE * u64::from(ap))
        {
            return Err(Refusal::Owner);
        }
        self.proof.arm_with(a, p, start, &now, check)?;
        let r = (|| {
            let s = Summary::decode(&Sample::take(&mut Raw(a)).map_err(|_| Refusal::Readback)?);
            check(&s, p, start, now())?;
            if (s.charger.wd_cfg, s.charger.wd_timeouts, s.charger.fcc_raw, s.charger.status[4]) != (1, 0x83, 0, 0) {
                return Err(Refusal::Cutoff);
            }
            self.attempted = true;
            super::cutoff::put(a, regs::FAST_CHARGE_CURRENT_CFG, raw)
        })();
        if r.is_err() {
            if self.attempted {
                self.clear(a)?;
            } else {
                self.proof.restore(a)?;
            }
        }
        r
    }
    pub fn clear<R: Regs>(&mut self, a: &mut Arbiter<R>) -> Result<(), Refusal> {
        if !self.attempted || !self.proof.dirty() {
            return Err(Refusal::Owner);
        }
        super::cutoff::put(a, regs::FAST_CHARGE_CURRENT_CFG, 0).map_err(|_| Refusal::UncertainStop)?;
        self.cleared = true;
        Ok(())
    }
    pub fn restore<R: Regs>(
        &mut self,
        a: &mut Arbiter<R>,
        p: External,
        start: u64,
        now: impl Fn() -> u64,
    ) -> Result<(), Refusal> {
        if !self.cleared {
            return Err(Refusal::Owner);
        }
        let s = Summary::decode(&Sample::take(&mut Raw(a)).map_err(|_| Refusal::Readback)?);
        let c = s.charger;
        if s.problem().is_some()
            || !c.usb_online()
            || p.percent > 30
            || !(180..=380).contains(&p.decic)
            || !(3500..3800).contains(&p.mv)
            || now().checked_sub(start).is_none_or(|ms| ms > 1000)
            || !(-80..=10).contains(&p.ma)
            || !(-80..=10).contains(&-(s.gauge.microamps() / 1000))
            || (c.wd_cfg, c.wd_timeouts) != (1, 0x83)
        {
            return Err(Refusal::UncertainStop);
        }
        self.proof.restore(a)
    }
}
