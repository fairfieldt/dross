// SPDX-License-Identifier: GPL-2.0-or-later
//! The OnePlus 6T's charge owner: normal charging to full, as a phone charges. The PMI8998's own
//! charger does constant current and voltage, termination, recharge and JEITA from the OEM's setup;
//! this owner sets the input current limit the source offers (1.5 A on a Type-C 1.5 A port; AICL
//! stays on) and the OEM's charge current for the pack's temperature region (1950 mA at 16-45 C,
//! 1625 mA at 12-16 C; driver/fajita-charger `normal`), and feeds the PMIC's charge watchdog while the
//! paired readings (qcom-gauged's TI pack gauge and the PMIC's own gauge) are fresh and sane. If it
//! stops feeding it, the watchdog's bite turns charging off by itself.
//!
//! Two user-space services carry it: spmid's battery window (FCC 0x1061 up to 1950 mA, the input
//! limit 0x1370 up to 1.8 A, the watchdog's two settings and its pet, each read back but the pet)
//! and qcom-gauged. No shell or settings control, no float voltage, JEITA or enable-command change.
//!
//! Charging stops (FCC zero, then the inherited watchdog back once both gauges are quiet) on an
//! unplugged cable, a pack temperature outside the OEM's pre-normal and normal regions (12-45 C), an unreachable or
//! unready gauge, or a disagreement or protection reading, but only after `normal::BAD_SAMPLES`
//! bad samples in a row: one bad sample never stops it. It starts again by itself once a clean
//! baseline returns. A stop for a fault (anything but the cable, the temperature or the gauge being
//! unreachable) that happens a third time within 30 minutes closes the owner until the cable is
//! unplugged and plugged in. Termination (full) keeps the watchdog fed, and the PMIC recharges by
//! itself at its threshold. A window an earlier run left (powerd restarted) is unwound first.
#[cfg(feature = "native")]
extern crate alloc;
use core::fmt;
use dross_rt::Error;
use fajita_charger::{Access, normal, refresh::pack_ready, unwind::Unwind};
use pmi8998_battery::{
    Sample,
    decode::{State, Summary},
    recovery::{External, Refusal},
};

/// What the owner runs on: the gauge service, the clock and the log. The PMIC is an `Access`.
pub trait Env {
    /// One gauge request (qcom_gauged::{SAMPLE, STATUS, CAPACITY, THERMOMETRY}).
    fn gauge(&mut self, op: u64) -> Result<u64, Error>;
    fn now_ms(&self) -> u64;
    fn sleep_ms(&mut self, ms: u64);
    fn log(&mut self, line: fmt::Arguments);
}

// qcom_gauged's ops (dross/user/qcom-gauged/src/lib.rs); the wire is the same `pmic::Request` with
// a reply channel that qcom_pmic::Control speaks, so powerd needs no dependency on the I2C crates.
const SAMPLE: u64 = 1;
const STATUS: u64 = 2;
const CAPACITY: u64 = 3;
const THERMOMETRY: u64 = 4;

const POLL_MS: u64 = 400;
const CLOSED_POLL_MS: u64 = 2000;
/// A clean, plugged baseline this long before charging starts.
const SETTLE_MS: u64 = 10_000;
/// Rest after a stop before a new start.
const REST_MS: u64 = 30_000;
/// Measurements logged this often while charging.
const REPORT_MS: u64 = 60_000;
/// Fault stops within this long that close the owner.
const FAULT_WINDOW_MS: u64 = 30 * 60_000;
const MAX_FAULTS: usize = 3;
/// PMIC current samples averaged against the TI's one-second average.
const AVERAGE: usize = 5;
/// A planned stop's bound for showing both gauges quiet (unwind needs 2.5 s of it).
const QUIESCE_MS: u64 = 6_000;
const QUIESCE_POLL_MS: u64 = 200;

/// Clearing a bitten charger (normal::watchdog_reset, then normal::input_suspend), once per plug-in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Recover {
    Ready,
    Reset(u64),
    Suspended(u64),
    Resumed(u64),
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    /// An earlier run's charge is being taken back to the inherited state.
    Unwinding,
    Idle,
    Charging,
    Stopping,
    /// After repeated faults: nothing until the cable is unplugged and plugged in again.
    Closed,
}

