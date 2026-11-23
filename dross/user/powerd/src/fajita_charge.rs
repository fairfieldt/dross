// SPDX-License-Identifier: GPL-2.0-or-later
//! The OnePlus 6T's native charge owner: bounded low-pack charge windows (driver/fajita-charger's
//! managed `Hold`) over two user-space services, spmid's battery window and qcom-gauged's TI pack
//! gauge. Nothing here is a general charger interface: spmid admits only FCC 0x1061 (at most
//! 75 mA), the watchdog 0x1651/0x1653 at the inherited or the owner's values and the 0x1643 pet,
//! and reads every set value back. The policy (when to open, step, rest, stop) is the Hold's; the
//! independent stop is the PMIC's own watchdog, armed for every window and still running if this
//! process dies (no check-in, then the bite disables charging). No shell or settings control, no
//! user-set current, no force-enable, no USB input limit, float voltage or JEITA change.
//!
//! What this file adds to the Hold, as the kernel profile on phone/6t-cellular did: each opening
//! and each step needs a ready, sealed gauge (STATUS) whose Temperature is the chip's own reading
//! (THERMOMETRY: TEMPS clear, internal and used within 0.3 K) and a fresh SAMPLE. A single failed
//! gauge read or check skips one step (the Hold's own freshness bound still applies); two in a row
//! end the window in the ordinary way. A window that ends ordinarily (time, input limit, no
//! inflow, a stale or bad sample) rests and may open again. A protection end (one current sample
//! out of range, a charger protection field) also rests, and the next window again needs the whole
//! clean baseline; the third in a row without a full window between closes the owner. Any other
//! classified fault (identity, owner, uncertain stop) closes it at once. Closed lasts until the
//! cable is unplugged and plugged in. The installed phone/6t-cellular image locked itself out on a
//! single such sample (window 3, results/charge-2300).
//! A window an earlier run left (powerd restarted mid-window) is unwound first (`Unwind`).
#[cfg(feature = "native")]
extern crate alloc;
use core::fmt;
use dross_rt::Error;
use fajita_charger::{Access, hold::Hold, refresh::pack_ready, unwind::Unwind};
use pmi8998_battery::{
    Sample,
    decode::Summary,
    recovery::{External, Refusal, check_external_fg, managed_baseline, stable_supply},
};

/// What the owner runs on: the gauge service, the clock and the log. The PMIC is an `Access`.
pub trait Env {
    /// One gauge request (qcom_gauged::{SAMPLE, STATUS, CAPACITY, THERMOMETRY}).
    fn gauge(&mut self, op: u64) -> Result<u64, Error>;
    fn now_ms(&self) -> u64;
    fn log(&mut self, line: fmt::Arguments);
}

// qcom_gauged's ops (dross/user/qcom-gauged/src/lib.rs); the wire is the same `pmic::Request` with
// a reply channel that qcom_pmic::Control speaks, so powerd needs no dependency on the I2C crates.
const SAMPLE: u64 = 1;
const STATUS: u64 = 2;
const CAPACITY: u64 = 3;
const THERMOMETRY: u64 = 4;

/// Poll period with a window open or being decided; while closed, slower.
const POLL_MS: u64 = 400;
const CLOSED_POLL_MS: u64 = 2000;
/// A window is ended by the owner before the Hold's own five-minute limit.
const WINDOW_MS: u64 = 290_000;
/// Clean baseline the owner wants before opening a window, and the rest after one.
const SETTLE_MS: u64 = 21_000;
const REST_MS: u64 = 31_000;
/// Protection-ended windows in a row that close the owner until a cable reconnect.
const MAX_PROTECTION_STOPS: u8 = 3;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    /// An earlier run's window is being taken back to the inherited state.
    Unwinding,
    Idle,
    Active,
    Stopping,
    /// After a fault: nothing until the cable is unplugged and plugged in again.
    Closed,
}

enum Op {
    Begin,
    Step,
    Backoff,
    Zero,
    Restore,
}

