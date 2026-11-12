// SPDX-License-Identifier: GPL-2.0-only
use super::policy::*;
use std::vec::Vec;
const ZERO: [u64; ROOT_WORDS] = [0; ROOT_WORDS];
const PIN: PinRecord = PinRecord {
    id: 7,
    physical: 0x810000000,
    bytes: ROOT_BYTES,
};
fn binding() -> Binding {
    Binding {
        principal: 1,
        resource: 2,
        slot: 3,
        deny_epoch: 1,
        session: 4,
        power_session: 5,
        deadline: 1000 + LIMIT_NS,
        source: [9; 32],
    }
}
fn image() -> [u32; 54] {
    // Accepted native52/63 image, preserving every other SID's inherited bits.
    let mut v = [0; 54];
    v[..10].copy_from_slice(&[
        0xff, 0xf0000ff, 0xf0000ff, 0x2ff, 0x2ff, 0x2ff, 0xff, 0xf0000ff, 0x2ff, 0x76a02,
    ]);
    v[10..22].copy_from_slice(&[
        0xbed01022, 0x31221003, 0x24200101, 0x40010, 0x102, 0x10900000, 0, 0x25040804, 0xe, 2, 2, 4,
    ]);
    v[22..38].copy_from_slice(&[
        1, 1, 0, 0x801, 0x301, 0x701, 1, 0x501, 0x201, 0x601, 0x901, 0xa01, 0x301, 0x301, 0xd06,
        0xd01,
    ]);
    v[38..].copy_from_slice(&[
        0, 0, 0, 0x66214, 0x8d21f0, 0x42420, 0x1e490, 0xc0e5b8, 0xc23c84, 0x275f44, 0x125320,
        0x6659d0, 0x553a8, 0x83e294, 0x310570, 0x913240,
    ]);
    v
}
fn denied() -> [u32; 54] {
    let mut v = image();
    v[8] = 0x200;
    v
}
fn audit() -> Audit {
    Audit {
        binding: binding(),
        deny: DenyRecord {
            epoch: 1,
            phase: 11,
            error: 0,
            irq: 0,
        },
        now: 1000,
        generation: 1,
        closed: false,
        fault: false,
        words: image(),
    }
}
struct Fixture {
    m: Model,
    a: Audit,
    trace: Vec<Intent>,
}
impl Fixture {
    fn new() -> Self {
        let a = audit();
        Self {
            m: Model::admit(T8110, &denied(), a, a.now + LIMIT_NS).unwrap(),
            a,
            trace: Vec::new(),
        }
    }
    fn fresh(&mut self) -> Audit {
        self.a.generation += 1;
        self.a.now += 1;
        self.a
    }
    fn prepare(&mut self) -> Intent {
        let a = self.fresh();
        let i = self.m.prepare(a).unwrap().unwrap();
        self.trace.push(i);
        i
    }
    fn effect(&mut self, i: Intent) -> Completion<'static> {
        match i {
            Intent::AllocateRoot => Completion::Allocated(PIN),
            Intent::VerifyRootZero => Completion::ZeroImage(&ZERO),
            Intent::InstallSid2Root { encoded } => {
                self.a.words[40] = encoded;
                Completion::Done
            }
            Intent::ReadSid2Root => Completion::Read(self.a.words[40]),
            Intent::PollFlush => Completion::Read(self.a.words[14]),
            Intent::TranslateSid2 => {
                self.a.words[24] = 1;
                Completion::Done
            }
            Intent::ReadSid2Translate => Completion::Read(1),
            _ => Completion::Done,
        }
    }
    fn complete(&mut self, i: Intent) {
        let c = self.effect(i);
        let a = self.fresh();
        self.m.complete(a, c).unwrap();
    }
    fn step(&mut self) {
        let i = self.prepare();
        self.complete(i);
    }
    fn reach(&mut self, stage: Stage) {
        for _ in 0..24 {
            if self.m.stage() == stage {
                return;
            }
            self.step();
        }
        panic!("unreachable stage {stage:?}");
    }
    fn stays_failed(&mut self, fault: Fault) {
        let stores = self.m.store_attempts();
        for _ in 0..3 {
            let a = self.fresh();
            assert_eq!(self.m.prepare(a), Err(fault));
        }
        assert_eq!(self.m.store_attempts(), stores);
        assert_eq!(self.m.stage(), Stage::FaultRetained);
    }
}
const STAGES: [Stage; 16] = [
    Stage::Allocate,
    Stage::VerifyZero,
    Stage::Publish,
    Stage::InstallRoot,
    Stage::ReadRoot,
    Stage::BarrierBefore1,
    Stage::FlushBefore,
    Stage::WaitBefore,
    Stage::BarrierAfter1,
    Stage::Translate,
    Stage::ReadTranslate,
    Stage::BarrierBefore2,
    Stage::FlushAfter,
    Stage::WaitAfter,
    Stage::BarrierAfter2,
    Stage::FinalAudit,
];
#[test]
fn only_empty_sid2_sequence_and_permanent_pin() {
    let mut f = Fixture::new();
    f.reach(Stage::EmptyRetained);
    assert_eq!(
        f.trace,
        [
            Intent::AllocateRoot,
            Intent::VerifyRootZero,
            Intent::PublishRoot,
            Intent::InstallSid2Root {
                encoded: (PIN.physical >> 12) as u32 | 1
            },
            Intent::ReadSid2Root,
            Intent::BarrierBeforeFlush,
            Intent::FlushSid2,
            Intent::PollFlush,
            Intent::BarrierAfterFlush,
            Intent::TranslateSid2,
            Intent::ReadSid2Translate,
            Intent::BarrierBeforeFlush,
            Intent::FlushSid2,
            Intent::PollFlush,
            Intent::BarrierAfterFlush,
            Intent::FinalAudit
        ]
    );
    assert_eq!(f.m.pin(), Some(PIN));
    assert_eq!(f.m.reserved_bytes(), 16384);
    assert_eq!(BACKING_BUDGET, 0);
    assert_eq!(LEAF_BUDGET, 0);
    assert_eq!(f.m.store_attempts(), 4);
    for _ in 0..3 {
        let a = f.fresh();
        assert_eq!(f.m.prepare(a), Ok(None));
    }
    for i in 0..54 {
        if ![24, 40].contains(&i) {
            assert_eq!(f.a.words[i], image()[i]);
        }
    }
}
#[test]
fn both_ip_families_have_distinct_source_layouts() {
    assert_eq!((T8103.sid2_tcr(), T8103.sid2_ttbr()), (0x108, 0x220));
    assert_eq!((T8110.sid2_tcr(), T8110.sid2_ttbr()), (0x1008, 0x1408));
    assert_eq!(T8103.translate, 0x80);
    assert_eq!(T8110.translate, 1);
    assert_eq!(T8103.select, Some((0x34, 4)));
    assert_eq!(T8110.select, None);
    assert!(matches!(
        Model::admit(T8103, &denied(), audit(), 1_000_001),
        Err(Fault::Layout)
    ));
    let mut wrong = T8110;
    wrong.bypass = T8103.bypass;
    assert!(matches!(
        Model::admit(wrong, &denied(), audit(), 1_000_001),
        Err(Fault::Layout)
    ));
}
#[test]
fn closure_and_irq_before_every_intent_never_add_a_store() {
    for stage in STAGES.into_iter().chain([Stage::EmptyRetained]) {
        for irq in [false, true] {
            let mut f = Fixture::new();
            f.reach(stage);
            let pin = f.m.pin();
            let reserved = f.m.reserved_bytes();
            let stores = f.m.store_attempts();
            let mut a = f.fresh();
            if irq {
                a.fault = true;
            } else {
                a.closed = true;
            }
            let fault = if irq { Fault::Irq } else { Fault::Closed };
            assert_eq!(f.m.prepare(a), Err(fault));
            f.stays_failed(fault);
            assert_eq!(f.m.store_attempts(), stores);
            assert_eq!(f.m.pin(), pin);
            assert_eq!(f.m.reserved_bytes(), reserved);
        }
    }
}
#[test]
fn closure_during_each_operation_retains_and_never_retries() {
    for stage in STAGES {
        let mut f = Fixture::new();
        f.reach(stage);
        let _ = f.prepare();
        let mut a = f.fresh();
        a.closed = true;
        let c = if stage == Stage::Allocate {
            Completion::Allocated(PIN)
        } else {
            Completion::Done
        };
        assert_eq!(f.m.complete(a, c), Err(Fault::Closed));
        assert_eq!(f.m.pin(), Some(PIN));
        assert_eq!(f.m.reserved_bytes(), ROOT_BUDGET);
        f.stays_failed(Fault::Closed);
    }
}
#[test]
fn every_operation_failure_retains_first_error_and_budget() {
    for stage in STAGES {
        for fault in [
            Fault::Allocation,
            Fault::Zero,
            Fault::Publish,
            Fault::Io,
            Fault::Closed,
            Fault::Irq,
        ] {
            let mut f = Fixture::new();
            f.reach(stage);
            let i = f.prepare();
            // A returned error may follow the intended store; retain either way.
            f.effect(i);
            let a = f.fresh();
            assert_eq!(f.m.complete(a, Completion::Failed(fault)), Err(fault));
            assert_eq!(f.m.reserved_bytes(), ROOT_BUDGET);
            assert_eq!(
                f.m.pin(),
                if stage == Stage::Allocate {
                    None
                } else {
                    Some(PIN)
                }
            );
            f.stays_failed(fault);
        }
    }
}
#[test]
fn every_binding_field_and_cached_deny_metadata_is_exact() {
    for stage in STAGES {
        for field in 0..13 {
            let mut f = Fixture::new();
            f.reach(stage);
            let mut a = f.fresh();
            match field {
                0 => a.binding.principal += 1,
                1 => a.binding.resource += 1,
                2 => a.binding.slot += 1,
                3 => a.binding.deny_epoch += 1,
                4 => a.binding.session += 1,
                5 => a.binding.power_session += 1,
                6 => a.binding.source[0] ^= 1,
                7 => a.deny.epoch += 1,
                8 => a.deny.phase = 12,
                9 => a.deny.error = 1,
                10 => a.deny.irq = 1,
                11 => a.binding.deadline += 1,
                _ => a.generation -= 1,
            }
            let expected = match field {
                10 => Fault::Irq,
                12 => Fault::Stale,
                _ => Fault::Binding,
            };
            assert_eq!(f.m.prepare(a), Err(expected));
            f.stays_failed(expected);
        }
    }
}
#[test]
fn every_unchanged_word_and_bit_is_preserved() {
    for stage in STAGES {
        for index in 0..54 {
            for bit in 0..32 {
                let mut f = Fixture::new();
                f.reach(stage);
                let mut a = f.fresh();
                a.words[index] ^= 1 << bit;
                let busy_allowed = index == 14
                    && bit == 31
                    && matches!(
                        stage,
                        Stage::FlushBefore
                            | Stage::WaitBefore
                            | Stage::FlushAfter
                            | Stage::WaitAfter
                    );
                if busy_allowed {
                    assert!(f.m.prepare(a).is_ok());
                } else {
                    assert_eq!(
                        f.m.prepare(a),
                        Err(Fault::Guard),
                        "{stage:?} word{index} bit{bit}"
                    );
                    f.stays_failed(Fault::Guard);
                }
            }
        }
    }
}
#[test]
fn all_root_words_must_be_zero_no_leaf_permission_can_sneak_in() {
    for i in 0..ROOT_WORDS {
        let mut f = Fixture::new();
        f.reach(Stage::VerifyZero);
        f.prepare();
        let mut root = ZERO;
        root[i] = 1;
        let a = f.fresh();
        assert_eq!(
            f.m.complete(a, Completion::ZeroImage(&root)),
            Err(Fault::Zero)
        );
        assert_eq!(f.m.pin(), Some(PIN));
        f.stays_failed(Fault::Zero);
    }
}
#[test]
fn invalid_allocator_result_is_retained_even_when_rejected() {
    for p in [
        PinRecord { id: 0, ..PIN },
        PinRecord { bytes: 0, ..PIN },
        PinRecord {
            bytes: ROOT_BYTES * 2,
            ..PIN
        },
        PinRecord { physical: 0, ..PIN },
        PinRecord {
            physical: PIN.physical + 4096,
            ..PIN
        },
        PinRecord {
            physical: 1 << 36,
            ..PIN
        },
        PinRecord {
            physical: u64::MAX,
            ..PIN
        },
    ] {
        let mut f = Fixture::new();
        f.prepare();
        let a = f.fresh();
        assert_eq!(
            f.m.complete(a, Completion::Allocated(p)),
            Err(Fault::Allocation)
        );
        assert_eq!(f.m.pin(), Some(p));
        assert_eq!(f.m.reserved_bytes(), ROOT_BUDGET);
        f.stays_failed(Fault::Allocation);
    }
    let mut f = Fixture::new();
    f.prepare();
    let mut a = f.fresh();
    a.now += LIMIT_NS;
    assert_eq!(
        f.m.complete(a, Completion::Allocated(PIN)),
        Err(Fault::Deadline)
    );
    assert_eq!(f.m.pin(), Some(PIN));
    f.stays_failed(Fault::Deadline);
}
#[test]
fn wrong_completion_and_duplicate_attempt_poison_without_freeing() {
    for stage in STAGES {
        let mut f = Fixture::new();
        f.reach(stage);
        let i = f.prepare();
        f.effect(i);
        let a = f.fresh();
        assert_eq!(
            f.m.complete(a, Completion::Read(0xbad)),
            Err(
                if matches!(
                    stage,
                    Stage::ReadRoot | Stage::WaitBefore | Stage::WaitAfter | Stage::ReadTranslate
                ) {
                    Fault::Readback
                } else {
                    Fault::Sequence
                }
            )
        );
        f.stays_failed(f.m.fault().unwrap());
        let mut f = Fixture::new();
        f.reach(stage);
        let i = f.prepare();
        f.effect(i);
        let a = f.fresh();
        assert_eq!(f.m.prepare(a), Err(Fault::Sequence));
        f.stays_failed(Fault::Sequence);
    }
}
#[test]
fn deadline_and_clock_checks_cover_pre_and_post_operation() {
    for stage in STAGES {
        for post in [false, true] {
            for reverse in [false, true] {
                let mut f = Fixture::new();
                f.reach(stage);
                if post {
                    f.prepare();
                }
                let mut a = f.fresh();
                a.now = if reverse { 1 } else { 1000 + LIMIT_NS };
                let expected = if reverse {
                    Fault::Clock
                } else {
                    Fault::Deadline
                };
                let r = if post {
                    f.m.complete(a, Completion::Done)
                } else {
                    f.m.prepare(a).map(|_| ())
                };
                assert_eq!(r, Err(expected));
                f.stays_failed(expected);
            }
        }
    }
}
#[test]
fn flush_shorter_deadline_and_count_bound_without_clock_progress() {
    for wait in [Stage::WaitBefore, Stage::WaitAfter] {
        let mut f = Fixture::new();
        f.reach(wait);
        f.a.now += FLUSH_NS;
        let a = f.fresh();
        assert_eq!(f.m.prepare(a), Err(Fault::Deadline));
        f.stays_failed(Fault::Deadline);
        let mut f = Fixture::new();
        f.reach(wait);
        f.a.words[14] |= T8110.busy;
        let frozen = f.a.now;
        for _ in 0..MAX_POLLS {
            let mut a = f.fresh();
            a.now = frozen;
            let i = f.m.prepare(a).unwrap().unwrap();
            let c = f.effect(i);
            let mut a = f.fresh();
            a.now = frozen;
            f.m.complete(a, c).unwrap();
            f.a.now = frozen;
        }
        let a = f.fresh();
        assert_eq!(f.m.prepare(a), Err(Fault::PollLimit));
        f.stays_failed(Fault::PollLimit);
    }
}
#[test]
fn invalid_admission_cannot_allocate_or_describe_hardware_stores() {
    for bit in [0, 1, 5, 6, 21] {
        let mut a = audit();
        a.words[9] ^= 1 << bit;
        assert!(Model::admit(T8110, &denied(), a, 1000 + LIMIT_NS).is_err());
    }
    for i in 0..9 {
        let mut a = audit();
        a.words[i] &= !255;
        assert!(Model::admit(T8110, &denied(), a, 1000 + LIMIT_NS).is_err());
    }
    for i in [10, 11, 12, 13, 14, 16, 19, 20, 21, 24, 40] {
        let mut a = audit();
        a.words[i] ^= 1;
        assert!(Model::admit(T8110, &denied(), a, 1000 + LIMIT_NS).is_err());
    }
    for d in [0, 1000, 1000 + LIMIT_NS + 1, u64::MAX] {
        assert!(Model::admit(T8110, &denied(), audit(), d).is_err());
    }
    let mut a = audit();
    a.binding.source = [0; 32];
    assert!(Model::admit(T8110, &denied(), a, 1000 + LIMIT_NS).is_err());
}

