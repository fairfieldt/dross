use super::*;
use std::sync::{Arc, Barrier, Mutex};
use std::vec::Vec;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    Arm(u64),
    High,
    Low,
}
struct Io {
    now: u64,
    high: bool,
    cpu: bool,
    events: Vec<Event>,
    comparator: Option<u64>,
    arm_delay: u64,
    high_delay: u64,
    low_delay: u64,
    bad_pin: bool,
    fail_arm: bool,
    fail_high: bool,
    fail_low: bool,
}
impl Io {
    fn new() -> Self {
        Self {
            now: 1,
            high: false,
            cpu: true,
            events: Vec::new(),
            comparator: None,
            arm_delay: 0,
            high_delay: 0,
            low_delay: 0,
            bad_pin: false,
            fail_arm: false,
            fail_high: false,
            fail_low: false,
        }
    }
}
impl Actuator for Io {
    fn now_ns(&mut self) -> u64 {
        self.now
    }
    fn home_cpu(&self) -> bool {
        self.cpu
    }
    fn read_latch(&mut self) -> Result<bool, Error> {
        if self.bad_pin {
            Err(Error::Hardware)
        } else {
            Ok(self.high)
        }
    }
    fn set_latch(&mut self, high: bool) -> Result<(), Error> {
        if self.bad_pin {
            return Err(Error::Hardware);
        }
        self.events
            .push(if high { Event::High } else { Event::Low });
        self.now += if high {
            self.high_delay
        } else {
            self.low_delay
        };
        if high {
            self.high = true;
            if self.fail_high {
                return Err(Error::Hardware);
            }
        } else if self.fail_low {
            return Err(Error::Hardware);
        } else {
            self.high = false
        }
        Ok(())
    }
    fn arm_by(&mut self, at: u64) -> Result<(), Error> {
        self.events.push(Event::Arm(at));
        self.now += self.arm_delay;
        self.comparator = Some(self.comparator.map_or(at, |old| old.min(at)));
        if self.fail_arm {
            Err(Error::Timer)
        } else {
            Ok(())
        }
    }
}
fn core() -> Core {
    Core::new(unsafe {
        QualifiedLimits::from_native_evidence(200_000_000, 1_000, 1_000, 1_000, 42).unwrap()
    })
}
fn prepared() -> (Core, Io, Epoch) {
    let mut c = core();
    let mut io = Io::new();
    let epoch = c.prepare_epoch(1, &mut io).unwrap();
    (c, io, epoch)
}
fn begun() -> (Core, Io, Epoch) {
    let (mut c, mut io, e) = prepared();
    c.begin_muted_init(1, e, &mut io).unwrap();
    (c, io, e)
}
fn feedback() -> Feedback {
    Feedback {
        sequence: 1,
        command_serial: 2,
        started_ns: 2,
        completed_ns: 85_333_335,
        gains_observed_ns: 90_000_000,
        gain_mask: 15,
    }
}

