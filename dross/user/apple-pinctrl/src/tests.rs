// SPDX-License-Identifier: GPL-2.0-only
use super::*;
use engine::{Backend, Engine, Kind, LOCK};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc, vec, vec::Vec};
use wire::{Operation, Reply, Request, Status};

#[derive(Clone, Debug, PartialEq, Eq)]
enum Access {
    Power,
    Read,
    Write(u32),
}
struct Model {
    pins: [u32; 213],
    now: u64,
    events: Vec<Access>,
    jumps: BTreeMap<usize, u64>,
    power_override: BTreeMap<usize, PowerProof>,
    power_calls: usize,
    failed_write: bool,
    corrupt_write: bool,
}
#[derive(Clone)]
struct Fake(Rc<RefCell<Model>>);
impl Fake {
    fn new(raw: u32) -> Self {
        let mut pins = core::array::from_fn(|i| 0xa5000000 | i as u32);
        pins[PIN as usize] = raw;
        Self(Rc::new(RefCell::new(Model {
            pins,
            now: 1,
            events: Vec::new(),
            jumps: BTreeMap::new(),
            power_override: BTreeMap::new(),
            power_calls: 0,
            failed_write: false,
            corrupt_write: false,
        })))
    }
    fn access(m: &mut Model, event: Access) {
        m.events.push(event);
        if let Some(now) = m.jumps.remove(&m.events.len()) {
            m.now = now;
        }
    }
    fn count_writes(&self) -> usize {
        self.0
            .borrow()
            .events
            .iter()
            .filter(|x| matches!(x, Access::Write(_)))
            .count()
    }
}
impl Backend for Fake {
    fn now(&mut self) -> u64 {
        self.0.borrow().now
    }
    fn power(&mut self, _deadline: u64) -> Result<PowerProof, Kind> {
        let mut m = self.0.borrow_mut();
        Self::access(&mut m, Access::Power);
        m.power_calls += 1;
        Ok(m.power_override
            .get(&m.power_calls)
            .copied()
            .unwrap_or(PowerProof {
                raw: 255,
                measured_ns: m.now,
                uncertain: false,
            }))
    }
    fn read_pin(&mut self) -> Result<u32, Kind> {
        let mut m = self.0.borrow_mut();
        let raw = m.pins[PIN as usize];
        Self::access(&mut m, Access::Read);
        Ok(raw)
    }
    fn write_pin(&mut self, value: u32) -> Result<(), Kind> {
        let mut m = self.0.borrow_mut();
        m.pins[PIN as usize] = value ^ if m.corrupt_write { 1 << 7 } else { 0 };
        Self::access(&mut m, Access::Write(value));
        if m.failed_write {
            Err(Kind::Hardware)
        } else {
            Ok(())
        }
    }
}
fn assert(e: &mut Engine<Fake>) -> Observation {
    e.execute(Operation::AssertReset, 1000).unwrap()
}