/// Why an op didn't run or ended the window.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stop {
    /// The gauge wasn't ready or a read failed: skip this step.
    Miss,
    /// An ordinary end: rest, then a new window may open.
    Ordinary(Refusal),
    /// A classified fault: close until the cable is reconnected.
    Fault(Refusal),
}

pub struct Owner<A: Access, E: Env> {
    pmic: A,
    env: E,
    hold: Hold,
    unwind: Unwind,
    phase: Phase,
    next: u64,
    good: Option<u64>,
    started: u64,
    quiet: Option<u64>,
    cool_until: u64,
    stop_time: u64,
    lock: bool,
    logged: u64,
    last_need: u64,
    remaining: Option<u16>,
    saw_unplug: bool,
    misses: u8,
    /// The Hold's restore was refused (a pack outside its recovery bounds); unwind instead.
    fallback: bool,
    /// Windows ended by a protection check since the last full window. One out-of-range current
    /// sample (the PMIC gauge has read +136 mA for an instant after a zero request) rests and
    /// re-checks the whole baseline; the third in a row closes the owner.
    protection_stops: u8,
}

fn pack(v: u64) -> External {
    External { mv: v as u16, decic: (v >> 16) as i16, ma: (v >> 32) as i16, percent: (v >> 48) as u8 }
}