#[test]
fn no_native_defaults_or_zero_timing_admission() {
    for args in [
        (0, 1, 1, 1, 1),
        (200, 0, 1, 1, 1),
        (200, 1, 0, 1, 1),
        (200, 1, 1, 0, 1),
        (200, 1, 1, 1, 0),
        (2, 1, 1, 1, 1),
        (u64::MAX, 1, 1, 1, 1),
    ] {
        assert!(
            unsafe {
                QualifiedLimits::from_native_evidence(args.0, args.1, args.2, args.3, args.4)
            }
            .is_err()
        );
    }
}
#[test]
fn high_is_synchronous_after_arm_and_same_epoch_expiry_closes_before_future_high() {
    let (mut c, mut io, e) = begun();
    let d = c.deadline().unwrap();
    assert_eq!(&io.events[1..], &[Event::Arm(d), Event::High]);
    io.now = d;
    io.comparator = None;
    c.timer_irq(&mut io).unwrap();
    assert!(!io.high);
    assert_eq!(c.phase(), Phase::Closed(Reason::Expired));
    let count = io.events.len();
    assert_eq!(c.begin_muted_init(1, e, &mut io), Err(Error::Closed));
    assert_eq!(io.events.len(), count);
}
#[test]
fn no_userspace_or_model_progress_is_needed_for_irq_low() {
    let (mut c, mut io, _) = begun();
    io.now = c.deadline().unwrap();
    c.timer_irq(&mut io).unwrap();
    assert_eq!(io.events.last(), Some(&Event::Low));
    assert!(!io.high);
}
#[test]
fn delayed_high_crossing_deadline_repairs_low_and_never_returns_an_arm_receipt() {
    let (mut c, mut io, e) = prepared();
    io.high_delay = 200_000_000;
    assert_eq!(c.begin_muted_init(1, e, &mut io), Err(Error::LateHigh));
    assert!(!io.high);
    assert!(matches!(c.phase(), Phase::Closed(_) | Phase::Fault));
    assert_eq!(io.events[io.events.len() - 2..], [Event::High, Event::Low]);
    assert_eq!(c.fault(), Some(Error::LateCutoff));
}
#[test]
fn comparator_failure_or_arm_expiry_prevents_high() {
    for fail in [false, true] {
        let (mut c, mut io, e) = prepared();
        io.fail_arm = fail;
        if !fail {
            io.arm_delay = 200_000_000;
        }
        assert!(c.begin_muted_init(1, e, &mut io).is_err());
        assert!(!io.events.contains(&Event::High));
        assert!(!io.high);
    }
}
#[test]
fn pending_renewal_keeps_old_deadline_and_cannot_rescue_an_expired_epoch() {
    let (mut c, mut io, e) = begun();
    let old = c.deadline().unwrap();
    io.now = 100_000_000;
    io.arm_delay = old - io.now;
    assert_eq!(c.renew(1, e, feedback(), &mut io), Err(Error::Expired));
    assert!(!io.high);
    assert_eq!(c.phase(), Phase::Closed(Reason::Expired));
    assert_eq!(c.deadline(), None);
    assert_eq!(io.comparator, Some(old));
}
#[test]
fn successful_renewal_is_feedback_anchored_and_old_irq_rearms_current_deadline() {
    let (mut c, mut io, e) = begun();
    let old = c.deadline().unwrap();
    io.now = 100_000_000;
    let r = c.renew(1, e, feedback(), &mut io).unwrap();
    let new = r.deadline_ns.unwrap();
    assert_eq!(
        new,
        feedback().completed_ns + FEEDBACK_WINDOW_NS - c.limits.reserve().unwrap()
    );
    assert!(new > old);
    assert_eq!(io.comparator, Some(old));
    io.now = old;
    io.comparator = None;
    c.timer_irq(&mut io).unwrap();
    assert!(io.high);
    assert_eq!(io.comparator, Some(new));
    io.now = new;
    c.timer_irq(&mut io).unwrap();
    assert!(!io.high);
}
#[test]
fn replay_gaps_partial_gain_future_and_wrong_command_never_extend_the_deadline() {
    for which in 0..6 {
        let (mut c, mut io, e) = begun();
        io.now = 100_000_000;
        let mut f = feedback();
        match which {
            0 => f.sequence = 0,
            1 => f.gain_mask = 7,
            2 => f.gains_observed_ns = io.now + 1,
            3 => f.completed_ns = f.started_ns,
            4 => f.started_ns = 0,
            _ => f.command_serial = 0,
        }
        assert!(c.renew(1, e, f, &mut io).is_err());
        assert!(!io.high);
        assert_eq!(c.deadline(), None);
    }
}
#[test]
fn accepted_feedback_is_contiguous_and_each_model_result_is_used_once() {
    for gap in [false, true] {
        let (mut c, mut io, e) = begun();
        io.now = 100_000_000;
        c.renew(1, e, feedback(), &mut io).unwrap();
        let mut f = feedback();
        if gap {
            f.sequence = 2;
            f.command_serial = 3;
            f.started_ns = f.completed_ns + 1;
            f.completed_ns = f.started_ns + CAPTURE_MIN_NS;
            f.gains_observed_ns = f.completed_ns;
            io.now = f.completed_ns;
        }
        assert!(c.renew(1, e, f, &mut io).is_err());
        assert!(!io.high);
    }
}
#[test]
fn owner_loss_before_or_after_high_is_independent_and_stale_loss_cannot_cut_new_owner() {
    for after in [false, true] {
        let (mut c, mut io, e) = prepared();
        if after {
            c.begin_muted_init(1, e, &mut io).unwrap();
        }
        assert_eq!(c.owner_lost(1, e, &mut io), Ok(true));
        assert!(!io.high);
        let next = c.prepare_epoch(2, &mut io).unwrap();
        assert_ne!(e, next);
        c.begin_muted_init(2, next, &mut io).unwrap();
        assert_eq!(c.owner_lost(1, e, &mut io), Ok(false));
        assert!(io.high);
    }
}
#[test]
fn stale_epoch_and_old_owner_requests_cannot_raise_or_renew_new_epoch() {
    let (mut c, mut io, e) = begun();
    c.revoke(1, e, &mut io).unwrap();
    let next = c.prepare_epoch(2, &mut io).unwrap();
    let before = io.events.len();
    assert_eq!(c.begin_muted_init(1, e, &mut io), Err(Error::Owner));
    assert_eq!(c.begin_muted_init(2, e, &mut io), Err(Error::Epoch));
    assert_eq!(io.events.len(), before);
    c.begin_muted_init(2, next, &mut io).unwrap();
    io.now = 100_000_000;
    assert_eq!(c.renew(1, e, feedback(), &mut io), Err(Error::Owner));
    assert!(io.high);
}
#[test]
fn reset_requires_low_and_never_wraps_epoch_or_drops_retention_on_fault() {
    let (mut c, mut io, e) = begun();
    io.fail_low = true;
    assert_eq!(c.prepare_epoch(2, &mut io), Err(Error::Hardware));
    assert!(io.high);
    assert_eq!(c.phase(), Phase::Fault);
    assert!(c.begin_muted_init(1, e, &mut io).is_err());
    io.fail_low = false;
    c.epoch = u64::MAX;
    assert_eq!(c.prepare_epoch(2, &mut io), Err(Error::Exhausted));
    assert!(!io.high);
    assert_eq!(c.epoch, u64::MAX);
}
#[test]
fn invalid_power_mode_or_failed_high_never_returns_a_successful_proof() {
    for fault in [false, true] {
        let (mut c, mut io, e) = prepared();
        if fault {
            io.fail_high = true;
        } else {
            io.bad_pin = true;
        }
        assert!(c.begin_muted_init(1, e, &mut io).is_err());
        if fault {
            assert!(!io.high);
        }
        assert!(matches!(c.phase(), Phase::Fault | Phase::Closed(_)));
    }
}
#[test]
fn clock_regression_and_late_low_are_recorded_as_faults_even_if_latch_is_low() {
    let (mut c, mut io, e) = begun();
    io.now = 0;
    assert_eq!(c.renew(1, e, feedback(), &mut io), Err(Error::Clock));
    assert!(!io.high);
    assert_eq!(c.phase(), Phase::Fault);
    let (mut c, mut io, _) = begun();
    io.now = c.deadline().unwrap();
    io.low_delay = 10_000;
    assert_eq!(c.timer_irq(&mut io), Err(Error::LateCutoff));
    assert!(!io.high);
    assert_eq!(c.fault(), Some(Error::LateCutoff));
}
#[test]
fn wrong_cpu_never_raises_or_moves_the_comparator() {
    let (mut c, mut io, e) = prepared();
    io.cpu = false;
    let count = io.events.len();
    assert_eq!(c.begin_muted_init(1, e, &mut io), Err(Error::Closed));
    c.timer_irq(&mut io).unwrap();
    assert_eq!(io.events.len(), count);
}
#[test]
fn queued_high_and_renew_after_irq_or_owner_loss_are_serialized_by_one_lock() {
    for owner_loss in [false, true] {
        let (c, io, e) = begun();
        let pair = Arc::new(Mutex::new((c, io)));
        let barrier = Arc::new(Barrier::new(2));
        let actor = pair.clone();
        let ready = barrier.clone();
        let worker = std::thread::spawn(move || {
            ready.wait();
            let mut p = actor.lock().unwrap();
            let (c, io) = &mut *p;
            assert!(c.begin_muted_init(1, e, io).is_err());
            assert!(c.renew(1, e, feedback(), io).is_err());
        });
        {
            let mut p = pair.lock().unwrap();
            let (c, io) = &mut *p;
            if owner_loss {
                c.owner_lost(1, e, io).unwrap();
            } else {
                io.now = c.deadline().unwrap();
                c.timer_irq(io).unwrap();
            }
            barrier.wait();
        }
        worker.join().unwrap();
        let p = pair.lock().unwrap();
        assert!(!p.1.high);
        assert_eq!(p.1.events.iter().filter(|e| **e == Event::High).count(), 1);
    }
}