#[test]
fn fresh_audit_cannot_rebase_inherited_state_after_cached_deny() {
    for i in 0..54 {
        if i == 8 {
            continue;
        }
        for bit in 0..32 {
            let mut cached = denied();
            cached[i] ^= 1 << bit;
            assert!(matches!(
                Model::admit(T8110, &cached, audit(), 1000 + LIMIT_NS),
                Err(Fault::Guard)
            ));
        }
    }
}
#[test]
fn completed_owner_loss_and_duplicate_pin_do_not_release_original() {
    let mut f = Fixture::new();
    f.reach(Stage::EmptyRetained);
    let mut a = f.fresh();
    a.closed = true;
    assert_eq!(f.m.observe(a), Err(Fault::Closed));
    let a = f.fresh();
    assert_eq!(
        f.m.complete(a, Completion::Allocated(PinRecord { id: 8, ..PIN })),
        Err(Fault::Closed)
    );
    assert_eq!(f.m.pin(), Some(PIN));
    assert_eq!(f.m.reserved_bytes(), ROOT_BUDGET);
    f.stays_failed(Fault::Closed);
}

#[test]
fn flush_deadline_covers_both_barriers_and_final_audit_without_extension() {
    let mut completed_successes = 0;
    for stage in [
        Stage::FlushBefore,
        Stage::WaitBefore,
        Stage::BarrierAfter1,
        Stage::FlushAfter,
        Stage::WaitAfter,
        Stage::BarrierAfter2,
        Stage::FinalAudit,
    ] {
        for post in [false, true] {
            for late_by in [0, 1, 1000] {
                let mut f = Fixture::new();
                let first_flush = matches!(
                    stage,
                    Stage::FlushBefore | Stage::WaitBefore | Stage::BarrierAfter1
                );
                f.reach(if first_flush {
                    Stage::BarrierBefore1
                } else {
                    Stage::BarrierBefore2
                });
                let i = f.prepare();
                let flush_deadline = f.a.now + FLUSH_NS;
                f.complete(i);
                f.reach(stage);
                if post {
                    let i = f.prepare();
                    f.effect(i);
                }
                f.a.now = flush_deadline + late_by - 1;
                let a = f.fresh();
                let r = if post {
                    f.m.complete(a, Completion::Done)
                } else {
                    f.m.prepare(a).map(|_| ())
                };
                completed_successes += usize::from(f.m.stage() == Stage::EmptyRetained);
                assert_eq!(
                    r,
                    Err(Fault::Deadline),
                    "{stage:?} post={post} late_by={late_by}"
                );
                assert!(f.a.now < 1000 + LIMIT_NS);
                assert_eq!(f.m.pin(), Some(PIN));
                f.stays_failed(Fault::Deadline);
            }
        }
    }
    assert_eq!(completed_successes, 0);

    // Both final audit boundaries still succeed strictly before the same bound.
    let mut f = Fixture::new();
    f.reach(Stage::BarrierBefore2);
    let i = f.prepare();
    let flush_deadline = f.a.now + FLUSH_NS;
    f.complete(i);
    f.reach(Stage::FinalAudit);
    f.a.now = flush_deadline - 3;
    assert_eq!(f.prepare(), Intent::FinalAudit);
    f.complete(Intent::FinalAudit);
    assert_eq!(f.a.now, flush_deadline - 1);
    assert_eq!(f.m.stage(), Stage::EmptyRetained);
    assert_eq!(f.m.pin(), Some(PIN));
}

