// Synthetic RAM projection of actual46, not a native hardware test.
// Source observation: results/apple-m2/20261110-preflight/audio/transport-ro-1/native-1/
#[path = "../../src/platform/aarch64/sio_admac_deny/core.rs"]
mod deny;
use deny::*;

const OWNER: Principal = Principal {
    process: 7,
    incarnation: 11,
};
fn original() -> [u32; WORDS] {
    let mut r = [0; WORDS];
    r[..10].copy_from_slice(&[
        0xff, 0x0f0000ff, 0x0f0000ff, 0x2ff, 0x2ff, 0x2ff, 0xff, 0x0f0000ff, 0x200, 0x76a02,
    ]);
    r[10..22].copy_from_slice(&[
        0xbed01022, 0x31221003, 0x24200101, 0x40010, 0x100, 0x10900000, 0, 0x25040804, 0xe, 2, 2, 0,
    ]);
    r[22..38].copy_from_slice(&[
        1, 1, 0x106, 0x801, 0x301, 0x701, 1, 0x501, 0x201, 0x601, 0x901, 0xa01, 0x301, 0x301,
        0xd06, 0xd01,
    ]);
    r[38..].copy_from_slice(&[
        0, 0, 0, 0x66214, 0x8d21f0, 0x42420, 0x1e490, 0xc0e5b8, 0xc23c84, 0x275f44, 0x125320,
        0x6659d0, 0x553a8, 0x83e294, 0x310570, 0x913240,
    ]);
    r
}
fn index(read: Read) -> usize {
    match read {
        Read::Power(offset) => [
            0x120, 0x1b0, 0x1b8, 0x208, 0x210, 0x218, 0x2b0, 0x1c0, 0x2a8,
        ]
        .iter()
        .position(|&v| v == offset)
        .expect("fixed PMGR word"),
        Read::Shutdown => 9,
        Read::Dart(o) if (0x1000..0x1040).contains(&o) && o % 4 == 0 => {
            22 + (o as usize - 0x1000) / 4
        }
        Read::Dart(o) if (0x1400..0x1440).contains(&o) && o % 4 == 0 => {
            38 + (o as usize - 0x1400) / 4
        }
        Read::Dart(o) => {
            10 + [
                0, 4, 8, 12, 0x80, 0x100, 0x104, 0x170, 0x174, 0x200, 0x208, 0xc00,
            ]
            .iter()
            .position(|&v| v == o)
            .expect("fixed DART word; no DMA/codec/clock access")
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    Store(Store),
    Barrier(Barrier),
}
struct Bus<'a> {
    raw: [u32; WORDS],
    now: u64,
    calls: usize,
    fail_at: Option<usize>,
    irq_at: Option<usize>,
    latch: &'a FaultLatch,
    stores: Vec<Store>,
    barriers: Vec<Barrier>,
    events: Vec<Event>,
    latency_next: u64,
    busy: usize,
    busy_forever: bool,
    raced_enable: bool,
    change_at: Option<(usize, usize, u32)>,
    targets: Vec<usize>,
}
impl<'a> Bus<'a> {
    fn new(latch: &'a FaultLatch) -> Self {
        Self {
            raw: original(),
            now: 10,
            calls: 0,
            fail_at: None,
            irq_at: None,
            latch,
            stores: Vec::new(),
            barriers: Vec::new(),
            events: Vec::new(),
            latency_next: 0,
            busy: 0,
            busy_forever: false,
            raced_enable: false,
            change_at: None,
            targets: Vec::new(),
        }
    }
    fn end_action(&mut self) -> Result<(), ()> {
        self.now += core::mem::take(&mut self.latency_next);
        self.calls += 1;
        if let Some((at, index, value)) = self.change_at {
            if at == self.calls {
                self.raw[index] = value;
            }
        }
        if self.irq_at == Some(self.calls) {
            self.latch.record(IrqRecord {
                at_ns: self.now,
                source: 769,
                error: 0x80200001,
                address_lo: 0x1234000,
                address_hi: 8,
            });
        }
        if self.fail_at == Some(self.calls) {
            Err(())
        } else {
            Ok(())
        }
    }
}
impl Io for Bus<'_> {
    fn now(&mut self) -> u64 {
        self.now += 100;
        self.now
    }
    fn read(&mut self, r: Read) -> Result<u32, ()> {
        if matches!(r, Read::Dart(_)) {
            self.targets.push(self.calls + 1);
        }
        let i = index(r);
        if self.raced_enable && i == 21 && self.raw[24] == 0 {
            self.raw[21] = 1 << 5;
        }
        if i == 14 && !self.busy_forever && self.raw[i] & (1 << 31) != 0 {
            if self.busy == 0 {
                self.raw[i] &= !(1 << 31);
            } else {
                self.busy -= 1;
            }
        }
        let v = self.raw[i];
        self.end_action()?;
        Ok(v)
    }
    fn store(&mut self, s: Store) -> Result<(), ()> {
        self.targets.push(self.calls + 1);
        // This is an independent bus safety oracle, not a native backend.
        match s {
            Store::DenySid2 => self.raw[24] = 0,
            Store::FlushSid2 => {
                assert_eq!(self.raw[24], 0, "flush follows actual deny");
                self.raw[14] = 0x80000102;
                self.busy = 1;
            }
            Store::EnableSid2Preserving { expected } => {
                if self.raw[21] != expected {
                    return Err(());
                }
                assert_eq!(self.raw[24], 0, "never enable inherited bypass");
                self.raw[21] = expected | 4;
            }
        }
        self.stores.push(s);
        self.events.push(Event::Store(s));
        // A reached write may still return failure; no rollback is permitted.
        self.end_action()
    }
    fn barrier(&mut self, barrier: Barrier) -> Result<(), ()> {
        self.targets.push(self.calls + 1);
        self.barriers.push(barrier);
        self.events.push(Event::Barrier(barrier));
        self.end_action()
    }
}
fn claimed() -> (Engine, Epoch) {
    let mut e = Engine::new();
    let epoch = unsafe { e.claim_after_containment(OWNER, 10).unwrap() };
    (e, epoch)
}
fn finish(e: &mut Engine, epoch: Epoch, b: &mut Bus<'_>, latch: &FaultLatch) -> Result<(), Fault> {
    for _ in 0..300 {
        match e.advance(OWNER, epoch, b, latch)? {
            Phase::DenyRetained => return Ok(()),
            _ => {}
        }
    }
    panic!("CPU model did not finish")
}
#[test]
fn exact_actual46_image_has_four_stores_and_preserves_every_other_word() {
    let latch = FaultLatch::new();
    let mut b = Bus::new(&latch);
    let (mut e, epoch) = claimed();
    finish(&mut e, epoch, &mut b, &latch).unwrap();
    assert_eq!(
        b.stores,
        vec![
            Store::DenySid2,
            Store::FlushSid2,
            Store::EnableSid2Preserving { expected: 0 },
            Store::FlushSid2
        ]
    );
    assert_eq!(
        b.barriers,
        vec![
            Barrier::BeforeFlush,
            Barrier::AfterFlush,
            Barrier::BeforeFlush,
            Barrier::AfterFlush
        ]
    );
    assert_eq!(
        b.events,
        vec![
            Event::Store(Store::DenySid2),
            Event::Barrier(Barrier::BeforeFlush),
            Event::Store(Store::FlushSid2),
            Event::Barrier(Barrier::AfterFlush),
            Event::Store(Store::EnableSid2Preserving { expected: 0 }),
            Event::Barrier(Barrier::BeforeFlush),
            Event::Store(Store::FlushSid2),
            Event::Barrier(Barrier::AfterFlush)
        ]
    );
    assert_eq!(e.before(), &original());
    for i in 0..WORDS {
        if ![14, 21, 24].contains(&i) {
            assert_eq!(e.observed()[i], original()[i], "word{i}");
        }
    }
    assert!(e.attempted_store());
    assert_eq!(e.times().0, 10);
    assert!(e.times().1 < e.times().2);
    assert!(matches!(
        unsafe { e.claim_after_containment(OWNER, b.now) },
        Err(Fault::Busy)
    ));
}
#[test]
fn bad_initial_power_pin_sid_lock_enable_and_root_admission_issue_no_stores() {
    for (i, raw) in [
        (0, 0),
        (1, 0x100000ff),
        (3, 0x4ff),
        (8, 0xff),
        (9, 0x76a03),
        (10, 0),
        (13, 0x40011),
        (14, 0x80000100),
        (15, 0x80000001),
        (19, 3),
        (20, 3),
        (21, 1),
        (24, 1),
        (40, 1),
        (43, 0x12345),
    ] {
        let latch = FaultLatch::new();
        let mut b = Bus::new(&latch);
        b.raw[i] = raw;
        // Keep an initially busy command busy for this rejection case; the
        // normal RAM bus model completes pending flushes on a subsequent read.
        b.busy_forever = i == 14;
        let (mut e, epoch) = claimed();
        assert!(finish(&mut e, epoch, &mut b, &latch).is_err(), "word{i}");
        assert!(b.stores.is_empty());
        assert!(!e.attempted_store());
    }
}
#[test]
fn two_before_passes_reject_an_intervening_retained_sid_change_without_writes() {
    let latch = FaultLatch::new();
    let mut b = Bus::new(&latch);
    let (mut e, epoch) = claimed();
    while e.phase() != Phase::BeforeAgain {
        e.advance(OWNER, epoch, &mut b, &latch).unwrap();
    }
    b.raw[23] ^= 0x100;
    assert_eq!(finish(&mut e, epoch, &mut b, &latch), Err(Fault::Changed));
    assert!(b.stores.is_empty());
}
#[test]
fn every_bus_failure_retains_the_attempt_and_never_retries_or_restores() {
    let latch = FaultLatch::new();
    let mut good = Bus::new(&latch);
    let (mut e, epoch) = claimed();
    finish(&mut e, epoch, &mut good, &latch).unwrap();
    for fail in 1..=good.calls {
        let latch = FaultLatch::new();
        let mut b = Bus::new(&latch);
        b.fail_at = Some(fail);
        let (mut e, epoch) = claimed();
        assert!(
            finish(&mut e, epoch, &mut b, &latch).is_err(),
            "action{fail}"
        );
        let calls = b.calls;
        let stores = b.stores.clone();
        assert_eq!(e.phase(), Phase::FaultRetained);
        assert!(e.advance(OWNER, epoch, &mut b, &latch).is_err());
        assert_eq!(b.calls, calls);
        assert_eq!(b.stores, stores);
        if !stores.is_empty() {
            assert_eq!(b.raw[24], 0);
            assert!(e.attempted_store());
        }
    }
}
#[test]
fn irq_after_every_action_prevents_completion_without_shared_error_ack() {
    let latch = FaultLatch::new();
    let mut good = Bus::new(&latch);
    let (mut e, epoch) = claimed();
    finish(&mut e, epoch, &mut good, &latch).unwrap();
    for event in 1..=good.calls {
        let latch = FaultLatch::new();
        let mut b = Bus::new(&latch);
        b.irq_at = Some(event);
        let (mut e, epoch) = claimed();
        assert_eq!(
            finish(&mut e, epoch, &mut b, &latch),
            Err(Fault::Irq),
            "action{event}"
        );
        assert_eq!(e.phase(), Phase::FaultRetained);
        assert!(latch.receipt().is_some());
        assert_eq!(b.raw[15], original()[15]);
    }
}
#[test]
fn first_flush_timeout_never_enables_sid2() {
    let latch = FaultLatch::new();
    let mut b = Bus::new(&latch);
    let (mut e, epoch) = claimed();
    while e.phase() != Phase::Wait1 {
        e.advance(OWNER, epoch, &mut b, &latch).unwrap();
    }
    b.busy_forever = true;
    b.now += FLUSH_LIMIT_NS;
    assert_eq!(
        e.advance(OWNER, epoch, &mut b, &latch),
        Err(Fault::Deadline)
    );
    assert_eq!(b.raw[21], 0);
    assert_eq!(b.stores.len(), 2);
}
#[test]
fn second_flush_timeout_never_publishes_a_retained_deny_receipt() {
    let latch = FaultLatch::new();
    let mut b = Bus::new(&latch);
    let (mut e, epoch) = claimed();
    while e.phase() != Phase::Wait2 {
        e.advance(OWNER, epoch, &mut b, &latch).unwrap();
    }
    b.busy_forever = true;
    b.now += FLUSH_LIMIT_NS;
    assert_eq!(
        e.advance(OWNER, epoch, &mut b, &latch),
        Err(Fault::Deadline)
    );
    assert_eq!(b.raw[24], 0);
    assert_eq!(b.raw[21], 4);
}
#[test]
fn a_late_busy_clear_is_rejected_at_either_flush_completion() {
    for wait in [Phase::Wait1, Phase::Wait2] {
        let latch = FaultLatch::new();
        let mut b = Bus::new(&latch);
        let (mut e, epoch) = claimed();
        while e.phase() != wait {
            e.advance(OWNER, epoch, &mut b, &latch).unwrap();
        }
        b.busy = 0;
        b.latency_next = FLUSH_LIMIT_NS;
        assert_eq!(
            e.advance(OWNER, epoch, &mut b, &latch),
            Err(Fault::Deadline)
        );
        assert_eq!(e.phase(), Phase::FaultRetained);
        assert_eq!(b.raw[24], 0);
    }
}
#[test]
fn other_sid_tcr_and_ttbr_changes_are_detected_after_deny_without_restoration() {
    for sid in (0..SIDS).filter(|&s| s != 2) {
        for base in [22, 38] {
            let latch = FaultLatch::new();
            let mut b = Bus::new(&latch);
            let (mut e, epoch) = claimed();
            while e.phase() != Phase::After {
                e.advance(OWNER, epoch, &mut b, &latch).unwrap();
            }
            b.raw[base + sid] ^= 4;
            let changed = b.raw[base + sid];
            assert!(finish(&mut e, epoch, &mut b, &latch).is_err());
            assert_eq!(b.raw[base + sid], changed);
            assert_eq!(b.raw[24], 0);
        }
    }
}
#[test]
fn immediate_enable_rmw_mismatch_does_not_clobber_another_stream() {
    let latch = FaultLatch::new();
    let mut b = Bus::new(&latch);
    b.raced_enable = true;
    let (mut e, epoch) = claimed();
    assert_eq!(finish(&mut e, epoch, &mut b, &latch), Err(Fault::Changed));
    assert_eq!(b.raw[21], 1 << 5);
    assert_eq!(b.raw[24], 0);
    assert_eq!(b.stores, vec![Store::DenySid2, Store::FlushSid2]);
}
#[test]
fn owner_loss_at_every_boundary_is_permanent_and_stale_loss_is_ignored() {
    for steps in 0..180 {
        let latch = FaultLatch::new();
        let mut b = Bus::new(&latch);
        let (mut e, epoch) = claimed();
        for _ in 0..steps {
            if e.phase() == Phase::DenyRetained {
                break;
            }
            e.advance(OWNER, epoch, &mut b, &latch).unwrap();
        }
        assert!(!e.owner_lost(
            Principal {
                incarnation: 10,
                ..OWNER
            },
            epoch
        ));
        assert!(!e.owner_lost(OWNER, Epoch::from_wire(2).unwrap()));
        let calls = b.calls;
        assert!(e.owner_lost(OWNER, epoch));
        assert_eq!(
            e.advance(OWNER, epoch, &mut b, &latch),
            Err(Fault::OwnerLost)
        );
        assert_eq!(b.calls, calls);
        assert!(matches!(
            unsafe { e.claim_after_containment(OWNER, b.now) },
            Err(Fault::Busy)
        ));
    }
}
#[test]
fn wrong_epoch_or_principal_does_not_poison_the_live_transaction() {
    let latch = FaultLatch::new();
    let mut b = Bus::new(&latch);
    let (mut e, epoch) = claimed();
    assert_eq!(Epoch::from_wire(0), None);
    assert_eq!(epoch.raw(), 1);
    assert_eq!(
        e.advance(OWNER, Epoch::from_wire(2).unwrap(), &mut b, &latch),
        Err(Fault::Binding)
    );
    assert_eq!(
        e.advance(
            Principal {
                process: 8,
                ..OWNER
            },
            epoch,
            &mut b,
            &latch
        ),
        Err(Fault::Binding)
    );
    assert_eq!(b.calls, 0);
    assert_eq!(e.fault(), None);
    finish(&mut e, epoch, &mut b, &latch).unwrap();
}
#[test]
fn time_reversal_and_overall_deadline_issue_no_write() {
    for reverse in [true, false] {
        let latch = FaultLatch::new();
        let mut b = Bus::new(&latch);
        let (mut e, epoch) = claimed();
        b.now = if reverse { 0 } else { LIMIT_NS + 10 };
        if reverse {
            e.advance(OWNER, epoch, &mut b, &latch).unwrap();
            b.now = 0;
        }
        assert!(e.advance(OWNER, epoch, &mut b, &latch).is_err());
        assert!(b.stores.is_empty());
    }
}
#[test]
fn shared_fault_record_keeps_first_sid_and_marks_duplicates() {
    let latch = FaultLatch::new();
    let first = IrqRecord {
        at_ns: 50,
        source: 769,
        error: 0x80100001,
        address_lo: 0x4000,
        address_hi: 8,
    };
    latch.record(first);
    latch.record(IrqRecord {
        error: 0x80200001,
        ..first
    });
    assert_eq!(latch.receipt(), Some((first, true)));
    let mut b = Bus::new(&latch);
    let (mut e, epoch) = claimed();
    assert_eq!(finish(&mut e, epoch, &mut b, &latch), Err(Fault::Irq));
    assert_eq!(b.calls, 0);
}