/// Measurements over one report period, logged and then started again.
#[derive(Clone, Copy, Default)]
struct Stats {
    samples: u32,
    bad: u32,
    limited: u32,
    ti: (i32, i32, i32),
    pmic: (i32, i32, i32),
    mv: (u32, u32),
    decic: (i16, i16),
}
impl Stats {
    fn add(&mut self, p: External, pmic_ma: i32, limited: bool) {
        let first = self.samples == 0;
        let ma = i32::from(p.ma);
        let span = |v: &mut (i32, i32, i32), x: i32| {
            *v = if first { (x, x, x) } else { (v.0.min(x), v.1.max(x), v.2 + x) };
        };
        span(&mut self.ti, ma);
        span(&mut self.pmic, pmic_ma);
        let mv = u32::from(p.mv);
        self.mv = if first { (mv, mv) } else { (self.mv.0.min(mv), self.mv.1.max(mv)) };
        self.decic = if first { (p.decic, p.decic) } else { (self.decic.0.min(p.decic), self.decic.1.max(p.decic)) };
        self.samples += 1;
        self.limited += u32::from(limited);
    }
    fn mean(&self, sum: i32) -> i32 {
        sum / self.samples.max(1) as i32
    }
}

pub struct Owner<A: Access, E: Env> {
    pmic: A,
    env: E,
    unwind: Unwind,
    phase: Phase,
    next: u64,
    good: Option<u64>,
    cool_until: u64,
    logged: u64,
    /// The charge current set (raw, 25 mA steps), and the input limit found before the start.
    fcc: u8,
    icl_before: Option<u8>,
    /// Consecutive bad samples, and the last reason.
    bad: u32,
    last_bad: Option<Refusal>,
    stats: Stats,
    reported: u64,
    history: [i32; AVERAGE],
    seen: usize,
    faults: [Option<u64>; MAX_FAULTS],
    lock: bool,
    saw_unplug: bool,
    full: bool,
    started_mah: Option<u16>,
    bad_logged: u64,
    recover: Recover,
}

fn pack(v: u64) -> External {
    External { mv: v as u16, decic: (v >> 16) as i16, ma: (v >> 32) as i16, percent: (v >> 48) as u8 }
}

/// Whether a stop is a fault that counts toward closing the owner.
fn fault(reason: Refusal) -> bool {
    !matches!(reason, Refusal::Source | Refusal::Temperature | Refusal::Stale)
}

impl<A: Access, E: Env> Owner<A, E> {
    pub fn new(pmic: A, env: E) -> Self {
        Self {
            pmic,
            env,
            unwind: Unwind::new(),
            phase: Phase::Unwinding,
            next: 0,
            good: None,
            cool_until: 0,
            logged: 0,
            fcc: 0,
            icl_before: None,
            bad: 0,
            last_bad: None,
            stats: Stats::default(),
            reported: 0,
            history: [0; AVERAGE],
            seen: 0,
            faults: [None; MAX_FAULTS],
            lock: false,
            saw_unplug: false,
            full: false,
            started_mah: None,
            bad_logged: 0,
            recover: Recover::Ready,
        }
    }
    pub fn phase(&self) -> Phase {
        self.phase
    }
    /// The FCC the owner has set, in mA (0 when not charging).
    pub fn current_ma(&self) -> u32 {
        if self.phase == Phase::Charging { u32::from(self.fcc) * normal::STEP_MA } else { 0 }
    }
    pub fn pmic(&mut self) -> &mut A {
        &mut self.pmic
    }
    pub fn env(&mut self) -> &mut E {
        &mut self.env
    }
    /// When the next poll is due, in ms.
    pub fn next_ms(&self) -> u64 {
        self.next
    }