#[test]
fn delayed_allocation_identity_is_retained_after_observed_closure() {
    let mut f = Fixture::new();
    f.prepare();
    let mut a = f.fresh();
    a.closed = true;
    assert_eq!(f.m.observe(a), Err(Fault::Closed));
    let a = f.fresh();
    assert_eq!(
        f.m.complete(a, Completion::Allocated(PIN)),
        Err(Fault::Closed)
    );
    assert_eq!(f.m.pin(), Some(PIN));
    assert_eq!(f.m.reserved_bytes(), ROOT_BUDGET);
    assert_eq!(f.m.store_attempts(), 0);
    f.stays_failed(Fault::Closed);
}
#[test]
fn exact_address_budget_and_binding_boundaries() {
    for p in [
        PinRecord {
            physical: ROOT_BYTES,
            ..PIN
        },
        PinRecord {
            physical: (1 << 36) - ROOT_BYTES,
            ..PIN
        },
    ] {
        let mut f = Fixture::new();
        f.prepare();
        let a = f.fresh();
        f.m.complete(a, Completion::Allocated(p)).unwrap();
        f.reach(Stage::InstallRoot);
        assert_eq!(
            f.prepare(),
            Intent::InstallSid2Root {
                encoded: (p.physical >> 12) as u32 | 1
            }
        );
    }
    for field in 0..8 {
        let mut a = audit();
        match field {
            0 => a.binding.principal = 0,
            1 => a.binding.resource = 0,
            2 => a.binding.slot = 0,
            3 => a.binding.deny_epoch = 0,
            4 => a.binding.session = 0,
            5 => a.binding.power_session = 0,
            6 => a.binding.deadline = 0,
            _ => a.binding.source = [0; 32],
        }
        assert!(matches!(
            Model::admit(T8110, &denied(), a, 1000 + LIMIT_NS),
            Err(Fault::Binding)
        ));
    }
}

