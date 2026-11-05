extern crate std;
use super::*;
use std::vec::Vec;
struct Fake {
    values: [u32; 4],
    loads: [usize; 4],
    clock: u64,
    tick: u64,
    fail: Option<usize>,
    backwards: Option<usize>,
    delay: Option<usize>,
    events: Vec<usize>,
}
impl Fake {
    fn new(values: [u32; 4]) -> Self {
        Self {
            values,
            loads: [0; 4],
            clock: 1000,
            tick: 100,
            fail: None,
            backwards: None,
            delay: None,
            events: Vec::new(),
        }
    }
    fn load(&mut self, n: usize, before: u64, deadline: u64) -> Result<u32> {
        assert!(before < deadline);
        self.events.push(n);
        if self.delay == Some(n) {
            self.clock = deadline;
            return Err(Error::Timeout);
        }
        self.loads[n] += 1;
        if self.fail == Some(n) {
            return Err(Error::Transport);
        }
        if self.backwards == Some(n) {
            self.clock = 0;
        }
        Ok(self.values[n])
    }
}
impl Registers for Fake {
    fn now_ns(&mut self) -> u64 {
        let n = self.clock;
        self.clock += self.tick;
        n
    }
    fn pgfsm_once(&mut self, b: u64, d: u64) -> Result<u32> {
        self.load(0, b, d)
    }
    fn control_once(&mut self, b: u64, d: u64) -> Result<u32> {
        self.load(1, b, d)
    }
    fn clkmux_once(&mut self, b: u64, d: u64) -> Result<u32> {
        self.load(2, b, d)
    }
    fn soft_reset_once(&mut self, b: u64, d: u64) -> Result<u32> {
        self.load(3, b, d)
    }
}
#[test]
fn qualified_context_requires_all_four_actual_reads_and_post_guards() {
    let mut f = Fake::new([0, 1, 3, 0]);
    let mut t = Trace::default();
    assert_eq!(capture(&mut f, &mut t, 100_000), Ok(0));
    assert_eq!(f.loads, [1; 4]);
    assert_eq!(f.events, [0, 1, 2, 3]);
    assert_eq!(t.outcome, Outcome::LegacyContext);
    assert!(!t.legacy_context_qualified(false));
    assert!(t.legacy_context_qualified(true));
    for s in [&t.pgfsm, &t.control, &t.clkmux, &t.soft_reset] {
        assert!(s.attempted);
        assert!(s.raw.is_some());
        assert!(s.after_ns >= s.before_ns);
    }
}
#[test]
fn fresh_nonzero_pgfsm_prevents_every_additional_bar_read() {
    for value in [1, 2, 3, 4, u32::MAX] {
        let mut f = Fake::new([value, 1, 3, 0]);
        let mut t = Trace::default();
        assert_eq!(capture(&mut f, &mut t, 100_000), Ok(value));
        assert_eq!(f.loads, [1, 0, 0, 0]);
        assert_eq!(t.outcome, Outcome::Partial(Partial::Pgfsm(value)));
        assert_eq!(t.control.raw, None);
        assert_eq!(t.clkmux.raw, None);
        assert_eq!(t.soft_reset.raw, None);
        assert!(!t.legacy_context_qualified(true));
    }
}
#[test]
fn control_other_value_is_partial_and_missing_fields_are_not_zero() {
    for value in [0, 2, 0x10001, u32::MAX] {
        let mut f = Fake::new([0, value, 3, 0]);
        let mut t = Trace::default();
        assert_eq!(capture(&mut f, &mut t, 100_000), Ok(0));
        assert_eq!(f.loads, [1, 1, 0, 0]);
        assert_eq!(t.control.raw, Some(value));
        assert_eq!(t.clkmux.raw, None);
        assert!(!t.clkmux.attempted);
        assert_eq!(t.soft_reset, Sample::default());
        assert_eq!(t.outcome, Outcome::Partial(Partial::Control(value)));
        assert!(!t.legacy_context_qualified(true));
    }
}
#[test]
fn clockmux_other_value_never_reads_reset_or_claims_clock_off() {
    for value in [0, 1, 2, 4, u32::MAX] {
        let mut f = Fake::new([0, 1, value, 0]);
        let mut t = Trace::default();
        capture(&mut f, &mut t, 100_000).unwrap();
        assert_eq!(f.loads, [1, 1, 1, 0]);
        assert_eq!(t.clkmux.raw, Some(value));
        assert_eq!(t.soft_reset.raw, None);
        assert_eq!(t.outcome, Outcome::Partial(Partial::Clockmux(value)));
        assert!(!t.legacy_context_qualified(true));
    }
}
#[test]
fn reset_other_value_is_observed_without_any_reset_write_or_retry() {
    for value in [1, 4, 0x10000, 0x10001, u32::MAX] {
        let mut f = Fake::new([0, 1, 3, value]);
        let mut t = Trace::default();
        capture(&mut f, &mut t, 100_000).unwrap();
        assert_eq!(f.loads, [1; 4]);
        assert_eq!(t.outcome, Outcome::Partial(Partial::SoftReset(value)));
        assert!(!t.legacy_context_qualified(true));
    }
}
#[test]
fn every_outcome_and_failure_is_one_shot() {
    for values in [[0, 1, 3, 0], [0, 0, 3, 0], [2, 1, 3, 0]] {
        let mut f = Fake::new(values);
        let mut t = Trace::default();
        capture(&mut f, &mut t, 100_000).unwrap();
        let old = f.loads;
        assert_eq!(capture(&mut f, &mut t, 100_000), Err(Error::Stopped));
        assert_eq!(f.loads, old);
    }
    for n in 0..4 {
        let mut f = Fake::new([0, 1, 3, 0]);
        f.fail = Some(n);
        let mut t = Trace::default();
        assert_eq!(capture(&mut f, &mut t, 100_000), Err(Error::Transport));
        assert_eq!(t.outcome, Outcome::Stopped);
        assert_eq!(f.events, (0..=n).collect::<Vec<_>>());
        let old = f.loads;
        assert_eq!(capture(&mut f, &mut t, 100_000), Err(Error::Stopped));
        assert_eq!(f.loads, old);
        assert!(!t.legacy_context_qualified(true));
    }
}
#[test]
fn pre_read_and_post_read_deadlines_preserve_partial_facts_without_more_reads() {
    let mut f = Fake::new([0, 1, 3, 0]);
    let mut t = Trace::default();
    assert_eq!(capture(&mut f, &mut t, 1000), Err(Error::Timeout));
    assert_eq!(f.loads, [0; 4]);
    assert_eq!(t.pgfsm.raw, None);
    let mut f = Fake::new([0, 1, 3, 0]);
    let mut t = Trace::default();
    assert_eq!(capture(&mut f, &mut t, 1200), Err(Error::Timeout));
    assert_eq!(t.pgfsm.raw, Some(0));
    assert_eq!(t.pgfsm.after_ns, Some(1200));
    assert_eq!(f.loads, [1, 0, 0, 0]);
    assert_eq!(t.control.raw, None);
    for n in 0..4 {
        let mut f = Fake::new([0, 1, 3, 0]);
        f.delay = Some(n);
        let mut t = Trace::default();
        assert_eq!(capture(&mut f, &mut t, 100_000), Err(Error::Timeout));
        assert_eq!(f.events.len(), n + 1);
        assert!(!t.legacy_context_qualified(true));
    }
}
#[test]
fn clock_regression_and_unbounded_deadline_are_refused() {
    for n in 0..4 {
        let mut f = Fake::new([0, 1, 3, 0]);
        f.backwards = Some(n);
        let mut t = Trace::default();
        assert_eq!(capture(&mut f, &mut t, 100_000), Err(Error::Clock));
        assert_eq!(f.events.len(), n + 1);
        assert_eq!(t.outcome, Outcome::Stopped);
        assert!(!t.legacy_context_qualified(true));
    }
    let mut f = Fake::new([0, 1, 3, 0]);
    let mut t = Trace::default();
    assert_eq!(capture(&mut f, &mut t, u64::MAX), Err(Error::Timeout));
    assert_eq!(f.loads, [0; 4]);
}
#[test]
fn protocol_complete_or_forged_outcome_does_not_fill_missing_samples() {
    let t = Trace {
        started: true,
        outcome: Outcome::LegacyContext,
        ..Trace::default()
    };
    assert!(!t.legacy_context_qualified(true));
    let mut f = Fake::new([0, 1, 3, 0]);
    let mut t = Trace::default();
    capture(&mut f, &mut t, 100_000).unwrap();
    t.started = false;
    assert!(!t.legacy_context_qualified(true));
}