    fn sample(&mut self) -> Result<External, Error> {
        self.env.gauge(SAMPLE).map(pack)
    }
    /// A ready, sealed gauge whose Temperature is its own reading, then a fresh sample.
    fn admitted(&mut self) -> Result<External, Error> {
        if !pack_ready(self.env.gauge(STATUS)? as u32) {
            return Err(Error::ShouldWait);
        }
        // SLUUAS7B 2.2, 4.2, 4.14: Temperature can be host-written; this Fajita reports TEMPS=0
        // and matching on-chip readings (results/cell-2250/thermal-93-live.log).
        let t = self.env.gauge(THERMOMETRY)?;
        if t & 1 != 0 || ((t >> 16) as u16).abs_diff((t >> 32) as u16) > 3 {
            return Err(Error::ShouldWait);
        }
        self.sample()
    }
    fn capacity(&mut self) -> Option<u16> {
        self.env.gauge(CAPACITY).ok().map(|v| v as u16)
    }
    fn average(&mut self, pmic_ma: i32) -> i32 {
        self.history[self.seen % AVERAGE] = pmic_ma;
        self.seen += 1;
        let n = self.seen.min(AVERAGE);
        self.history[..n].iter().sum::<i32>() / n as i32
    }

    /// Before a planned exit (init's stop, which on the phone also comes before every restart and
    /// power-off, `%end-stop=1`): zero current, then put the inherited watchdog back once both
    /// gauges are quiet, within `QUIESCE_MS`. A watchdog left armed would bite while the phone
    /// restarts and leave the charger disabled until the cable is reconnected. If quiet can't be
    /// shown in time the watchdog stays armed: the bite then stops charging, as it must.
    pub fn quiesce(&mut self) {
        if let Recover::Suspended(_) = self.recover {
            let _ = normal::input_suspend(&mut self.pmic, false);
            self.recover = Recover::Failed;
        }
        if matches!(self.phase, Phase::Idle | Phase::Closed) {
            return;
        }
        let r = normal::stop(&mut self.pmic);
        let end = self.env.now_ms() + QUIESCE_MS;
        let mut quiet: Option<u64> = None;
        let mut last = None;
        loop {
            let now = self.env.now_ms();
            match Sample::take(&mut Raw(&mut self.pmic)).map(|raw| Summary::decode(&raw)) {
                Ok(s) if normal::charger_quiet(&s) => {
                    if now - *quiet.get_or_insert(now) >= normal::QUIET_FOR_STOP_MS {
                        let w = normal::restore_watchdog(&mut self.pmic);
                        if w.is_ok() {
                            self.put_back_icl();
                            self.env.log(format_args!("powerd: charging off for the stop (zero={r:?}); watchdog restored"));
                            self.phase = Phase::Idle;
                            return;
                        }
                        last = Some(w);
                    }
                }
                Ok(s) => {
                    quiet = None;
                    let c = s.charger;
                    last = Some(Err(Refusal::UncertainStop));
                    if now >= end {
                        self.env.log(format_args!(
                            "powerd: charging zeroed for the stop (zero={r:?}) but the charger shows FCC/post={}/{} PMIC {} mA; watchdog left armed",
                            c.fcc_raw, c.status[4], -(s.gauge.microamps() / 1000)
                        ));
                        return;
                    }
                }
                Err(_) => quiet = None,
            }
            if now >= end {
                self.env.log(format_args!("powerd: charging zeroed for the stop (zero={r:?}) but not shown quiet ({last:?}); watchdog left armed"));
                return;
            }
            self.env.sleep_ms(QUIESCE_POLL_MS);
        }
    }

    /// The input limit back to what it was before this run raised it.
    fn put_back_icl(&mut self) {
        if let Some(raw) = self.icl_before.take()
            && let Err(e) = normal::restore_icl(&mut self.pmic, raw)
        {
            self.env.log(format_args!("powerd: input limit restore refused {e:?}"));
        }
    }

    fn stop(&mut self, now: u64, reason: Refusal) {
        if fault(reason) {
            self.faults.rotate_left(1);
            self.faults[MAX_FAULTS - 1] = Some(now);
            if self.faults.iter().all(|t| t.is_some_and(|t| now - t <= FAULT_WINDOW_MS)) {
                self.lock = true;
            }
        }
        let r = normal::stop(&mut self.pmic);
        self.env.log(format_args!(
            "powerd: charging stopped ({reason:?}{}) at {} mA, zero={r:?}; restoring the watchdog once both gauges are quiet",
            if self.lock { ", repeated: closed until the cable is reconnected" } else { "" },
            self.current_ma()
        ));
        self.unwind = Unwind::new();
        self.phase = Phase::Stopping;
        self.good = None;
        self.bad = 0;
    }