#[test]
fn operation_error_precedes_postcheck_but_cannot_replace_an_observed_fault() {
    for stage in STAGES {
        let mut f = Fixture::new();
        f.reach(stage);
        f.prepare();
        let mut a = f.fresh();
        a.now += LIMIT_NS;
        a.words[9] ^= 1;
        assert_eq!(
            f.m.complete(a, Completion::Failed(Fault::Io)),
            Err(Fault::Io)
        );
        f.stays_failed(Fault::Io);
        let mut f = Fixture::new();
        f.reach(stage);
        f.prepare();
        let mut a = f.fresh();
        a.closed = true;
        assert_eq!(f.m.observe(a), Err(Fault::Closed));
        let a = f.fresh();
        assert_eq!(
            f.m.complete(a, Completion::Failed(Fault::Io)),
            Err(Fault::Closed)
        );
        f.stays_failed(Fault::Closed);
    }
}

#[test]
fn post_deny_predicate_binds_every_word_without_off_guard_reinterpretation() {
    use crate::post_deny_guard::{Fault, post_deny};
    assert_eq!(post_deny(&denied(), &image()), Ok(()));
    assert_eq!(post_deny(&denied(), &denied()), Err(Fault::Guard));
    for i in 0..54 {
        for bit in 0..32 {
            let mut sample = image();
            sample[i] ^= 1 << bit;
            if i == 8 && [8, 9].contains(&bit) {
                assert_eq!(post_deny(&denied(), &sample), Ok(()));
            } else {
                assert_eq!(
                    post_deny(&denied(), &sample),
                    Err(Fault::Guard),
                    "word{i}/bit{bit}"
                );
            }
        }
    }
    for i in 0..54 {
        if i == 8 {
            continue;
        }
        let mut cached = denied();
        cached[i] ^= 1;
        assert_eq!(post_deny(&cached, &image()), Err(Fault::Guard));
    }
}
#[test]
fn empty_bound_keeps_original_floor_and_deadline() {
    use crate::post_deny_guard::{Bound, Fault, LIMIT_NS};
    for (floor, deadline, now) in [(0, 100, 1), (10, 10, 10), (10, 10 + LIMIT_NS + 1, 10)] {
        assert!(matches!(
            Bound::new(floor, deadline, now),
            Err(Fault::Deadline)
        ));
    }
    assert!(matches!(Bound::new(10, 100, 9), Err(Fault::Clock)));
    assert!(matches!(Bound::new(10, 100, 100), Err(Fault::Deadline)));
    let mut b = Bound::new(10, 100, 10).unwrap();
    assert_eq!(b.tick(99), Ok(()));
    assert_eq!(b.tick(98), Err(Fault::Clock));
    assert_eq!(b.tick(100), Err(Fault::Deadline));
}

