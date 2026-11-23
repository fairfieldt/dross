// SPDX-License-Identifier: GPL-2.0-only
//! One zero-FCC qualification, not a charger controller. No FCC write, pet, reset or IRQ-clear operation.
use super::{Access, External, Raw, Refusal, Sample, Summary, recovery, regs};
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
    pub fn arm<A: Access>(
        &mut self,
        a: &mut A,
        pack: External,
        start: u64,
        clock: impl Fn() -> u64,
    ) -> Result<(), Refusal> {
        self.arm_with(a, pack, start, clock, recovery::check)
    }
    pub(super) fn arm_with<A: Access>(
        &mut self,
        a: &mut A,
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
        // The bus owner admitted this slave's writable window; there is no arbiter of our own.
        self.dirty = true;
        let r = put(a, regs::SNARL_BARK_BITE_WD_CFG, 0x83).and_then(|()| put(a, regs::WD_CFG, 0x01));
        if r.is_err() {
            self.restore(a)?;
        }
        r
    }
    pub fn restore<A: Access>(&mut self, a: &mut A) -> Result<(), Refusal> {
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
fn get<A: Access>(a: &mut A, reg: u16) -> Result<u8, Refusal> {
    let mut b = [0];
    a.read(reg, &mut b).map_err(|_| Refusal::Readback)?;
    Ok(b[0])
}
pub(super) fn put<A: Access>(a: &mut A, reg: u16, b: u8) -> Result<(), Refusal> {
    a.write(reg, &[b]).map_err(|_| Refusal::Readback)?;
    if get(a, reg)? != b {
        return Err(Refusal::Readback);
    }
    Ok(())
}