    pub fn poll(&mut self) {
        let start = self.env.now_ms();
        if start < self.next {
            return;
        }
        self.next = start + if self.phase == Phase::Closed { CLOSED_POLL_MS } else { POLL_MS };
        let s = Sample::take(&mut Raw(&mut self.pmic)).map(|raw| Summary::decode(&raw));
        let p = match self.phase {
            Phase::Idle | Phase::Charging => self.admitted(),
            _ => self.sample(),
        };
        let now = self.env.now_ms();
        let (s, p) = match (s, p) {
            (Ok(s), Ok(p)) => (s, p),
            (s, _) => {
                // An unreachable or unready gauge (or PMIC read) is a bad sample like any other.
                if self.phase == Phase::Charging {
                    if let Ok(s) = &s
                        && !normal::plugged(s)
                    {
                        self.stop(now, Refusal::Source);
                        return;
                    }
                    self.bad_sample(now, Refusal::Stale);
                } else {
                    self.good = None;
                }
                return;
            }
        };
        let pmic_ma = -(s.gauge.microamps() / 1000);
        match self.phase {
            Phase::Unwinding => self.unwinding(start, now, p, &s),
            Phase::Closed => self.closed(&s, p, pmic_ma),
            Phase::Stopping => match self.unwind.step(&mut self.pmic, p, start, now) {
                Ok(true) => {
                    self.put_back_icl();
                    let after = self.capacity();
                    self.env.log(format_args!(
                        "powerd: charging off, watchdog restored; stored {:?}->{after:?} mAh",
                        self.started_mah
                    ));
                    self.phase = if self.lock { Phase::Closed } else { Phase::Idle };
                    self.cool_until = now + REST_MS;
                }
                Ok(false) => {}
                Err(e) => {
                    if now - self.logged >= 5000 {
                        self.logged = now;
                        self.env.log(format_args!("powerd: charge stop not yet verified: {e:?}"));
                    }
                }
            },
            Phase::Idle => self.idle(now, p, pmic_ma, &s),
            Phase::Charging => self.charging(now, p, pmic_ma, &s),
        }
    }

    fn bad_sample(&mut self, now: u64, reason: Refusal) {
        self.bad += 1;
        self.stats.bad += 1;
        self.last_bad = Some(reason);
        if self.bad >= normal::BAD_SAMPLES {
            self.stop(now, reason);
        }
    }

    fn unwinding(&mut self, start: u64, now: u64, p: External, s: &Summary) {
        // An earlier run that died with the input suspended (clearing a bite) left it so: resume it.
        if s.charger.cmd_il & 1 != 0 {
            let r = normal::input_suspend(&mut self.pmic, false);
            self.env.log(format_args!("powerd: resumed the USB input an earlier run left suspended: {r:?}"));
        }
        if fajita_charger::unwind::clean(s) {
            self.env.log(format_args!("powerd: charge owner starts from the inherited charger state"));
            self.phase = Phase::Idle;
            return;
        }
        if now - self.logged >= 5000 {
            self.logged = now;
            let c = s.charger;
            self.env.log(format_args!(
                "powerd: unwinding an earlier run's charge: FCC/post={}/{} WD={:02x}/{:02x} TI/PMIC={}/{} mA",
                c.fcc_raw, c.status[4], c.wd_cfg, c.wd_timeouts, p.ma, -(s.gauge.microamps() / 1000)
            ));
        }
        match self.unwind.step(&mut self.pmic, p, start, now) {
            Ok(true) => {
                self.env.log(format_args!("powerd: earlier charge unwound; watchdog restored"));
                self.phase = Phase::Idle;
                self.cool_until = now + REST_MS;
            }
            Ok(false) => {}
            Err(e) => {
                self.env.log(format_args!("powerd: charge unwind refused {e:?}; owner closed"));
                self.lock = true;
                self.phase = Phase::Closed;
            }
        }
    }

