// SPDX-License-Identifier: GPL-2.0-only
//! What a phone shell's status bar needs, for the touch shell's `StatusSource::battery` (branch oscar/phone-shell,
//! `dross/desktop/core/src/status.rs`). The shell asks once a frame and an answer must not block, so [`Poller`] keeps
//! the last answer and takes a new sample at most once a period (32 PMIC reads, well under a millisecond). Its
//! answer is `None` until a sample passes every check in `Summary::problem`, and again after a failed read or check,
//! so the bar leaves the item out rather than show a stale or wrong figure.
//!
//! The shell side, not merged anywhere yet:
//!
//! ```ignore
//! impl<R: pmi8998_battery::Reader> StatusSource for PhoneStatus<R> {
//!     fn battery(&mut self) -> Option<Battery> {
//!         let now = self.clock.milliseconds();
//!         self.battery.answer(now).map(|b| Battery { percent: b.percent, charging: b.charging })
//!     }
//!     // wall_time and wifi as before
//! }
//! ```
use crate::decode::{State, Summary};
use crate::{Reader, Sample};

/// How often a new sample is taken. The gauge's percent moves by one in minutes at the currents a phone draws.
pub const PERIOD_MS: u64 = 30_000;

/// The status bar's battery: percent and whether it is charging.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Battery {
    pub percent: u8,
    pub charging: bool,
}
impl Battery {
    /// From a sample that passed its checks; `None` otherwise. `charging` is the stock driver's state, and also needs a
    /// fast-charge current setting above zero: both phones booted into Dross with the charger in its taper phase
    /// ("charging" to the stock rule) but `FAST_CHARGE_CURRENT_CFG` at 0 and the battery giving current out
    /// (results/oneplus-6/battery-20261112/console-1.log, results/oneplus-6t/battery-20261112/console-1.log).
    pub fn from_summary(summary: &Summary) -> Option<Self> {
        if summary.problem().is_some() {
            return None;
        }
        let charging = summary.charger.state() == State::Charging && summary.charger.fcc_ma() > 0;
        Some(Self { percent: summary.gauge.percent(), charging })
    }
}

/// The last answer and when it was taken.
pub struct Poller<R> {
    reader: R,
    last: Option<(u64, Option<Battery>)>,
}
impl<R: Reader> Poller<R> {
    pub fn new(reader: R) -> Self {
        Self { reader, last: None }
    }
    pub fn reader(&self) -> &R {
        &self.reader
    }
    /// The battery at `now_ms` on a monotonic clock: a new sample when the last is a period old, else the last answer.
    pub fn answer(&mut self, now_ms: u64) -> Option<Battery> {
        match self.last {
            Some((at, answer)) if now_ms.saturating_sub(at) < PERIOD_MS => answer,
            _ => {
                let answer = Sample::take(&mut self.reader).ok().and_then(|s| Battery::from_summary(&Summary::decode(&s)));
                self.last = Some((now_ms, answer));
                answer
            }
        }
    }
}