#[test]
fn exact_four_params_reject_compatible_page_sid_but_other_unqualified_layouts() {
    for word in 10..14 {
        for bit in 0..32 {
            let latch = FaultLatch::new();
            let mut b = Bus::new(&latch);
            b.raw[word] ^= 1 << bit;
            let (mut e, epoch) = claimed();
            assert!(
                finish(&mut e, epoch, &mut b, &latch).is_err(),
                "PARAM{} bit{}",
                word - 10,
                bit
            );
            assert!(b.stores.is_empty());
        }
    }
}
#[test]
fn each_native_dart_action_has_fresh_pre_post_guard_even_across_advances() {
    for phase in [
        Phase::Deny,
        Phase::DenyReadback,
        Phase::Flush1,
        Phase::Wait1,
        Phase::Enable,
        Phase::Flush2,
        Phase::Wait2,
        Phase::After,
    ] {
        for (word, raw) in [(0, 0), (7, 0), (8, 0xff), (8, 0x10000200), (9, 0x76a03)] {
            let latch = FaultLatch::new();
            let mut b = Bus::new(&latch);
            let (mut e, epoch) = claimed();
            while e.phase() != phase {
                e.advance(OWNER, epoch, &mut b, &latch).unwrap();
            }
            // After starts with ten raw guard-prefix reads; advance beyond them.
            if phase == Phase::After {
                for _ in 0..10 {
                    e.advance(OWNER, epoch, &mut b, &latch).unwrap();
                }
            }
            let stores = b.stores.clone();
            let before_calls = b.calls;
            b.raw[word] = raw;
            assert_eq!(
                e.advance(OWNER, epoch, &mut b, &latch),
                Err(Fault::Guard),
                "{phase:?} word{word}"
            );
            assert_eq!(b.stores, stores);
            assert!(b.calls > before_calls);
            let calls = b.calls;
            assert!(e.advance(OWNER, epoch, &mut b, &latch).is_err());
            assert_eq!(calls, b.calls);
        }
    }
}