    /// A charger a watchdog bite left disabled (an earlier run or boot reset with it armed): try
    /// normal::watchdog_reset, then one input suspend and resume, before asking for a reconnect.
    /// True while a try is in progress (nothing else runs meanwhile).
    fn recover_bite(&mut self, now: u64, p: External, s: &Summary) -> bool {
        // The input is never left suspended, whatever else is true now.
        if let Recover::Suspended(at) = self.recover {
            if now - at < normal::SUSPEND_MS {
                return true;
            }
            let r = normal::input_suspend(&mut self.pmic, false);
            self.env.log(format_args!("powerd: USB input resumed: {r:?}"));
            self.recover = if r.is_ok() { Recover::Resumed(now) } else { Recover::Failed };
            return true;
        }
        if !normal::plugged(s) {
            self.recover = Recover::Ready;
            return false;
        }
        if !normal::bitten(s) {
            let how = match self.recover {
                Recover::Reset(_) => Some("the watchdog reset"),
                Recover::Resumed(_) => Some("an input suspend and resume"),
                _ => None,
            };
            if let Some(how) = how {
                self.env.log(format_args!("powerd: the bitten charger is enabled again after {how}; no reconnect needed"));
                self.recover = Recover::Ready;
            }
            return false;
        }
        let c = s.charger;
        let ours_clean = fajita_charger::unwind::clean(s) && c.cmd_il == 0;
        match self.recover {
            Recover::Ready if ours_clean => {
                self.env.log(format_args!(
                    "powerd: the charger is disabled by a watchdog bite (an earlier run or boot reset with it armed); trying the watchdog reset"
                ));
                let r = normal::watchdog_reset(&mut self.pmic);
                self.recover = if r.is_ok() { Recover::Reset(now) } else { Recover::Failed };
                true
            }
            Recover::Reset(at) if now - at < normal::SETTLE_AFTER_TRY_MS => true,
            Recover::Reset(_) if ours_clean && p.mv >= normal::SUSPEND_MIN_MV => {
                self.env.log(format_args!("powerd: still disabled; suspending the USB input for {} ms", normal::SUSPEND_MS));
                let r = normal::input_suspend(&mut self.pmic, true);
                self.recover = if r.is_ok() { Recover::Suspended(now) } else { Recover::Failed };
                if r.is_err() {
                    let _ = normal::input_suspend(&mut self.pmic, false);
                }
                true
            }
            Recover::Resumed(at) if now - at < normal::SETTLE_AFTER_TRY_MS => true,
            Recover::Reset(_) | Recover::Resumed(_) => {
                self.recover = Recover::Failed;
                self.env.log(format_args!(
                    "powerd: the charger stays disabled after the watchdog reset and an input suspend and resume; charging needs the cable unplugged and plugged in"
                ));
                false
            }
            _ => false,
        }
    }

    fn closed(&mut self, s: &Summary, p: External, pmic_ma: i32) {
        let c = s.charger;
        if !normal::plugged(s) {
            self.saw_unplug = true;
        }
        let quiet = (-80..=10).contains(&p.ma) && (-80..=10).contains(&pmic_ma);
        if self.saw_unplug && normal::plugged(s) && quiet && fajita_charger::unwind::clean(s) && c.wd_cfg == 0 {
            self.env.log(format_args!("powerd: charge owner reopened after a cable reconnect"));
            self.phase = Phase::Idle;
            self.lock = false;
            self.saw_unplug = false;
            self.faults = [None; MAX_FAULTS];
            self.good = None;
        }
    }