#[test]
fn inherited_low_is_observation_not_owned_assertion_and_cannot_deassert() {
    let f = Fake::new(0x74602);
    let mut e = Engine::new(f.clone());
    let o = e.execute(Operation::ReadState, 1000).unwrap();
    assert!(o.reset_asserted && !o.owner_asserted && o.bank_active_stable());
    let events = f.0.borrow().events.clone();
    assert_eq!(
        e.execute(Operation::DeassertReset, 1000).unwrap_err().kind,
        Kind::NoOwnedAssertion
    );
    assert_eq!(f.0.borrow().events, events);
    assert!(!e.poisoned());
    let owned = assert(&mut e);
    assert!(owned.owner_asserted);
    assert_eq!(f.count_writes(), 1);
}
#[test]
fn one_atomic_takeover_preserves_input_pull_drive_and_every_other_pin() {
    for preserve in [0u32, 0x76a00, 0x80808000] {
        for input in 0..=1 {
            for mode in [0u32, 1, 7] {
                for peripheral in 0..4 {
                    // Independent source mask: do not compute this reference from the
                    // implementation constant being checked. Input-enable0/1 matters.
                    let raw = (preserve & !(0x6f | (1 << 9)))
                        | (input << 9)
                        | (mode << 1)
                        | (peripheral << 5)
                        | 1;
                    let f = Fake::new(raw);
                    let before = f.0.borrow().pins;
                    let mut e = Engine::new(f.clone());
                    let o = assert(&mut e);
                    let wanted = (raw & !0x6f) | 2;
                    assert_eq!(o.raw, wanted);
                    assert!(o.reset_asserted && o.owner_asserted);
                    assert_eq!(
                        f.0.borrow().events,
                        vec![
                            Access::Power,
                            Access::Read,
                            Access::Power,
                            Access::Write(wanted),
                            Access::Power,
                            Access::Read
                        ]
                    );
                    assert_eq!(o.raw & !0x6f, raw & !0x6f);
                    for i in 0..213 {
                        if i != PIN as usize {
                            assert_eq!(f.0.borrow().pins[i], before[i]);
                        }
                    }
                }
            }
        }
    }
}
#[test]
fn deassert_requires_fresh_owned_low_and_only_changes_data() {
    let f = Fake::new(0x74621);
    let mut e = Engine::new(f.clone());
    let low = assert(&mut e);
    let high = e.execute(Operation::DeassertReset, 1000).unwrap();
    assert_eq!(high.raw, low.raw | 1);
    assert!(!high.reset_asserted && !high.owner_asserted);
    assert!(reset_deasserted(high.raw));
    assert_eq!(f.count_writes(), 2);
    assert_eq!(
        e.execute(Operation::DeassertReset, 1000).unwrap_err().kind,
        Kind::NoOwnedAssertion
    );
    assert_eq!(f.count_writes(), 2);
}
#[test]
fn lock_and_active_interrupt_modes_are_never_taken_over() {
    for raw in [LOCK | 2, 4, 6, 8, 10, 12] {
        let f = Fake::new(raw);
        let mut e = Engine::new(f.clone());
        let err = e.execute(Operation::AssertReset, 1000).unwrap_err();
        assert_eq!(
            err.kind,
            if raw & LOCK != 0 {
                Kind::Locked
            } else {
                Kind::InterruptMode
            }
        );
        assert_eq!(f.count_writes(), 0);
        assert_eq!(f.0.borrow().pins[PIN as usize], raw);
        assert!(e.poisoned());
    }
}
#[test]
fn bank_inactive_auto_parent_reset_disable_uncertain_stale_or_future_has_no_gpio_access() {
    let proofs = [
        PowerProof {
            raw: 0,
            measured_ns: 1,
            uncertain: false,
        },
        PowerProof {
            raw: 15,
            measured_ns: 1,
            uncertain: false,
        },
        PowerProof {
            raw: 240,
            measured_ns: 1,
            uncertain: false,
        },
        PowerProof {
            raw: 255 | (1 << 28),
            measured_ns: 1,
            uncertain: false,
        },
        PowerProof {
            raw: 255 | (1 << 11),
            measured_ns: 1,
            uncertain: false,
        },
        PowerProof {
            raw: 255 | (1 << 10),
            measured_ns: 1,
            uncertain: false,
        },
        PowerProof {
            raw: 255 | (1 << 31),
            measured_ns: 1,
            uncertain: false,
        },
        PowerProof {
            raw: 255,
            measured_ns: 1,
            uncertain: true,
        },
        PowerProof {
            raw: 255,
            measured_ns: 0,
            uncertain: false,
        },
        PowerProof {
            raw: 255,
            measured_ns: 2,
            uncertain: false,
        },
    ];
    for proof in proofs {
        let f = Fake::new(0x74621);
        f.0.borrow_mut().power_override.insert(1, proof);
        let mut e = Engine::new(f.clone());
        assert_eq!(
            e.execute(Operation::AssertReset, 1000).unwrap_err().kind,
            Kind::Power
        );
        assert_eq!(f.0.borrow().events, vec![Access::Power]);
    }
}
#[test]
fn new_power_proof_is_required_before_write_and_readback() {
    for fail_at in [2, 3] {
        let f = Fake::new(0x74621);
        f.0.borrow_mut().power_override.insert(
            fail_at,
            PowerProof {
                raw: 0,
                measured_ns: 1,
                uncertain: false,
            },
        );
        let mut e = Engine::new(f.clone());
        let fault = e.execute(Operation::AssertReset, 1000).unwrap_err();
        assert_eq!(fault.kind, Kind::Power);
        assert!(fault.uncertain && e.poisoned());
        assert_eq!(f.count_writes(), usize::from(fail_at == 3));
        let events = f.0.borrow().events.clone();
        assert_eq!(
            e.execute(Operation::AssertReset, 1000).unwrap_err().kind,
            Kind::Poisoned
        );
        assert_eq!(f.0.borrow().events, events);
    }
}
#[test]
fn possibly_committed_store_and_mismatching_readback_stay_retained_without_rollback() {
    for failed in [true, false] {
        let f = Fake::new(0x74621);
        {
            let mut m = f.0.borrow_mut();
            m.failed_write = failed;
            m.corrupt_write = !failed;
        }
        let mut e = Engine::new(f.clone());
        let error = e.execute(Operation::AssertReset, 1000).unwrap_err();
        assert_eq!(
            error.kind,
            if failed {
                Kind::Hardware
            } else {
                Kind::Readback
            }
        );
        assert!(error.uncertain && e.poisoned());
        assert_eq!(f.count_writes(), 1);
        let events = f.0.borrow().events.clone();
        assert_eq!(
            e.execute(Operation::DeassertReset, 1000).unwrap_err().kind,
            Kind::Poisoned
        );
        drop(e);
        assert_eq!(f.0.borrow().events, events);
        assert!(reset_asserted(f.0.borrow().pins[PIN as usize]));
    }
}
#[test]
fn time_advance_or_regression_inside_each_power_read_or_write_is_caught() {
    for ordinal in 1..=6 {
        for now in [0, 1000] {
            let f = Fake::new(0x74621);
            f.0.borrow_mut().jumps.insert(ordinal, now);
            let mut e = Engine::new(f.clone());
            let fault = e.execute(Operation::AssertReset, 1000).unwrap_err();
            assert_eq!(
                fault.kind,
                if now == 0 {
                    Kind::Clock
                } else {
                    Kind::Deadline
                }
            );
            let events = f.0.borrow().events.clone();
            if ordinal >= 2 || now == 0 {
                assert!(e.poisoned());
                assert_eq!(
                    e.execute(Operation::AssertReset, 1000).unwrap_err().kind,
                    Kind::Poisoned
                );
                assert_eq!(f.0.borrow().events, events);
            }
        }
    }
}
#[test]
fn readback_regression_above_entry_time_and_late_reply_do_not_publish_success() {
    let f = Fake::new(0x74621);
    f.0.borrow_mut().jumps.extend([(2, 2), (6, 1)]);
    let mut e = Engine::new(f.clone());
    assert_eq!(
        e.execute(Operation::AssertReset, 1000).unwrap_err().kind,
        Kind::Clock
    );
    assert!(e.poisoned());
    let f = Fake::new(0x74621);
    let mut e = Engine::new(f.clone());
    assert(&mut e);
    f.0.borrow_mut().now = 1000;
    assert_eq!(e.confirm_reply(1000).unwrap_err().kind, Kind::Deadline);
    assert!(e.poisoned());
    assert_eq!(f.count_writes(), 1);
}
#[test]
fn just_before_deadline_is_a_real_bounded_positive_control() {
    let f = Fake::new(0x74621);
    f.0.borrow_mut().jumps.insert(6, 999);
    let mut e = Engine::new(f.clone());
    let o = assert(&mut e);
    assert_eq!(o.measured_ns, 999);
    assert!(!e.poisoned());
}
#[test]
fn changed_pin_word_or_lost_power_after_ownership_cannot_be_adopted_or_deasserted() {
    for power_lost in [false, true] {
        let f = Fake::new(0x74621);
        let mut e = Engine::new(f.clone());
        assert(&mut e);
        if power_lost {
            let next = f.0.borrow().power_calls + 1;
            f.0.borrow_mut().power_override.insert(
                next,
                PowerProof {
                    raw: 0,
                    measured_ns: 1,
                    uncertain: false,
                },
            );
        } else {
            f.0.borrow_mut().pins[PIN as usize] ^= 1 << 7;
        }
        let error = e.execute(Operation::ReadState, 1000).unwrap_err();
        assert_eq!(
            error.kind,
            if power_lost {
                Kind::Power
            } else {
                Kind::Changed
            }
        );
        assert!(e.poisoned());
        let events = f.0.borrow().events.clone();
        assert_eq!(
            e.execute(Operation::DeassertReset, 1000).unwrap_err().kind,
            Kind::Poisoned
        );
        assert_eq!(f.0.borrow().events, events);
    }
}
#[test]
fn invalid_entry_deadline_cannot_touch_power_or_pins() {
    for deadline in [0, 1, u64::MAX, MAX_DEADLINE_NS + 2] {
        let f = Fake::new(2);
        let mut e = Engine::new(f.clone());
        assert_eq!(
            e.execute(Operation::AssertReset, deadline)
                .unwrap_err()
                .kind,
            Kind::Deadline
        );
        assert!(f.0.borrow().events.is_empty());
        assert!(!e.poisoned());
    }
}