#[test]
fn every_target_action_postchecks_power_pin_and_off_state_before_next_action() {
    let latch = FaultLatch::new();
    let mut good = Bus::new(&latch);
    let (mut e, ep) = claimed();
    finish(&mut e, ep, &mut good, &latch).unwrap();
    for &action in &good.targets {
        for (index, value) in [(0, 0), (8, 0xff), (9, 0x76a03), (8, 0x300)] {
            let latch = FaultLatch::new();
            let mut b = Bus::new(&latch);
            let (mut e, ep) = claimed();
            b.change_at = Some((action, index, value));
            assert!(
                finish(&mut e, ep, &mut b, &latch).is_err(),
                "action{action} guard{index}"
            );
            assert_eq!(
                b.targets.last(),
                Some(&action),
                "no next target after uncertain guard"
            );
            let calls = b.calls;
            assert!(e.advance(OWNER, ep, &mut b, &latch).is_err());
            assert_eq!(calls, b.calls);
        }
    }
}

#[test]
fn every_inherited_error_mask_bit_refuses_before_any_store() {
    for mask in (0..32).map(|bit| 1u32 << bit).chain([u32::MAX]) {
        let latch = FaultLatch::new();
        let mut b = Bus::new(&latch);
        b.raw[16] = mask;
        let (mut e, epoch) = claimed();
        assert!(finish(&mut e, epoch, &mut b, &latch).is_err());
        assert!(b.stores.is_empty());
        assert!(!e.attempted_store());
        assert_eq!(b.raw[16], mask);
    }
}