#[test]
fn overflowed_time_and_sequence_never_wrap_or_return_authorization() {
    let (mut c, mut io, e) = prepared();
    io.now = u64::MAX;
    assert!(c.begin_muted_init(1, e, &mut io).is_err());
    assert!(!io.high);
    let (mut c, mut io, e) = begun();
    c.sequence = u64::MAX;
    io.now = 100_000_000;
    assert_eq!(c.renew(1, e, feedback(), &mut io), Err(Error::Exhausted));
    assert!(!io.high);
}

#[test]
fn stale_owner_loss_for_same_principal_cannot_close_new_epoch() {
    let (mut c, mut io, old) = begun();
    c.revoke(1, old, &mut io).unwrap();
    let next = c.prepare_epoch(1, &mut io).unwrap();
    c.begin_muted_init(1, next, &mut io).unwrap();
    let before = io.events.len();
    assert_eq!(c.owner_lost(1, old, &mut io), Ok(false));
    assert!(io.high);
    assert_eq!(io.events.len(), before);
    assert_eq!(c.owner_lost(1, next, &mut io), Ok(true));
    assert!(!io.high);
}
#[test]
fn renewal_cannot_commit_in_the_reserved_critical_tail_of_old_deadline() {
    let (mut c, mut io, e) = begun();
    io.now = c.deadline().unwrap() - 500;
    assert_eq!(c.renew(1, e, feedback(), &mut io), Err(Error::Expired));
    assert!(!io.high);
    assert_eq!(c.deadline(), None);
}