fn request(op: Operation) -> Request {
    Request {
        operation: op,
        id: 42,
        deadline: 1000,
    }
}
fn observation(raw: u32, owned: bool) -> Observation {
    Observation {
        raw,
        measured_ns: 20,
        reset_asserted: reset_asserted(raw),
        owner_asserted: owned,
        uncertain: false,
        power: PowerProof {
            raw: 255,
            measured_ns: 10,
            uncertain: false,
        },
    }
}
#[test]
fn fixed_wire_roundtrips_actual_raw_predicates_power_and_operation_identity() {
    for (op, raw, owned) in [
        (Operation::ReadState, 0x74621, false),
        (Operation::ReadState, 2, false),
        (Operation::AssertReset, 2, true),
        (Operation::DeassertReset, 3, false),
    ] {
        let q = request(op);
        assert_eq!(Request::decode(&q.encode().unwrap(), 0, 1), Some(q));
        let r = Reply {
            status: Status::Ok,
            observation: Some(observation(raw, owned)),
        };
        let b = r.encode(q).unwrap();
        assert_eq!(Reply::decode(&b, 0, q, 1, 30), Some(r));
    }
}
#[test]
fn request_has_no_pin_level_handle_or_reserved_input_and_requires_bounded_time() {
    let q = request(Operation::AssertReset);
    let original = q.encode().unwrap();
    for index in [0, 4, 6, 7, 24, 31] {
        let mut b = original;
        b[index] = 0xff;
        assert!(Request::decode(&b, 0, 1).is_none());
    }
    assert!(Request::decode(&original, 1, 1).is_none());
    assert!(Request::decode(&original, 0, 1000).is_none());
    let mut b = original;
    b[8..16].fill(0);
    assert!(Request::decode(&b, 0, 1).is_none());
    for deadline in [u64::MAX, MAX_DEADLINE_NS + 2] {
        let mut b = original;
        b[16..24].copy_from_slice(&deadline.to_le_bytes());
        assert!(Request::decode(&b, 0, 1).is_none());
    }
}
#[test]
fn malformed_reply_never_forges_owned_assertion_or_bank_power_proof() {
    let q = request(Operation::AssertReset);
    let b = Reply {
        status: Status::Ok,
        observation: Some(observation(2, true)),
    }
    .encode(q)
    .unwrap();
    for index in [0, 4, 6, 8, 16, 20, 24, 28, 40, 48, 56, 63] {
        let mut bad = b;
        bad[index] ^= 0xff;
        assert!(Reply::decode(&bad, 0, q, 1, 30).is_none(), "{index}");
    }
    assert!(Reply::decode(&b, 1, q, 1, 30).is_none());
    assert!(Reply::decode(&b, 0, q, 1, 1000).is_none());
    assert!(Reply::decode(&b, 0, q, 31, 30).is_none());
    for (at, value) in [(32, 1000u64), (40, 21), (40, 0)] {
        let mut bad = b;
        bad[at..at + 8].copy_from_slice(&value.to_le_bytes());
        assert!(Reply::decode(&bad, 0, q, 1, 30).is_none());
    }
    let mut bad = b;
    bad[24..28].copy_from_slice(&3u32.to_le_bytes());
    assert!(Reply::decode(&bad, 0, q, 1, 30).is_none());
    let mut bad = b;
    bad[20..24].copy_from_slice(&1u32.to_le_bytes());
    assert!(Reply::decode(&bad, 0, q, 1, 30).is_none());
}
#[test]
fn rejected_reply_cannot_smuggle_observation_and_encoder_cannot_invent_proof() {
    let q = request(Operation::ReadState);
    let r = Reply {
        status: Status::Locked,
        observation: None,
    };
    let b = r.encode(q).unwrap();
    assert_eq!(Reply::decode(&b, 0, q, 1, 30), Some(r));
    let mut bad = b;
    bad[24] = 2;
    assert!(Reply::decode(&bad, 0, q, 1, 30).is_none());
    assert!(
        Reply {
            status: Status::Ok,
            observation: Some(observation(3, true))
        }
        .encode(request(Operation::AssertReset))
        .is_none()
    );
    assert!(
        Reply {
            status: Status::Ok,
            observation: Some(observation(2, false))
        }
        .encode(request(Operation::DeassertReset))
        .is_none()
    );
}