    fn idle(&mut self, now: u64, p: External, pmic_ma: i32, s: &Summary) {
        // Not ours: a charge this run didn't start. Take it back first.
        if !fajita_charger::unwind::clean(s) {
            self.unwind = Unwind::new();
            self.phase = Phase::Unwinding;
            return;
        }
        let avg = self.average(pmic_ma);
        let guard = normal::check(s, p, avg, 0, false);
        if now - self.logged >= 10_000 {
            self.logged = now;
            let c = s.charger;
            self.env.log(format_args!(
                "powerd: charge baseline {guard:?} plugged={} good-ms={} TI={}/{}/{}/{}% PMIC={}/{}/{}% state={} ICL={}/{}",
                normal::plugged(s),
                self.good.map_or(0, |t| now - t),
                p.mv, p.decic, p.ma, p.percent,
                s.gauge.microvolts() / 1000, pmic_ma, s.gauge.percent(),
                c.state().name(), c.icl_now_ma(), c.icl_cfg_ma()
            ));
        }
        if self.recover_bite(now, p, s) {
            self.good = None;
            return;
        }
        if now < self.cool_until || guard.is_err() {
            self.good = None;
            return;
        }
        if now - *self.good.get_or_insert(now) < SETTLE_MS {
            return;
        }
        let Some(fcc) = normal::fcc_for(p.decic) else { return };
        self.icl_before = normal::icl_for(s).map(|_| s.charger.icl_cfg_raw);
        match normal::start(&mut self.pmic, s, fcc) {
            Ok(()) => {
                self.started_mah = self.capacity();
                self.phase = Phase::Charging;
                self.fcc = fcc;
                self.bad = 0;
                self.stats = Stats::default();
                self.reported = now;
                self.full = false;
                self.env.log(format_args!(
                    "powerd: charging started at {} mA, input limit {:?} mA ({:?}, {:?}): TI {} mV {} deciC {}%, stored {:?} mAh",
                    self.current_ma(),
                    normal::icl_for(s).map(|r| u32::from(r) * normal::STEP_MA),
                    s.charger.advertised(), s.charger.source(),
                    p.mv, p.decic, p.percent, self.started_mah
                ));
            }
            Err(e) => {
                self.env.log(format_args!("powerd: charge start refused {e:?}"));
                self.stop(now, e);
            }
        }
    }

    fn charging(&mut self, now: u64, p: External, pmic_ma: i32, s: &Summary) {
        let c = s.charger;
        if !normal::plugged(s) {
            self.stop(now, Refusal::Source);
            return;
        }
        let avg = self.average(pmic_ma);
        let mut verdict = normal::check(s, p, avg, self.fcc, true);
        // The charger disabled by the watchdog's bite: a pet was missed.
        if verdict.is_ok() && c.state() == State::NotCharging {
            verdict = Err(Refusal::Cutoff);
        }
        self.report(now, s);
        if let Err(e) = verdict {
            if self.bad == 0 && now - self.bad_logged >= 10_000 {
                self.bad_logged = now;
                self.env.log(format_args!(
                    "powerd: charge sample refused {e:?}: TI {}/{}/{} PMIC {}/{} (avg {avg}) mA FCC/post={}/{} WD={:02x}/{:02x} state={}",
                    p.mv, p.decic, p.ma, s.gauge.microvolts() / 1000, pmic_ma, c.fcc_raw, c.status[4], c.wd_cfg,
                    c.wd_timeouts, c.state().name()
                ));
            }
            self.bad_sample(now, e);
            return;
        }
        self.bad = 0;
        self.stats.add(p, pmic_ma, c.input_limited());
        if normal::barked(s)
            && let Err(e) = normal::pet(&mut self.pmic)
        {
            self.env.log(format_args!("powerd: watchdog pet failed {e:?}"));
            self.stop(now, e);
            return;
        }
        match (c.state(), self.full) {
            (State::Full, false) => {
                self.full = true;
                let mah = self.capacity();
                self.env.log(format_args!("powerd: charge terminated (full): TI {} mV {}%, stored {mah:?} mAh", p.mv, p.percent));
            }
            (State::Charging, true) => {
                self.full = false;
                self.env.log(format_args!("powerd: recharging: TI {} mV {}%", p.mv, p.percent));
            }
            _ => {}
        }
        // A temperature region change: the OEM's current for the new region.
        if let Some(want) = normal::fcc_for(p.decic)
            && want != self.fcc
        {
            match normal::set(&mut self.pmic, want) {
                Ok(()) => {
                    self.fcc = want;
                    self.env.log(format_args!("powerd: charge current {} mA for {} deciC", self.current_ma(), p.decic));
                }
                Err(e) => self.stop(now, e),
            }
        }
    }

