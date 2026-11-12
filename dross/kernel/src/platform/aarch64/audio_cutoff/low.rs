// SPDX-License-Identifier: GPL-2.0-or-later
//! Repeated, fixed-delay, already-low timing checks. No high/codec authority,
//! caller-selected duration or constructor for QualifiedLimits exists here.
use super::{
    admission::EpochControl,
    core::{Actuator, Epoch, Error},
    gate::Entry,
};
use dross_abi::audio_cutoff::{self as abi, Snapshot};
#[derive(Clone, Copy, Debug, Default)]
pub struct LowWrite {
    pub started_ns: u64,
    pub completed_ns: u64,
    pub pin_before: u32,
    pub pin_after: u32,
    pub power_before: u32,
    pub power_after: u32,
}
pub trait LowActuator: Actuator {
    /// Always perform the DATA=0 store, including when already low. Record the
    /// exact checked words and time around store/fence/readback. Never writes 1.
    fn force_low(&mut self) -> Result<LowWrite, Error>;
    fn counts(&self) -> (u64, u64);
}
pub struct Low {
    owner: u64,
    epoch: u64,
    phase: u64,
    deadline: Option<u64>,
    last_ns: u64,
    snapshot: Snapshot,
}
impl Low {
    pub const fn new() -> Self {
        Self {
            owner: 0,
            epoch: 0,
            phase: 0,
            deadline: None,
            last_ns: 0,
            snapshot: Snapshot {
                version: abi::VERSION,
                scope: 0,
                epoch: 0,
                phase: 0,
                error: 0,
                armed_deadline_ns: 0,
                last_deadline_ns: 0,
                generation: 0,
                armed_ns: 0,
                irq_entry_ns: 0,
                irq_lock_ns: 0,
                low_started_ns: 0,
                low_completed_ns: 0,
                pin_before: 0,
                pin_after: 0,
                power_before: 0,
                power_after: 0,
                low_writes: 0,
                high_writes: 0,
                max_gate_wait_ns: 0,
                max_gate_hold_ns: 0,
                last_gate_wait_ns: 0,
                last_gate_hold_ns: 0,
                last_gate_cpu: 0,
                last_gate_daif: 0,
                closes: 0,
                flags: 0,
                claim_count: 0,
                reserved: [0; 4],
            },
        }
    }
    fn now(&mut self, io: &mut impl Actuator) -> Result<u64, Error> {
        let n = io.now_ns();
        if n < self.last_ns {
            return Err(Error::Clock);
        }
        self.last_ns = n;
        Ok(n)
    }
    pub fn arm(&mut self, epoch: Epoch, io: &mut impl LowActuator) -> Result<u64, Error> {
        if !io.home_cpu() {
            return Err(Error::Owner);
        }
        if epoch.raw() != self.epoch {
            return Err(Error::Epoch);
        }
        if !matches!(self.phase, 1 | 3) {
            return Err(Error::Closed);
        }
        if self.snapshot.generation >= abi::MAX_LOW_CHECKS {
            return Err(Error::Exhausted);
        }
        // A check never raises or adopts an already-high line. A failed arm is
        // permanently closed; do not retry an uncertain comparator/IO sequence.
        let work = (|| {
            if io.read_latch()? {
                return Err(Error::Hardware);
            }
            let now = self.now(io)?;
            let deadline = now.checked_add(abi::LOW_CHECK_NS).ok_or(Error::Bounds)?;
            self.deadline = Some(deadline);
            self.phase = 2;
            self.snapshot.last_deadline_ns = deadline;
            io.arm_by(deadline)?;
            if io.read_latch()? {
                return Err(Error::Hardware);
            }
            let done = self.now(io)?;
            if done >= deadline {
                return Err(Error::Expired);
            }
            self.snapshot.armed_ns = done;
            self.snapshot.generation += 1;
            self.snapshot.irq_entry_ns = 0;
            self.snapshot.irq_lock_ns = 0;
            self.snapshot.low_started_ns = 0;
            self.snapshot.low_completed_ns = 0;
            self.snapshot.pin_before = 0;
            self.snapshot.pin_after = 0;
            self.snapshot.power_before = 0;
            self.snapshot.power_after = 0;
            Ok(deadline)
        })();
        if let Err(error) = work {
            self.fail(error, io);
        }
        work
    }
    fn record(&mut self, w: LowWrite) {
        self.snapshot.low_started_ns = w.started_ns;
        self.snapshot.low_completed_ns = w.completed_ns;
        self.snapshot.pin_before = w.pin_before as u64;
        self.snapshot.pin_after = w.pin_after as u64;
        self.snapshot.power_before = w.power_before as u64;
        self.snapshot.power_after = w.power_after as u64;
    }
    fn fail(&mut self, error: Error, io: &mut impl LowActuator) {
        self.phase = 5;
        self.deadline = None;
        self.snapshot.error = error_code(error);
        // One bounded low attempt, no compensating high and no automatic retry.
        if let Ok(w) = io.force_low() {
            self.record(w)
        }
    }
    pub fn timer(
        &mut self,
        io: &mut impl LowActuator,
        entry: Entry,
        irq_entry_ns: u64,
    ) -> Result<(), Error> {
        let Some(deadline) = self.deadline else {
            return Ok(());
        };
        let now = match self.now(io) {
            Ok(n) => n,
            Err(e) => {
                self.fail(e, io);
                return Err(e);
            }
        };
        if now < deadline {
            if let Err(error) = io.arm_by(deadline) {
                self.fail(error, io);
                return Err(error);
            }
            return Ok(());
        }
        // Close first under the Gate. Any queued LOW_CHECK cannot overtake expiry.
        self.phase = 3;
        self.deadline = None;
        self.snapshot.irq_entry_ns = irq_entry_ns;
        self.snapshot.irq_lock_ns = entry.acquired_ns;
        match io.force_low() {
            Ok(w) => {
                self.record(w);
                if w.started_ns < now || w.completed_ns < w.started_ns {
                    self.phase = 5;
                    self.snapshot.error = error_code(Error::Clock);
                    return Err(Error::Clock);
                }
                self.last_ns = w.completed_ns;
                #[cfg(feature="apple-urgent-low-qualification")]
                super::urgent::completed(self.epoch, deadline, self.snapshot.generation,
                    w.started_ns, w.completed_ns, io.counts());
                Ok(())
            }
            Err(error) => {
                self.phase = 5;
                self.snapshot.error = error_code(error);
                Err(error)
            }
        }
    }
    pub fn revoke(&mut self, io: &mut impl LowActuator) -> Result<u64, Error> {
        if matches!(self.phase, 4 | 5) {
            return Err(Error::Closed);
        }
        self.phase = 4;
        self.deadline = None;
        self.snapshot.closes += 1;
        match io.force_low() {
            Ok(w) => {
                self.record(w);
                self.last_ns = w.completed_ns;
                Ok(w.completed_ns)
            }
            Err(e) => {
                self.phase = 5;
                self.snapshot.error = error_code(e);
                Err(e)
            }
        }
    }
    pub fn deadline(&self)->Option<u64>{self.deadline}
    pub fn snapshot(&self, io: &impl LowActuator) -> Snapshot {
        let mut s = self.snapshot;
        s.epoch = self.epoch;
        s.phase = self.phase;
        s.armed_deadline_ns = self.deadline.unwrap_or(0);
        (s.low_writes, s.high_writes) = io.counts();
        s
    }
}
impl<A: LowActuator> EpochControl<A> for Low {
    fn prepare_epoch(&mut self, owner: u64, io: &mut A) -> Result<Epoch, Error> {
        if self.phase != 0 || owner == 0 {
            return Err(Error::Closed);
        }
        if !io.home_cpu() {
            return Err(Error::Owner);
        }
        // No store at claim: the diagnostic is admitted only while already low.
        let checked = (|| {
            if io.read_latch()? {
                return Err(Error::Hardware);
            }
            self.now(io)?;
            self.epoch = self.epoch.checked_add(1).ok_or(Error::Exhausted)?;
            Ok(())
        })();
        if let Err(e) = checked {
            self.phase = 5;
            self.snapshot.error = error_code(e);
            return Err(e);
        }
        self.owner = owner;
        self.phase = 1;
        self.snapshot.claim_count = 1;
        Ok(Epoch::from_untrusted_raw(self.epoch))
    }
    fn owner_lost(&mut self, owner: u64, epoch: Epoch, io: &mut A) -> Result<bool, Error> {
        if owner != self.owner || epoch.raw() != self.epoch || matches!(self.phase, 4 | 5) {
            return Ok(false);
        }
        self.revoke(io).map(|_| true)
    }
}
pub fn error_code(e: Error) -> u64 {
    match e {
        Error::Unqualified => 1,
        Error::Bounds => 2,
        Error::Owner => 3,
        Error::Epoch => 4,
        Error::Closed => 5,
        Error::Clock => 6,
        Error::Expired => 7,
        Error::Replay => 8,
        Error::Feedback => 9,
        Error::Hardware => 10,
        Error::Timer => 11,
        Error::LateHigh => 12,
        Error::LateCutoff => 13,
        Error::Exhausted => 14,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    struct Io {
        now: u64,
        high: bool,
        home: bool,
        arms: std::vec::Vec<u64>,
        low: u64,
        arm_fail: bool,
        low_fail: bool,
    }
    impl Actuator for Io {
        fn now_ns(&mut self) -> u64 {
            self.now
        }
        fn home_cpu(&self) -> bool {
            self.home
        }
        fn read_latch(&mut self) -> Result<bool, Error> {
            Ok(self.high)
        }
        fn set_latch(&mut self, h: bool) -> Result<(), Error> {
            assert!(!h);
            self.high = h;
            self.low += 1;
            Ok(())
        }
        fn arm_by(&mut self, n: u64) -> Result<(), Error> {
            self.arms.push(n);
            if self.arm_fail {
                Err(Error::Timer)
            } else {
                Ok(())
            }
        }
    }
    impl LowActuator for Io {
        fn force_low(&mut self) -> Result<LowWrite, Error> {
            self.low += 1;
            self.high = false;
            if self.low_fail {
                return Err(Error::Hardware);
            }
            Ok(LowWrite {
                started_ns: self.now,
                completed_ns: self.now,
                pin_before: 0x76a02,
                pin_after: 0x76a02,
                power_before: 255,
                power_after: 255,
            })
        }
        fn counts(&self) -> (u64, u64) {
            (self.low, 0)
        }
    }
    fn setup() -> (Low, Io, Epoch) {
        let mut s = Low::new();
        let mut io = Io {
            now: 1000,
            high: false,
            home: true,
            arms: std::vec![],
            low: 0,
            arm_fail: false,
            low_fail: false,
        };
        let e = s.prepare_epoch(7, &mut io).unwrap();
        (s, io, e)
    }
    fn entry(n: u64) -> Entry {
        Entry {
            requested_ns: n,
            acquired_ns: n,
            cpu: 0,
            saved_daif: 192,
        }
    }
    #[test]
    fn fixed_probe_has_no_initial_store_and_one_same_low_expiry_store() {
        let (mut s, mut io, e) = setup();
        assert_eq!(io.low, 0);
        let d = s.arm(e, &mut io).unwrap();
        assert_eq!(d, 1000 + abi::LOW_CHECK_NS);
        assert_eq!(io.low, 0);
        io.now = d;
        s.timer(&mut io, entry(d), d).unwrap();
        let r = s.snapshot(&io);
        assert_eq!(r.phase, 3);
        assert_eq!(r.low_writes, 1);
        assert_eq!(r.high_writes, 0);
        assert_eq!(r.irq_entry_ns, d);
        assert_eq!(r.low_completed_ns, d);
        assert_eq!(r.pin_before, r.pin_after);
    }
    #[test]
    fn earlier_timer_rearms_current_deadline_then_stale_timer_cannot_write_again() {
        let (mut s, mut io, e) = setup();
        let d = s.arm(e, &mut io).unwrap();
        io.now = d - 1;
        s.timer(&mut io, entry(d - 1), d - 1).unwrap();
        assert_eq!(io.arms, [d, d]);
        assert_eq!(io.low, 0);
        io.now = d;
        s.timer(&mut io, entry(d), d).unwrap();
        io.now = d + 99;
        s.timer(&mut io, entry(d + 99), d + 99).unwrap();
        assert_eq!(io.low, 1);
    }
    #[test]
    fn pending_and_bad_epoch_probe_do_not_replace_old_deadline() {
        let (mut s, mut io, e) = setup();
        let d = s.arm(e, &mut io).unwrap();
        assert_eq!(s.arm(e, &mut io), Err(Error::Closed));
        assert_eq!(
            s.arm(Epoch::from_untrusted_raw(99), &mut io),
            Err(Error::Epoch)
        );
        assert_eq!(s.snapshot(&io).armed_deadline_ns, d);
        assert_eq!(io.arms, [d]);
    }
    #[test]
    fn successful_low_checks_are_bounded_and_never_recover_a_fault() {
        let (mut s, mut io, e) = setup();
        for n in 1..=abi::MAX_LOW_CHECKS {
            let d = s.arm(e, &mut io).unwrap();
            io.now = d;
            s.timer(&mut io, entry(d), d).unwrap();
            assert_eq!(s.snapshot(&io).generation, n)
        }
        assert_eq!(s.arm(e, &mut io), Err(Error::Exhausted));
        assert_eq!(io.low, abi::MAX_LOW_CHECKS);
        assert_eq!(s.snapshot(&io).high_writes, 0);
    }
    #[test]
    fn failed_arm_tombstones_and_one_low_attempt_without_retry() {
        let (mut s, mut io, e) = setup();
        io.arm_fail = true;
        assert_eq!(s.arm(e, &mut io), Err(Error::Timer));
        assert_eq!(io.low, 1);
        assert_eq!(s.snapshot(&io).phase, 5);
        io.arm_fail = false;
        assert_eq!(s.arm(e, &mut io), Err(Error::Closed));
        s.timer(&mut io, entry(1001), 1001).unwrap();
        assert_eq!(io.low, 1);
    }
    #[test]
    fn low_store_or_readback_failure_is_sticky_no_timer_retry() {
        let (mut s, mut io, e) = setup();
        let d = s.arm(e, &mut io).unwrap();
        io.now = d;
        io.low_fail = true;
        assert_eq!(s.timer(&mut io, entry(d), d), Err(Error::Hardware));
        assert_eq!(io.low, 1);
        io.low_fail = false;
        s.timer(&mut io, entry(d + 1), d + 1).unwrap();
        assert_eq!(s.arm(e, &mut io), Err(Error::Closed));
        assert_eq!(io.low, 1);
    }
    #[test]
    fn backward_clock_closes_current_timer_and_attempts_low_once() {
        let (mut s, mut io, e) = setup();
        s.arm(e, &mut io).unwrap();
        io.now = 999;
        assert_eq!(s.timer(&mut io, entry(999), 999), Err(Error::Clock));
        assert_eq!(s.snapshot(&io).phase, 5);
        assert_eq!(s.snapshot(&io).armed_deadline_ns, 0);
        assert_eq!(io.low, 1);
    }
    #[test]
    fn owner_loss_revokes_current_epoch_and_stale_loss_cannot_close_another() {
        let (mut s, mut io, e) = setup();
        s.arm(e, &mut io).unwrap();
        assert_eq!(s.owner_lost(8, e, &mut io), Ok(false));
        assert_eq!(
            s.owner_lost(7, Epoch::from_untrusted_raw(2), &mut io),
            Ok(false)
        );
        assert_eq!(s.owner_lost(7, e, &mut io), Ok(true));
        assert_eq!(s.owner_lost(7, e, &mut io), Ok(false));
        assert_eq!(s.arm(e, &mut io), Err(Error::Closed));
        assert_eq!(io.low, 1);
    }
    #[test]
    fn claim_requires_low_and_cpu0_without_writing() {
        for (high, home) in [(true, true), (false, false)] {
            let (_, mut io, _) = setup();
            let mut s = Low::new();
            io.high = high;
            io.home = home;
            assert!(s.prepare_epoch(7, &mut io).is_err());
            assert_eq!(io.low, 0);
        }
    }
    #[test]
    fn wrong_cpu_and_deadline_overflow_have_no_high_path() {
        let (mut s, mut io, e) = setup();
        io.home = false;
        assert_eq!(s.arm(e, &mut io), Err(Error::Owner));
        assert_eq!(io.low, 0);
        io.home = true;
        io.now = u64::MAX;
        assert_eq!(s.arm(e, &mut io), Err(Error::Bounds));
        assert_eq!(io.low, 1);
        assert_eq!(s.snapshot(&io).phase, 5);
    }
}
