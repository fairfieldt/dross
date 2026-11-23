// SPDX-License-Identifier: GPL-2.0-only
//! One zero-FCC qualification, not a charger controller. No FCC write, pet, reset or IRQ-clear operation.
use super::{Arbiter, External, Raw, Refusal, Regs, SLAVE, Sample, Summary, recovery, regs};
#[derive(Default)]
pub struct Proof {
    used: bool,
    dirty: bool,
}
impl Proof {
    pub const fn cold() -> Self {
        Self { used: false, dirty: false }
    }
    pub fn dirty(&self) -> bool {
        self.dirty
    }
    pub fn arm<R: Regs>(
        &mut self,
        a: &mut Arbiter<R>,
        pack: External,
        start: u64,
        clock: impl Fn() -> u64,
    ) -> Result<(), Refusal> {
        self.arm_with(a, pack, start, clock, recovery::check)
    }
    pub(super) fn arm_with<R: Regs>(
        &mut self,
        a: &mut Arbiter<R>,
        pack: External,
        start: u64,
        clock: impl Fn() -> u64,
        check: fn(&Summary, External, u64, u64) -> Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        if self.used {
            return Err(Refusal::Owner);
        }
        self.used = true;
        let s = Summary::decode(&Sample::take(&mut Raw(a)).map_err(|_| Refusal::Readback)?);
        check(&s, pack, start, clock())?;
        if !(3600..3800).contains(&pack.mv)
            || s.gauge.microvolts() < 3_600_000
            || !(-40..=10).contains(&pack.ma)
            || !(-40..=10).contains(&-(s.gauge.microamps() / 1000))
            || s.charger.fcc_raw != 0
            || s.charger.status[4] != 0
            || (s.charger.wd_cfg, s.charger.wd_timeouts) != (0, 0x0f)
        {
            return Err(Refusal::Owner);
        }
        let pp = qcom_spmi::ppid(SLAVE, regs::WD_CFG);
        let id = a.apid_for(pp).ok_or(Refusal::Owner)?;
        if a.entry(id).is_none_or(|e| e.write_owner != 0)
            || !a.regs().map_channel(qcom_spmi::SDM845.chnls + qcom_spmi::CHNL_APID_STRIDE * u64::from(id))
        {
            return Err(Refusal::Owner);
        }
        self.dirty = true;
        let r = put(a, regs::SNARL_BARK_BITE_WD_CFG, 0x83).and_then(|()| put(a, regs::WD_CFG, 0x01));
        if r.is_err() {
            self.restore(a)?;
        }
        r
    }
    pub fn restore<R: Regs>(&mut self, a: &mut Arbiter<R>) -> Result<(), Refusal> {
        if !self.dirty {
            return Err(Refusal::Owner);
        }
        // Never remove the bite action with the timer armed, nor while FCC is nonzero.
        if get(a, regs::FAST_CHARGE_CURRENT_CFG)? != 0 || get(a, regs::BATTERY_CHARGER_STATUS_4)? != 0 {
            return Err(Refusal::UncertainStop);
        }
        put(a, regs::WD_CFG, 0)
            .and_then(|_| put(a, regs::SNARL_BARK_BITE_WD_CFG, 0x0f))
            .map_err(|_| Refusal::UncertainStop)?;
        self.dirty = false;
        Ok(())
    }
}
fn get<R: Regs>(a: &mut Arbiter<R>, reg: u16) -> Result<u8, Refusal> {
    let mut b = [0];
    a.read(SLAVE, reg, &mut b).map_err(|_| Refusal::Readback)?;
    Ok(b[0])
}
pub(super) fn put<R: Regs>(a: &mut Arbiter<R>, reg: u16, b: u8) -> Result<(), Refusal> {
    a.write(SLAVE, reg, &[b]).map_err(|_| Refusal::Readback)?;
    if get(a, reg)? != b {
        return Err(Refusal::Readback);
    }
    Ok(())
}