    /// Every `REPORT_MS` (or at once with `u64::MAX`): the period's measurements at this step.
    fn report(&mut self, now: u64, s: &Summary) {
        if now != u64::MAX && now - self.reported < REPORT_MS || self.stats.samples == 0 && self.stats.bad == 0 {
            return;
        }
        let t = self.stats;
        let mah = self.capacity();
        let c = s.charger;
        let ti_percent = self.env.gauge(SAMPLE).map_or(0, |v| pack(v).percent);
        self.env.log(format_args!(
            "powerd: charging {} mA: TI {}/{}/{} mA PMIC {}/{}/{} mA (min/mean/max), TI {}-{} mV {}-{} deciC, \
             {}% PMIC {}%, stored {mah:?} mAh, state={} input {}/{} mA aicl={:02x} limited {}/{} bad {} last {:?}",
            self.current_ma(),
            t.ti.0, t.mean(t.ti.2), t.ti.1, t.pmic.0, t.mean(t.pmic.2), t.pmic.1,
            t.mv.0, t.mv.1, t.decic.0, t.decic.1,
            ti_percent, s.gauge.percent(),
            c.state().name(), c.icl_now_ma(), c.icl_cfg_ma(), c.aicl_status, t.limited, t.samples, t.bad, self.last_bad
        ));
        self.stats = Stats::default();
        self.last_bad = None;
        if now != u64::MAX {
            self.reported = now;
        }
    }
}

struct Raw<'a, A>(&'a mut A);
impl<A: Access> pmi8998_battery::Reader for Raw<'_, A> {
    type Error = ();
    fn read(&mut self, address: u16, out: &mut [u8]) -> Result<(), ()> {
        self.0.read(address, out)
    }
}

/// spmid's battery window as the charger's `Access`: reads in the battery's grant, and the four
/// writes spmid admits. Every call has its own deadline.
#[cfg(feature = "native")]
pub struct Battery(pub qcom_pmic::Control);
#[cfg(feature = "native")]
impl Access for Battery {
    fn read(&mut self, address: u16, out: &mut [u8]) -> Result<(), ()> {
        if !(1..=8).contains(&out.len()) {
            return Err(());
        }
        let read = pmi8998_battery::Read { address, bytes: out.len() as u8 };
        pmi8998_battery::grant_for(read).ok_or(())?;
        let flat = (pmi8998_battery::SLAVE as u64) << 16 | address as u64;
        let v = self.0.call(dross_rt::abi::pmic::READ, flat, out.len() as u64).map_err(|_| ())?;
        out.copy_from_slice(&v.to_le_bytes()[..out.len()]);
        Ok(())
    }
    fn write(&mut self, address: u16, data: &[u8]) -> Result<(), ()> {
        let [value] = data else { return Err(()) };
        let flat = 1u64 << 32 | (pmi8998_battery::SLAVE as u64) << 16 | address as u64;
        self.0.call(dross_rt::abi::pmic::WRITE, flat, u64::from(*value)).map(|_| ()).map_err(|_| ())
    }
}

/// The running system: qcom-gauged's channel, the monotonic clock and the kernel log.
#[cfg(feature = "native")]
pub struct System(pub qcom_pmic::Control);
#[cfg(feature = "native")]
impl Env for System {
    fn gauge(&mut self, op: u64) -> Result<u64, Error> {
        self.0.call_until(op, 0, 0, dross_rt::sys::after_ms(500))
    }
    fn now_ms(&self) -> u64 {
        dross_rt::sys::clock() / 1_000_000
    }
    fn sleep_ms(&mut self, ms: u64) {
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(ms));
    }
    fn log(&mut self, line: fmt::Arguments) {
        dross_rt::println!("{line}");
    }
}

/// The 6T's owner when its image hands powerd both the battery window and the gauge.
#[cfg(feature = "native")]
pub fn from_boot(b: &dross_rt::bootstrap::Bootstrap) -> Option<Owner<Battery, System>> {
    let battery = Battery(qcom_pmic::Control(b.handle("spmi-battery")?));
    let gauge = System(qcom_pmic::Control(b.handle("pack-gauge")?));
    Some(Owner::new(battery, gauge))
}

#[cfg(test)]
mod tests;