impl<A: Access, E: Env> Owner<A, E> {
    pub fn new(pmic: A, env: E) -> Self {
        Self {
            pmic,
            env,
            hold: Hold::managed(),
            unwind: Unwind::new(),
            phase: Phase::Unwinding,
            next: 0,
            good: None,
            started: 0,
            quiet: None,
            cool_until: 0,
            stop_time: 0,
            lock: false,
            logged: 0,
            last_need: 99,
            remaining: None,
            saw_unplug: false,
            misses: 0,
            fallback: false,
            protection_stops: 0,
        }
    }
    pub fn phase(&self) -> Phase {
        self.phase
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
    /// The checks a window opening or step needs from the gauge, then a fresh sample.
    fn admitted(&mut self) -> Result<External, Error> {
        let status = self.env.gauge(STATUS)?;
        if !pack_ready(status as u32) {
            return Err(Error::ShouldWait);
        }
        // SLUUAS7B 2.2, 4.2, 4.14: Temperature can be host-written; this Fajita reports TEMPS=0
        // and matching on-chip readings (results/cell-2250/thermal-93-live.log).
        let t = self.env.gauge(THERMOMETRY)?;
        let (internal, used) = ((t >> 16) as u16, (t >> 32) as u16);
        if t & 1 != 0 || internal.abs_diff(used) > 3 {
            return Err(Error::ShouldWait);
        }
        self.sample()
    }
    fn capacity(&mut self) -> Option<u16> {
        self.env.gauge(CAPACITY).ok().map(|v| v as u16)
    }

    fn op(&mut self, op: Op, t: u64) -> Result<u64, Stop> {
        let p = match op {
            Op::Zero => External { mv: 0, decic: 0, ma: 0, percent: 0 },
            Op::Restore => self.sample().map_err(|_| Stop::Miss)?,
            Op::Begin | Op::Step | Op::Backoff => self.admitted().map_err(|_| Stop::Miss)?,
        };
        let env = &self.env;
        let ms = || env.now_ms();
        let r = match op {
            Op::Begin => self.hold.begin(&mut self.pmic, p, t, ms),
            Op::Zero => self.hold.clear(&mut self.pmic),
            Op::Restore => self.hold.restore(&mut self.pmic, p, t, ms),
            Op::Step => self.hold.step(&mut self.pmic, p, t, ms, false),
            Op::Backoff => self.hold.step(&mut self.pmic, p, t, ms, true),
        };
        if r.is_err() {
            self.hold.abort();
        }
        r.map_err(|reason| match reason {
            Refusal::InputLimit
            | Refusal::Stale
            | Refusal::Readback
            | Refusal::NoInflow
            | Refusal::Cutoff
            | Refusal::Time
            | Refusal::Source
            | Refusal::Pack
            | Refusal::Voltage
            | Refusal::Temperature => Stop::Ordinary(reason),
            _ => Stop::Fault(reason),
        })
    }

    /// Whether a window end closes the owner. Protection ends rest and re-check until the third.
    fn closes(&mut self, stop: Stop) -> bool {
        match stop {
            Stop::Fault(Refusal::Protection) => {
                self.protection_stops = self.protection_stops.saturating_add(1);
                self.protection_stops >= MAX_PROTECTION_STOPS
            }
            Stop::Fault(_) => true,
            Stop::Miss | Stop::Ordinary(_) => false,
        }
    }

    fn stop(&mut self, now: u64, lock: bool) {
        self.lock |= lock;
        self.good = None;
        self.quiet = None;
        self.misses = 0;
        self.fallback = false;
        self.unwind = Unwind::new();
        self.phase = Phase::Stopping;
        self.stop_time = now;
        let r = self.op(Op::Zero, now);
        self.env.log(format_args!("powerd: native charge stop {r:?}; checking both gauges before restoring watchdog"));
    }

    /// Before a planned exit (init's stop): take a running window to zero. The watchdog stays
    /// armed; the next run unwinds it once both gauges are quiet.
    pub fn quiesce(&mut self) {
        if matches!(self.phase, Phase::Active | Phase::Stopping) {
            let t = self.env.now_ms();
            let _ = self.op(Op::Zero, t);
        }
    }

    pub fn poll(&mut self) {
        let start = self.env.now_ms();
        if start < self.next {
            return;
        }
        self.next = start + if self.phase == Phase::Closed { CLOSED_POLL_MS } else { POLL_MS };
        let s = Sample::take(&mut Raw(&mut self.pmic)).map(|raw| Summary::decode(&raw));
        let pack = self.sample();
        let (Ok(s), Ok(p)) = (s, pack) else {
            self.good = None;
            self.quiet = None;
            if self.phase == Phase::Active {
                self.misses += 1;
                if self.misses >= 2 {
                    self.env.log(format_args!("powerd: native charge lost its readings; ending the window"));
                    self.stop(start, false);
                }
            }
            return;
        };
        let now = self.env.now_ms();
        let c = s.charger;
        let ma = -(s.gauge.microamps() / 1000);
        let clean = c.fcc_raw == 0 && c.status[4] == 0 && (-80..=10).contains(&p.ma) && (-80..=10).contains(&ma);
        match self.phase {
            Phase::Unwinding => self.unwinding(start, now, p, &s),
            Phase::Closed => {
                if !c.usb_present() && !c.attached() {
                    self.saw_unplug = true;
                }
                if self.saw_unplug && c.attached() && clean && c.wd_cfg == 0 && c.wd_timeouts == 0xf {
                    self.env.log(format_args!("powerd: native charge reopened after a cable reconnect"));
                    self.phase = Phase::Idle;
                    self.lock = false;
                    self.saw_unplug = false;
                    self.good = None;
                }
            }
            Phase::Stopping => self.stopping(start, now, p, ma, clean, &s),
            Phase::Idle => self.idle(start, now, p, ma, clean, &s),
            Phase::Active => self.active(start, now, p, ma, &s),
        }
    }

    fn unwinding(&mut self, start: u64, now: u64, p: External, s: &Summary) {
        if fajita_charger::unwind::clean(s) {
            self.env.log(format_args!("powerd: native charge owner starts from the inherited charger state"));
            self.phase = Phase::Idle;
            return;
        }
        if now - self.logged >= 5000 {
            self.logged = now;
            let c = s.charger;
            self.env.log(format_args!(
                "powerd: unwinding an earlier run's charge window: FCC/post={}/{} WD={:02x}/{:02x} TI/PMIC={}/{} mA",
                c.fcc_raw, c.status[4], c.wd_cfg, c.wd_timeouts, p.ma, -(s.gauge.microamps() / 1000)
            ));
        }
        match self.unwind.step(&mut self.pmic, p, start, now) {
            Ok(true) => {
                self.env.log(format_args!("powerd: earlier charge window unwound; watchdog restored"));
                self.phase = if self.lock { Phase::Closed } else { Phase::Idle };
                self.cool_until = now + REST_MS;
            }
            Ok(false) => {}
            Err(e) => {
                self.env.log(format_args!("powerd: charge window unwind refused {e:?}; owner closed"));
                self.lock = true;
                self.phase = Phase::Closed;
            }
        }
    }

    fn stopping(&mut self, start: u64, now: u64, p: External, ma: i32, clean: bool, s: &Summary) {
        let c = s.charger;
        if p.ma > 95 || ma > 95 || (c.fcc_raw == 0 && c.status[4] > 3) {
            self.lock = true;
        }
        if self.fallback {
            match self.unwind.step(&mut self.pmic, p, start, now) {
                Ok(true) => self.stopped(now, p, ma),
                Ok(false) => {}
                Err(e) => {
                    self.env.log(format_args!("powerd: charge stop unwind refused {e:?}"));
                    self.fallback = false;
                }
            }
            return;
        }
        // A post-command status byte is not a measured current. Neither FCC zero nor one zero gauge is enough.
        if clean && now - start <= 1000 {
            if now - *self.quiet.get_or_insert(now) >= 2500 {
                match self.op(Op::Restore, now) {
                    Ok(_) => self.stopped(now, p, ma),
                    Err(Stop::Miss) => {}
                    Err(e) => {
                        // The Hold restores only inside its recovery bounds; a pack that left them
                        // during the window is still taken back to the inherited state, by the
                        // same quiet-then-restore rule.
                        self.env.log(format_args!("powerd: charge restore refused {e:?}; unwinding"));
                        self.fallback = true;
                        self.unwind = Unwind::new();
                    }
                }
            }
        } else {
            self.quiet = None;
        }
        if now - self.stop_time >= 15_000 && now - self.logged >= 5000 {
            self.logged = now;
            let r = self.op(Op::Zero, now);
            self.env.log(format_args!(
                "powerd: awaiting electrical stop; zero={r:?}, FCC/post={}/{}, TI/PMIC={}/{}",
                c.fcc_raw, c.status[4], p.ma, ma
            ));
        }
    }

    fn stopped(&mut self, now: u64, p: External, ma: i32) {
        let after = self.capacity();
        self.env.log(format_args!(
            "powerd: native charge stopped at TI/PMIC {}/{} mA; stored {:?}->{after:?} mAh; watchdog restored",
            p.ma, ma, self.remaining
        ));
        self.phase = if self.lock { Phase::Closed } else { Phase::Idle };
        self.cool_until = now + REST_MS;
        self.quiet = None;
        self.good = None;
        self.fallback = false;
    }

    fn idle(&mut self, start: u64, now: u64, p: External, ma: i32, clean: bool, s: &Summary) {
        let c = s.charger;
        // Not ours: a window this run didn't open. Take it back first.
        if c.wd_cfg != 0 || c.wd_timeouts != 0xf || c.fcc_raw != 0 {
            self.unwind = Unwind::new();
            self.phase = Phase::Unwinding;
            return;
        }
        let guard = managed_baseline(s, p, start, now);
        if now - self.logged >= 10_000 {
            self.logged = now;
            self.env.log(format_args!(
                "powerd: native charge baseline {guard:?} quiet={clean} good-ms={} TI={}/{}/{} PMIC={}/{}/{} CC/USB-RT/AICL={:02x}/{:02x}/{:02x} FCC/post={}/{} WD={:02x}/{:02x}",
                self.good.map_or(0, |t| now - t),
                p.mv, p.decic, p.ma,
                s.gauge.microvolts() / 1000, s.gauge.decicelsius(), ma,
                c.typec_4, c.usbin_rt_sts, c.aicl_status, c.fcc_raw, c.status[4], c.wd_cfg, c.wd_timeouts
            ));
        }
        if now < self.cool_until || guard.is_err() || !clean {
            self.good = None;
            return;
        }
        if now - *self.good.get_or_insert(now) < SETTLE_MS {
            return;
        }
        self.remaining = self.capacity();
        if self.remaining.is_none() {
            self.good = None;
            return;
        }
        let t = self.env.now_ms();
        match self.op(Op::Begin, t) {
            Ok(_) => {
                self.phase = Phase::Active;
                self.started = now;
                self.logged = now;
                self.last_need = 99;
                self.misses = 0;
                self.env.log(format_args!(
                    "powerd: native charge started on {:?}: {} mV, TI {} deciC, stored {:?} mAh",
                    c.source(), p.mv, p.decic, self.remaining
                ));
            }
            Err(Stop::Miss) => self.good = None,
            Err(e) => {
                self.env.log(format_args!("powerd: native charge start refused {e:?}"));
                let lock = self.closes(e);
                self.stop(now, lock);
            }
        }
    }

    fn active(&mut self, start: u64, now: u64, p: External, ma: i32, s: &Summary) {
        let c = s.charger;
        if now - self.started >= WINDOW_MS {
            self.protection_stops = 0;
            self.stop(now, false);
            return;
        }
        let command = match check_external_fg(s, p, start, now) {
            Ok(()) => Op::Step,
            // A 500 mA port defending its ceiling is normal; R11 only logs it. Keep the fixed
            // request and let the hardware regulator decide what the battery gets.
            Err(Refusal::InputLimit) if stable_supply(&c) => Op::Step,
            Err(Refusal::InputLimit) => Op::Backoff,
            Err(e) => {
                self.env.log(format_args!("powerd: charge admission ended: {e:?}"));
                let stop = match e {
                    Refusal::Source | Refusal::Pack | Refusal::Voltage | Refusal::Temperature | Refusal::Stale => {
                        Stop::Ordinary(e)
                    }
                    _ => Stop::Fault(e),
                };
                let lock = self.closes(stop);
                self.stop(now, lock);
                return;
            }
        };
        let t = self.env.now_ms();
        match self.op(command, t) {
            Ok(code) => {
                self.misses = 0;
                if code != self.last_need || now - self.logged >= 10_000 {
                    self.logged = now;
                    self.last_need = code;
                    let rem = self.capacity();
                    self.env.log(format_args!(
                        "powerd: native charge step {code} FCC/post={}/{} USB limit={}/{} regulated={} TI/PMIC={}/{} mA stored={rem:?} mAh",
                        c.fcc_raw, c.status[4], c.icl_now_ma(), c.icl_cfg_ma(), c.input_limited(), p.ma, ma
                    ));
                }
            }
            Err(Stop::Miss) => {
                self.misses += 1;
                if self.misses >= 2 {
                    self.env.log(format_args!("powerd: pack gauge not ready twice; ending the window"));
                    self.stop(now, false);
                }
            }
            Err(e) => {
                // This poll's readings: the step read its own, a moment later, but these name the field.
                self.env.log(format_args!(
                    "powerd: native charge guard ended the window: {e:?} (poll: FCC/post={}/{} WD={:02x}/{:02x}/{:02x} TI/PMIC={}/{} mA {}/{} mV)",
                    c.fcc_raw, c.status[4], c.wd_cfg, c.wd_timeouts, c.wdog_status, p.ma, ma, p.mv,
                    s.gauge.microvolts() / 1000
                ));
                let lock = self.closes(e);
                self.stop(now, lock);
            }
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
    fn log(&mut self, line: fmt::Arguments) {
        dross_rt::println!("{line}");
    }
}

/// The 6T's owner when its image hands powerd both the battery window and the gauge.
#[cfg(feature = "native")]
pub fn from_boot(b: &dross_rt::bootstrap::Bootstrap) -> Option<Owner<Battery, System>> {
    let battery = Battery(qcom_pmic::Control(b.handle("spmi-battery")?));
    // Which protection field refused a window (fajita_charger::diag!), in the log.
    fajita_charger::diag_sink::SINK.set(|line| dross_rt::println!("powerd: {line}"));
    let gauge = System(qcom_pmic::Control(b.handle("pack-gauge")?));
    Some(Owner::new(battery, gauge))
}

#[cfg(test)]
mod tests;
