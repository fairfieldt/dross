// SPDX-License-Identifier: GPL-2.0-only
//! A charge window an earlier run of the owner left behind. The owner is a user-space service
//! (powerd over spmid's battery window); a crash, a shipped build or a restart leaves the PMIC as
//! it was: FCC nonzero and the watchdog armed (WD_CFG 1, bite 0x83). The armed watchdog still
//! stops charging by itself once check-ins stop. A fresh run must not adopt that window. It sets
//! zero at once, waits until neither gauge shows inflow and the post-JEITA status is zero for
//! 2.5 s, then puts back the inherited watchdog (0, 0x0f), in the same order as the pulse's own
//! restore (both gauges were required once; now the PMIC's instantaneous current and status, see
//! `step`). It never sets a positive current, never pets, and refuses a watchdog setting that is
//! neither the inherited nor the owner's.
use super::{Access, External, Raw, Refusal, Sample, Summary, cutoff::put, regs};

/// The inherited, untouched setting: watchdog off with the stock timeouts, no charge current.
pub fn clean(s: &Summary) -> bool {
    let c = s.charger;
    (c.wd_cfg, c.wd_timeouts, c.fcc_raw, c.status[4]) == (0, 0x0f, 0, 0)
}

#[derive(Default)]
pub struct Unwind {
    quiet: Option<u64>,
}

impl Unwind {
    pub const fn new() -> Self {
        Self { quiet: None }
    }
    /// One supervised step: Ok(true) once the inherited state is back. `p` is a TI sample taken
    /// at or after `start`; `now` is the time of this step.
    pub fn step<A: Access>(&mut self, a: &mut A, p: External, start: u64, now: u64) -> Result<bool, Refusal> {
        let s = Summary::decode(&Sample::take(&mut Raw(a)).map_err(|_| Refusal::Readback)?);
        let c = s.charger;
        if !matches!(c.wd_cfg, 0 | 1) || !matches!(c.wd_timeouts, 0x0f | 0x83) {
            return Err(Refusal::UncertainStop);
        }
        if c.fcc_raw != 0 {
            self.quiet = None;
            put(a, regs::FAST_CHARGE_CURRENT_CFG, 0).map_err(|_| Refusal::UncertainStop)?;
            return Ok(false);
        }
        if clean(&s) {
            return Ok(true);
        }
        // The charger's own readings decide: the TI's one-second average lags and rests at +3 to
        // +15 mA on this pack, which kept an unwind waiting toward the 24 s bite
        // (results/charge-2300/ram-11-guard). The TI sample still has to be fresh and sane.
        let ma = -(s.gauge.microamps() / 1000);
        let fresh = now.checked_sub(start).is_some_and(|ms| ms <= 1000);
        if !fresh || p.ma > 95 || ma > 10 || c.status[4] != 0 {
            self.quiet = None;
            return Ok(false);
        }
        if now.saturating_sub(*self.quiet.get_or_insert(now)) < 2500 {
            return Ok(false);
        }
        put(a, regs::WD_CFG, 0)
            .and_then(|_| put(a, regs::SNARL_BARK_BITE_WD_CFG, 0x0f))
            .map_err(|_| Refusal::UncertainStop)?;
        Ok(true)
    }
}