struct FreshBus {
    words: [u32; 54],
    now: u64,
    reads: usize,
    clocks: usize,
    fail: Option<usize>,
    late: Option<usize>,
    back: Option<usize>,
    external:Option<std::rc::Rc<std::cell::Cell<u64>>>,
}
impl FreshBus {
    fn new() -> Self {
        Self {
            words: image(),
            now: 1000,
            reads: 0,
            clocks: 0,
            fail: None,
            late: None,
            back: None,
            external:None,
        }
    }
}
impl crate::fresh::ReadIo for FreshBus {
    fn now(&mut self) -> u64 {
        self.clocks += 1;
        if let Some(clock)=&self.external{return clock.get();}
        self.now += 1;
        if self.late == Some(self.clocks) {
            self.now += 100_000_000;
        }
        if self.back == Some(self.clocks) {
            self.now = 1;
        }
        self.now
    }
    fn read(&mut self, r: crate::fresh::Register, _floor:u64, _deadline:u64) -> Result<u32, crate::empty_guard::Fault> {
        let i = (0..54).find(|&i| crate::fresh::register(i) == r).unwrap();
        self.reads += 1;
        if self.fail == Some(self.reads) {
            return Err(crate::empty_guard::Fault::Guard);
        }
        Ok(self.words[i])
    }
}
fn fresh_state() -> crate::fresh::Watermark {
    crate::fresh::Watermark::new(
        crate::empty_guard::Bound::new(1000, 100_000_100, 1000).unwrap(),
        1000,
    )
}
#[test]
fn fresh_capture_is_two_fixed_guarded_frames_with_bidirectional_watermarks() {
    let mut b = FreshBus::new();
    let mut s = fresh_state();
    let a = s.capture(&mut b, &denied(), || Ok(())).unwrap();
    assert_eq!(a.loads, 944);
    assert_eq!(a.words, image());
    assert_eq!(a.generation, 1);
    assert_eq!(a.previous_end, 1000);
    assert!(a.started >= a.previous_end && a.finished >= a.started);
    let c = s.capture(&mut b, &denied(), || Ok(())).unwrap();
    assert_eq!(c.generation, 2);
    assert_eq!(c.previous_end, a.finished);
    assert!(c.started >= a.finished);
    let reads = b.reads;
    assert!(s.capture(&mut b, &denied(), || Ok(())).is_err());
    assert_eq!(b.reads, reads);
}
#[test]
fn fresh_capture_every_load_and_clock_failure_is_sticky_without_retry() {
    use crate::empty_guard::Fault;
    for at in 1..=944 {
        let mut b = FreshBus::new();
        b.fail = Some(at);
        let mut s = fresh_state();
        assert_eq!(
            s.capture(&mut b, &denied(), || Ok(())).unwrap_err(),
            Fault::Guard
        );
        let reads = b.reads;
        assert!(s.capture(&mut b, &denied(), || Ok(())).is_err());
        assert_eq!(b.reads, reads);
    }
    for at in 1..=3780 {
        for reverse in [false, true] {
            let mut b = FreshBus::new();
            if reverse {
                b.back = Some(at);
            } else {
                b.late = Some(at);
            }
            let mut s = fresh_state();
            assert_eq!(
                s.capture(&mut b, &denied(), || Ok(())).unwrap_err(),
                if reverse {
                    Fault::Clock
                } else {
                    Fault::Deadline
                }
            );
            let reads = b.reads;
            assert!(s.capture(&mut b, &denied(), || Ok(())).is_err());
            assert_eq!(b.reads, reads);
        }
    }
}
#[test]
fn fresh_capture_every_word_change_and_observed_closure_stops_reads() {
    use crate::empty_guard::Fault;
    for i in 0..54 {
        let mut b = FreshBus::new();
        b.words[i] ^= 1;
        let mut s = fresh_state();
        assert!(s.capture(&mut b, &denied(), || Ok(())).is_err(), "word{i}");
    }
    let mut normal = FreshBus::new();
    let mut calls = 0;
    fresh_state()
        .capture(&mut normal, &denied(), || {
            calls += 1;
            Ok(())
        })
        .unwrap();
    for at in 1..=calls {
        let mut b = FreshBus::new();
        let mut count = 0;
        let mut s = fresh_state();
        assert_eq!(
            s.capture(&mut b, &denied(), || {
                count += 1;
                if count == at {
                    Err(Fault::Closed)
                } else {
                    Ok(())
                }
            })
            .unwrap_err(),
            Fault::Closed
        );
        let reads = b.reads;
        assert!(s.capture(&mut b, &denied(), || Ok(())).is_err());
        assert_eq!(b.reads, reads);
    }
}

#[test]
fn fresh_deadline_crossing_only_inside_final_liveness_check_has_zero_loads(){
    let clock=std::rc::Rc::new(std::cell::Cell::new(1000));let mut b=FreshBus::new();b.external=Some(clock.clone());
    let mut live=0;let result=fresh_state().capture(&mut b,&denied(),||{live+=1;if live==4 {clock.set(100_000_100);}Ok(())});
    assert_eq!(result,Err(crate::empty_guard::Fault::Deadline));assert_eq!(b.reads,0);
}
