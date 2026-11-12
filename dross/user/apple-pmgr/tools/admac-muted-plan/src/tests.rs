extern crate std;
use super::*;
use apple_sio_admac_deny_probe::model::image;
use std::vec::Vec;
fn binding() -> Binding {
    Binding {
        boot: 7,
        deny_epoch: 1,
        pmgr_session: 3,
        kernel_source: [1; 32],
        pmgr_source: [2; 32],
    }
}
struct Fake {
    time: u64,
    calls: usize,
    guards: usize,
    sequence: u64,
    fail: usize,
    late: usize,
    reverse: usize,
    close: usize,
    mutation_at: usize,
    wrong_at: usize,
    step: u64,
    mutation: Option<(usize, u32)>,
    wrong: Option<fn(&mut Guard)>,
    leaf: u32,
    stuck: bool,
    frozen: bool,
    parent_bad: bool,
    stores: Vec<(usize, u16, u32)>,
    reads: Vec<u16>,
    closed_at: Option<usize>,
}
impl Fake {
    fn new() -> Self {
        Self {
            time: 1000,
            calls: 0,
            guards: 0,
            sequence: 0,
            fail: 0,
            late: 0,
            reverse: 0,
            close: 0,
            mutation_at: 0,
            wrong_at: 0,
            step: 100,
            mutation: None,
            wrong: None,
            leaf: 0x200,
            stuck: false,
            frozen: false,
            parent_bad: false,
            stores: Vec::new(),
            reads: Vec::new(),
            closed_at: None,
        }
    }
    fn event(&mut self) -> Result<(), Fault> {
        self.calls += 1;
        if !self.frozen {
            self.time += self.step;
        }
        if self.calls == self.late {
            self.time += LIMIT_NS;
        }
        if self.calls == self.reverse {
            self.time = 1;
        }
        if self.calls == self.fail {
            return Err(Fault::Io);
        }
        Ok(())
    }
}
impl OwnerIo for Fake {
    fn now(&mut self) -> Result<u64, Fault> {
        self.event()?;
        Ok(self.time)
    }
    fn fresh_guard(&mut self) -> Result<Guard, Fault> {
        self.event()?;
        self.guards += 1;
        self.sequence += 1;
        let mut v = image();
        v[14] = 0x102;
        v[21] = 4;
        v[24] = 0;
        v[8] = self.leaf;
        if self.guards == self.close {
            v[9] |= 1;
            self.closed_at = Some(self.calls);
        }
        if let Some((i, value)) = self
            .mutation
            .filter(|_| self.mutation_at == 0 || self.mutation_at == self.guards)
        {
            v[i] = value;
        }
        let mut g = Guard {
            binding: binding(),
            sequence: self.sequence,
            started: self.time,
            finished: self.time,
            deny_phase: 11,
            deny_error: 0,
            image: v,
        };
        if let Some(f) = self
            .wrong
            .filter(|_| self.wrong_at == 0 || self.wrong_at == self.guards)
        {
            f(&mut g);
        }
        Ok(g)
    }
    fn power(&mut self, o: u16) -> Result<u32, Fault> {
        self.event()?;
        assert!(CLOSURE.contains(&o));
        Ok(if o == 0x2a8 {
            self.leaf
        } else if self.parent_bad {
            0
        } else {
            255
        })
    }
    fn store_power(&mut self, o: u16, raw: u32, wake_deadline: u64) -> Result<(), Fault> {
        assert!(self.time < wake_deadline);
        // Even an error may mean the store reached hardware.
        self.stores.push((self.calls + 1, o, raw));
        self.event()?;
        self.leaf = if self.stuck { 15 } else { 255 };
        Ok(())
    }
    fn read_admac(&mut self, o: u16) -> Result<u32, Fault> {
        self.event()?;
        assert!([0x94, 0x98].contains(&o));
        self.reads.push(o);
        Ok(65536)
    }
}
fn plan() -> Plan {
    Plan::new(binding(), image())
}
#[test]
fn success_is_one_leaf_store_then_two_diagnostic_reads() {
    let mut io = Fake::new();
    let mut p = plan();
    assert_eq!(p.run(&mut io), Ok([65536; 2]));
    assert_eq!(p.phase, Phase::PoweredReadOnly);
    assert_eq!(
        io.stores.iter().map(|v| (v.1, v.2)).collect::<Vec<_>>(),
        [(0x2a8, 15)]
    );
    assert_eq!(io.reads, [0x94, 0x98]);
    assert_eq!(p.run(&mut io), Err(Fault::Reused));
}
#[test]
fn every_io_failure_timeout_and_reversed_clock_ends_without_retry() {
    let mut baseline = Fake::new();
    plan().run(&mut baseline).unwrap();
    for n in 1..=baseline.calls {
        for mode in 0..3 {
            let mut io = Fake::new();
            match mode {
                0 => io.fail = n,
                1 => io.late = n,
                _ => io.reverse = n,
            }
            let mut p = plan();
            // A late first clock establishes a later deadline, which is valid.
            if mode == 1 && n == 1 {
                continue;
            }
            // A reversed first clock is still a valid initial clock origin.
            if mode == 2 && n == 1 {
                continue;
            }
            assert!(p.run(&mut io).is_err(), "event {n}, mode {mode}");
            assert_eq!(p.phase, Phase::RetainedFailure);
            let count = io.calls;
            assert_eq!(p.run(&mut io), Err(Fault::Reused));
            assert_eq!(io.calls, count);
            assert!(io.stores.len() <= 1);
        }
    }
}
#[test]
fn observed_closure_at_every_guard_never_allows_a_new_store_or_load() {
    let mut baseline = Fake::new();
    plan().run(&mut baseline).unwrap();
    for n in 1..=baseline.guards {
        let mut io = Fake::new();
        io.close = n;
        let mut p = plan();
        assert_eq!(p.run(&mut io), Err(Fault::Guard));
        assert!(io.stores.iter().all(|s| s.0 < io.closed_at.unwrap()));
        assert_eq!(p.phase, Phase::RetainedFailure);
    }
}
#[test]
fn every_raw_word_is_bound_to_the_accepted_image() {
    let mut base = image();
    base[14] = 0x102;
    base[21] = 4;
    base[24] = 0;
    for i in 0..54 {
        for bit in 0..32 {
            let mut io = Fake::new();
            io.mutation = Some((i, base[i] ^ (1 << bit)));
            assert!(plan().run(&mut io).is_err(), "word {i} bit {bit}");
            assert!(io.stores.is_empty());
        }
    }
}
#[test]
fn wrong_owner_epoch_source_phase_time_and_replay_fail_closed() {
    let mutations: &[fn(&mut Guard)] = &[
        |g| g.binding.boot += 1,
        |g| g.binding.deny_epoch += 1,
        |g| g.binding.pmgr_session += 1,
        |g| g.binding.kernel_source[0] ^= 1,
        |g| g.binding.pmgr_source[0] ^= 1,
        |g| g.deny_phase = 10,
        |g| g.deny_error = 1,
        |g| g.started = 1,
        |g| g.finished = u64::MAX,
        |g| g.sequence = 0,
        |g| g.finished = g.started - 1,
    ];
    for f in mutations {
        let mut io = Fake::new();
        io.wrong = Some(*f);
        assert!(plan().run(&mut io).is_err());
        assert!(io.stores.is_empty());
    }
    let mut io = Fake::new();
    io.wrong = Some(|g| g.sequence = 1);
    assert!(plan().run(&mut io).is_err());
    assert!(io.stores.is_empty());
    for b in [
        Binding {
            boot: 0,
            ..binding()
        },
        Binding {
            deny_epoch: 0,
            ..binding()
        },
        Binding {
            pmgr_session: 0,
            ..binding()
        },
        Binding {
            kernel_source: [0; 32],
            ..binding()
        },
        Binding {
            pmgr_source: [0; 32],
            ..binding()
        },
    ] {
        let mut io = Fake::new();
        assert_eq!(Plan::new(b, image()).run(&mut io), Err(Fault::Binding));
        assert_eq!(io.calls, 0);
    }
}
#[test]
fn bad_parent_off_leaf_and_stuck_transition_are_retained() {
    let mut io = Fake::new();
    io.parent_bad = true;
    assert_eq!(plan().run(&mut io), Err(Fault::State));
    assert!(io.stores.is_empty());
    let mut io = Fake::new();
    io.leaf = 255;
    assert_eq!(plan().run(&mut io), Err(Fault::State));
    assert!(io.stores.is_empty());
    let mut io = Fake::new();
    io.stuck = true;
    assert_eq!(plan().run(&mut io), Err(Fault::Polls));
    assert_eq!(io.stores.len(), 1);
    let mut io = Fake::new();
    io.stuck = true;
    io.frozen = true;
    assert_eq!(plan().run(&mut io), Err(Fault::Polls));
    assert_eq!(io.stores.len(), 1);
}

#[test]
fn late_stage_owner_and_live_hardware_failures_are_retained() {
    let mut baseline = Fake::new();
    plan().run(&mut baseline).unwrap();
    for n in 1..=baseline.guards {
        for mode in 0..4 {
            let mut io = Fake::new();
            io.wrong_at = n;
            io.wrong = Some(match mode {
                0 => |g| g.binding.pmgr_session += 1,
                1 => |g| g.image[8] |= 1 << 31,
                2 => |g| g.image[24] = 0x106,
                _ => |g| g.image[9] |= 1,
            });
            let mut p = plan();
            assert!(p.run(&mut io).is_err());
            assert_eq!(p.phase, Phase::RetainedFailure);
            assert!(io.stores.len() <= 1);
        }
    }
    let mut io = Fake::new();
    io.stuck = true;
    io.step = 100_000;
    assert_eq!(plan().run(&mut io), Err(Fault::Deadline));
    assert_eq!(io.stores.len(), 1);
    assert!(io.reads.is_empty());
    let mut io = Fake::new();
    io.time = u64::MAX - 1;
    io.frozen = true;
    assert_eq!(plan().run(&mut io), Err(Fault::Clock));
    assert!(io.stores.is_empty());
}