#[test]
fn kernel_remote_owner_loss_is_bounded_once_per_epoch_while_public_wrong_cpu_revoke_is_denied() {
    let (mut c, mut io, e) = begun();
    io.cpu = false;
    let before = io.events.len();
    assert_eq!(c.revoke(1, e, &mut io), Err(Error::Owner));
    assert_eq!(io.events.len(), before);
    assert_eq!(c.owner_lost(1, e, &mut io), Ok(true));
    let after = io.events.len();
    assert_eq!(c.owner_lost(1, e, &mut io), Ok(false));
    assert_eq!(io.events.len(), after);
    assert!(!io.high);
}
#[test]
fn j413_muted_init_window_is_bounded_and_expiry_records_its_cut() {
    let mut c = Core::new(QualifiedLimits::j413_muted_init());
    let mut io = Io::new();
    let e = c.prepare_epoch(1, &mut io).unwrap();
    let start = io.now;
    c.begin_muted_init(1, e, &mut io).unwrap();
    let d = c.deadline().unwrap();
    // 250 ms window minus the 4.001 ms IRQ/critical/SDZ/tick reserve.
    assert_eq!(d - start, 250_000_000 - 4_001_000);
    assert!(io.high);
    assert_eq!(c.init_high_ns(), start);
    io.now = d + 5_750;
    c.timer_irq(&mut io).unwrap();
    assert!(!io.high);
    assert_eq!(c.phase(), Phase::Closed(Reason::Expired));
    assert_eq!(c.fault(), None);
    assert_eq!(
        c.last_cut(),
        Some(Cut {
            reason: Reason::Expired,
            deadline_ns: Some(d),
            started_ns: d + 5_750,
            observed_ns: d + 5_750,
        })
    );
}
#[test]
fn j413_muted_init_cut_later_than_its_slack_is_a_fault() {
    let mut c = Core::new(QualifiedLimits::j413_muted_init());
    let mut io = Io::new();
    let e = c.prepare_epoch(1, &mut io).unwrap();
    c.begin_muted_init(1, e, &mut io).unwrap();
    let d = c.deadline().unwrap();
    // IRQ 1 ms + critical 1 ms + tick 1 µs of slack after the deadline.
    io.now = d + 2_001_001;
    let _ = c.timer_irq(&mut io);
    assert!(!io.high);
    assert_eq!(c.fault(), Some(Error::LateCutoff));
    assert_eq!(c.last_cut().unwrap().reason, Reason::Expired);
}
#[test]
fn revoke_records_its_cut_without_a_deadline_overrun() {
    let (mut c, mut io, e) = begun();
    let d = c.deadline().unwrap();
    io.now += 10;
    c.revoke(1, e, &mut io).unwrap();
    assert!(!io.high);
    let cut = c.last_cut().unwrap();
    assert_eq!((cut.reason, cut.deadline_ns), (Reason::Revoke, Some(d)));
}
#[test]
fn j413_lease_renews_from_contiguous_captures_and_cuts_after_the_last() {
    let mut c = Core::new(QualifiedLimits::j413_muted_init());
    let mut io = Io::new();
    let e = c.prepare_epoch(1, &mut io).unwrap();
    c.begin_muted_init(1, e, &mut io).unwrap();
    let high = io.now;
    // Amplifier init, then two contiguous 4096-frame captures at 48 kHz.
    let first = high + 130_000_000;
    let mut start = first;
    for (sequence, len) in [(1, 85_333_333), (2, 85_333_334)] {
        io.now = start + len + 3_000_000;
        let f = Feedback {
            sequence,
            command_serial: sequence + 10,
            started_ns: start,
            completed_ns: start + len,
            gains_observed_ns: start + len + 2_000_000,
            gain_mask: 15,
        };
        let r = c.renew(1, e, f, &mut io).unwrap();
        assert_eq!(r.deadline_ns, Some(start + len + 250_000_000 - 4_001_000));
        start += len;
    }
    assert_eq!(c.phase(), Phase::Protected);
    // A gap between captures is not contiguous feedback: cut at once.
    io.now = start + 100_000_000;
    let gap = Feedback {
        sequence: 3,
        command_serial: 20,
        started_ns: start + 1,
        completed_ns: start + 1 + 85_333_333,
        gains_observed_ns: start + 90_000_000,
        gain_mask: 15,
    };
    assert_eq!(c.renew(1, e, gap, &mut io), Err(Error::Feedback));
    assert!(!io.high);
}
#[test]
fn a_late_renewal_is_a_protocol_fault_and_a_later_pin_fault_replaces_it() {
    let (mut c, mut io, e) = begun();
    // Renewed with under the critical tail (1 us here) left: refused, cut, recorded.
    io.now = c.deadline().unwrap() - 500;
    let mut f = feedback();
    f.gains_observed_ns = io.now;
    assert_eq!(c.renew(1, e, f, &mut io), Err(Error::Expired));
    assert!(!io.high);
    assert_eq!(c.fault(), Some(Error::Expired));
    assert!(protocol_only(c.fault().unwrap()));
    // The next epoch's pin failure is what counts from then on.
    let e2 = c.prepare_epoch(1, &mut io).unwrap();
    io.bad_pin = true;
    assert!(c.begin_muted_init(1, e2, &mut io).is_err());
    assert_eq!(c.fault(), Some(Error::Hardware));
    assert!(!protocol_only(Error::Hardware));
}
