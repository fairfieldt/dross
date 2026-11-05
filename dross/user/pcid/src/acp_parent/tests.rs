extern crate std;
use super::*;
use std::{collections::BTreeMap, vec::Vec};
struct Fake {
    config: BTreeMap<u16, [u8; 4096]>,
    reads: Vec<(u16, u16, u8)>,
    now: u64,
    tick: u64,
    change: Option<(u16, u16, u8, usize, u32)>,
}
impl Fake {
    fn new() -> Self {
        let mut s = Self {
            config: BTreeMap::new(),
            reads: Vec::new(),
            now: 1000,
            tick: 100,
            change: None,
        };
        s.config
            .insert(PARENT, *include_bytes!("stock0041-config.bin"));
        s.config.insert(
            LEAF,
            *include_bytes!("../../../deck-acpcheck/tests/data/stock0405-config.bin"),
        );
        for (at, width, value) in [
            (4, 2, 0),
            (6, 2, 0x10),
            (0x54, 2, 8),
            (0xa2, 2, 0x80),
            (0x6e, 2, 0),
        ] {
            s.put(LEAF, at, width, value);
        }
        // Another enumerated root port, outside bus4. Only header/routing read.
        s.config.insert(0xa, [0; 4096]);
        for (at, width, value) in [
            (0, 4, 0x1647_1022),
            (8, 4, 0x0604_0000),
            (14, 1, 0x81),
            (0x18, 4, 0x0001_0100),
        ] {
            s.put(0xa, at, width, value);
        }
        s
    }
    fn put(&mut self, bdf: u16, at: u16, width: u8, v: u32) {
        self.config.get_mut(&bdf).unwrap()[at as usize..at as usize + width as usize]
            .copy_from_slice(&v.to_le_bytes()[..width as usize]);
    }
    fn command(&mut self, phase: u32) {
        self.put(
            LEAF,
            4,
            2,
            match phase {
                1 => 0,
                2 => 0x400,
                _ => 0x402,
            },
        );
    }
}
impl Host for Fake {
    fn now_ns(&mut self) -> u64 {
        let n = self.now;
        self.now = self.now.saturating_add(self.tick);
        n
    }
    fn read(&mut self, bdf: u16, at: u16, width: u8) -> u32 {
        self.reads.push((bdf, at, width));
        if let Some((db, da, dw, left, value)) = &mut self.change
            && (*db, *da, *dw) == (bdf, at, width)
        {
            *left -= 1;
            if *left == 0 {
                let v = *value;
                self.change = None;
                self.put(bdf, at, width, v);
            }
        }
        let Some(c) = self.config.get(&bdf) else {
            return u32::MAX;
        };
        let mut v = [0; 4];
        v[..width as usize].copy_from_slice(&c[at as usize..at as usize + width as usize]);
        u32::from_le_bytes(v)
    }
}
fn bridges() -> [Bridge; 2] {
    [
        Bridge {
            bdf: 0xa,
            id: 0x1647_1022,
            class: 0x060400,
        },
        Bridge {
            bdf: PARENT,
            id: 0x1648_1022,
            class: 0x060400,
        },
    ]
}
fn context(b: &[Bridge]) -> Context<'_> {
    let mut info = Leaf {
        bdf: LEAF,
        id: 0x15e2_1022,
        class: 0x048000,
        ..Leaf::default()
    };
    info.bars[0] = Bar {
        phys: 0x80380000,
        size: 0x40000,
        flags: 0,
    };
    Context {
        client: 3,
        owner: Some(3),
        domain: None,
        irq_count: 0,
        running: true,
        power_epoch: 0,
        saved_count: 0,
        first_bus: 0,
        last_bus: 6,
        leaf: Some(info),
        bridges: b,
    }
}
fn req(phase: u32) -> Request {
    Request {
        phase,
        nonce: 0x8c43,
        sequence: phase as u64,
    }
}
fn call(o: &mut Observer, f: &mut Fake, c: &Context<'_>, phase: u32) -> Reply {
    Reply::decode(&o.route(f, c, &req(phase).encode(), 0).unwrap(), 0).unwrap()
}
#[test]
fn actual_captured_parent_layout_four_fresh_phases_and_wire_correlation() {
    let b = bridges();
    let c = context(&b);
    let mut f = Fake::new();
    let mut o = Observer::default();
    let mut last_end = 0;
    for phase in 1..=4 {
        f.command(phase);
        let before = f.reads.len();
        let r = call(&mut o, &mut f, &c, phase);
        assert!(r.accepts(req(phase)), "phase{phase}: {:?}", r.error);
        assert!(r.start_ns > last_end);
        last_end = r.end_ns;
        assert!(f.reads.len() > before);
        assert_eq!(r.bridge_count, 2);
        assert_eq!(
            r.first[READS.iter().position(|&(at, _)| at == 0x20).unwrap()],
            0x80308000
        );
    }
    // No replayed snapshot may masquerade as a fresh phase receipt.
    let before = f.reads.len();
    let r = call(&mut o, &mut f, &c, 4);
    assert_eq!(r.error.unwrap().error, Error::Sequence);
    assert_eq!(before, f.reads.len());
}
#[test]
fn native_route_discriminant_preserves_all_existing_pci_and_power_requests() {
    let b = bridges();
    let c = context(&b);
    let mut f = Fake::new();
    let mut o = Observer::default();
    for op in 1..=10 {
        let mut r = [0; 32];
        r[..4].copy_from_slice(&(op as u32).to_le_bytes());
        r[4..8].copy_from_slice(&(LEAF as u32).to_le_bytes());
        assert!(o.route(&mut f, &c, &r, 0).is_none());
    }
    let mut ppm = [0; 16];
    ppm[..4].copy_from_slice(b"PPM1");
    ppm[4] = 4;
    assert!(o.route(&mut f, &c, &ppm, 0).is_none());
    assert!(f.reads.is_empty());
    assert!(call(&mut o, &mut f, &c, 1).accepts(req(1)));
}
#[test]
fn only_actual_current_owner_with_no_domain_or_irqs_can_sample() {
    let b = bridges();
    for kind in 0..6 {
        let mut c = context(&b);
        match kind {
            0 => c.owner = None,
            1 => c.owner = Some(4),
            2 => c.client = 64,
            3 => c.domain = Some(90),
            4 => c.irq_count = 1,
            _ => c.leaf = None,
        }
        let mut f = Fake::new();
        let mut o = Observer::default();
        assert!(call(&mut o, &mut f, &c, 1).error.is_some());
        assert!(f.reads.is_empty());
    }
    // Unrelated client refusal cannot poison the genuine owner slot.
    let mut c = context(&b);
    c.client = 4;
    let mut f = Fake::new();
    let mut o = Observer::default();
    assert_eq!(
        call(&mut o, &mut f, &c, 1).error.unwrap().error,
        Error::Owner
    );
    c.client = 3;
    assert!(call(&mut o, &mut f, &c, 1).accepts(req(1)));
}
#[test]
fn cold_state_requires_running_epoch0_and_no_saved_cycle_before_any_reads() {
    let b = bridges();
    for kind in 0..3 {
        let mut c = context(&b);
        match kind {
            0 => c.running = false,
            1 => c.power_epoch = 1,
            _ => c.saved_count = 2,
        }
        let mut f = Fake::new();
        let mut o = Observer::default();
        assert_eq!(
            call(&mut o, &mut f, &c, 1).error.unwrap().error,
            Error::Cold
        );
        assert!(f.reads.is_empty());
        assert_eq!(c.running, kind != 0);
    }
}
#[test]
fn malformed_frames_handles_and_sequences_are_local_terminal_refusals() {
    let b = bridges();
    let c = context(&b);
    for kind in 0..9 {
        let mut bytes = req(1).encode().to_vec();
        let mut handles = 0;
        match kind {
            0 => bytes.pop().map(|_| ()).unwrap(),
            1 => bytes.push(0),
            2 => bytes[24] = 1,
            3 => bytes[8..16].fill(0),
            4 => bytes[16..24].fill(0),
            5 => bytes[4] = 5,
            6 => bytes = req(2).encode().to_vec(),
            7 => bytes[16] = 2,
            _ => handles = 1,
        }
        let mut f = Fake::new();
        let mut o = Observer::default();
        let r = Reply::decode(&o.route(&mut f, &c, &bytes, handles).unwrap(), 0).unwrap();
        assert!(r.error.is_some());
        assert!(f.reads.is_empty());
        assert_eq!(
            call(&mut o, &mut f, &c, 1).error.unwrap().error,
            Error::Sequence
        );
        assert!(f.reads.is_empty());
    }
    let mut f = Fake::new();
    let mut o = Observer::default();
    call(&mut o, &mut f, &c, 1);
    f.command(2);
    let mut changed = req(2);
    changed.nonce += 1;
    let reads = f.reads.len();
    assert!(
        Reply::decode(&o.route(&mut f, &c, &changed.encode(), 0).unwrap(), 0)
            .unwrap()
            .error
            .is_some()
    );
    assert_eq!(reads, f.reads.len());
}
#[test]
fn changed_or_missing_leaf_identity_bar_capability_and_phase_refuse() {
    let b = bridges();
    let c = context(&b);
    for (at, width, v) in [
        (0, 4, 0xffff_ffff),
        (8, 4, 0x0480_0051),
        (14, 1, 0),
        (0x2c, 4, 0),
        (0x10, 4, 0x803c0000),
        (0x14, 4, 1),
        (0x34, 1, 0x44),
        (0x50, 2, 0x6801),
        (0xa2, 2, 0x81),
        (0x54, 2, 0xb),
        (4, 2, 0x400),
        (6, 2, 0x18),
        (0x6e, 2, 0x20),
        (0x76, 2, 0x800),
    ] {
        let mut f = Fake::new();
        f.put(LEAF, at, width, v);
        assert!(
            call(&mut Observer::default(), &mut f, &c, 1)
                .error
                .is_some(),
            "leaf{at:x}"
        );
    }
    for kind in 0..5 {
        let mut c = context(&b);
        let info = c.leaf.as_mut().unwrap();
        match kind {
            0 => info.bars[0].size -= 1,
            1 => info.bars[0].flags = 4,
            2 => info.bars[0].phys = 0,
            3 => info.bars[0].phys = 0xffff_0000,
            _ => info.bars[1].size = 4096,
        }
        let mut f = Fake::new();
        assert!(
            call(&mut Observer::default(), &mut f, &c, 1)
                .error
                .is_some()
        );
        assert!(f.reads.is_empty());
    }
}
#[test]
fn parent_unknown_layout_d3_decode_irq_errors_training_and_link_down_refuse() {
    let b = bridges();
    let c = context(&b);
    for (at, width, v) in [
        (0, 4, 0),
        (8, 4, 0x0604_0001),
        (14, 1, 1),
        (0x34, 1, 0x48),
        (0x50, 2, 0x6001),
        (0x58, 2, 0xa005),
        (0xa0, 2, 0),
        (0xc0, 2, 0xa00d),
        (0xc4, 4, 0),
        (0x52, 2, 3),
        (0x54, 2, 3),
        (0x5a, 2, 0x52),
        (4, 2, 0x405),
        (6, 2, 0x8010),
        (0x1e, 2, 0x2000),
        (0x62, 2, 0x20),
        (0x3e, 2, 0x42),
        (0x68, 2, 0x50),
        (0x6a, 2, 0x3903),
        (0x6a, 2, 0x1103),
        (0x6a, 2, 0x3100),
        (0x6a, 2, 0x3003),
        (0x6a, 2, 0x3113),
        (0x6a, 2, 0x3104),
        (0x64, 4, 0x00600d03),
    ] {
        let mut f = Fake::new();
        f.put(PARENT, at, width, v);
        assert!(
            call(&mut Observer::default(), &mut f, &c, 1)
                .error
                .is_some(),
            "parent{at:x}={v:x}"
        );
    }
}
#[test]
fn wrong_disabled_short_prefetch_only_or_invalid_type_window_refuses() {
    let b = bridges();
    let c = context(&b);
    for window in [
        0x8020_8000,
        0x8000_8030,
        0x8030_8040,
        0x8030_8001,
        0x8031_8000,
    ] {
        let mut f = Fake::new();
        f.put(PARENT, 0x20, 4, window);
        assert_eq!(
            call(&mut Observer::default(), &mut f, &c, 1)
                .error
                .unwrap()
                .error,
            Error::Decode
        );
    }
    // Actual 1MiB window granularity: assignment can be valid elsewhere only
    // if its live BAR and full40000 extent also match the retained Info.
    let mut c = context(&b);
    c.leaf.as_mut().unwrap().bars[0].phys = 0x803c0000;
    let mut f = Fake::new();
    f.put(LEAF, 0x10, 4, 0x803c0000);
    assert!(call(&mut Observer::default(), &mut f, &c, 1).accepts(req(1)));
}
#[test]
fn roster_missing_hidden_changed_ambiguous_or_renumbered_refuses() {
    for kind in 0..8 {
        let mut b = bridges().to_vec();
        let mut f = Fake::new();
        match kind {
            0 => {
                b.pop();
            }
            1 => {
                b.push(b[0]);
            }
            2 => f.put(0xa, 0, 4, u32::MAX),
            3 => f.put(0xa, 14, 1, 0),
            4 => f.put(0xa, 0x18, 4, 0x0004_0400),
            5 => f.put(PARENT, 0x18, 4, 0x0005_0400),
            6 => f.put(0xa, 0x18, 4, 0x0000_0000),
            _ => b.resize(MAX_BRIDGES + 1, b[0]),
        }
        let c = context(&b);
        assert!(
            call(&mut Observer::default(), &mut f, &c, 1)
                .error
                .is_some()
        );
    }
    for kind in 0..2 {
        let b = bridges();
        let mut c = context(&b);
        if kind == 0 {
            c.first_bus = 1
        } else {
            c.last_bus = 3
        }
        let mut f = Fake::new();
        assert!(
            call(&mut Observer::default(), &mut f, &c, 1)
                .error
                .is_some()
        );
    }
}
#[test]
fn first_last_parent_routing_and_leaf_guard_changes_never_publish_success() {
    let b = bridges();
    let c = context(&b);
    for change in [
        (PARENT, 0x20, 4, 2, 0x8030_8010),
        (PARENT, 0x54, 2, 2, 8),
        (0xa, 0x18, 4, 2, 0x0002_0200),
        (LEAF, 0x10, 4, 2, 0x803c0000),
    ] {
        let mut f = Fake::new();
        f.change = Some(change);
        assert!(
            call(&mut Observer::default(), &mut f, &c, 1)
                .error
                .is_some()
        );
    }
}
#[test]
fn provider_deadline_and_clock_regression_stop_without_cleanup_or_replay() {
    let b = bridges();
    let c = context(&b);
    let mut f = Fake::new();
    f.tick = SAMPLE_NS;
    let mut o = Observer::default();
    assert_eq!(
        call(&mut o, &mut f, &c, 1).error.unwrap().error,
        Error::Deadline
    );
    assert!(f.reads.is_empty());
    assert_eq!(
        call(&mut o, &mut f, &c, 1).error.unwrap().error,
        Error::Sequence
    );
    struct ClockBack(Fake, usize);
    impl Host for ClockBack {
        fn now_ns(&mut self) -> u64 {
            self.1 += 1;
            if self.1 < 3 { 100 } else { 1 }
        }
        fn read(&mut self, b: u16, a: u16, w: u8) -> u32 {
            self.0.read(b, a, w)
        }
    }
    let mut f = ClockBack(Fake::new(), 0);
    let r = Reply::decode(
        &Observer::default()
            .route(&mut f, &c, &req(1).encode(), 0)
            .unwrap(),
        0,
    )
    .unwrap();
    assert_eq!(r.error.unwrap().error, Error::Deadline);
    let mut f = Fake::new();
    f.now = u64::MAX - SAMPLE_NS + 1;
    assert_eq!(
        call(&mut Observer::default(), &mut f, &c, 1)
            .error
            .unwrap()
            .error,
        Error::Deadline
    );
    assert!(f.reads.is_empty());
}
#[test]
fn lost_reply_delivery_and_changed_owner_cannot_advance_observer() {
    let b = bridges();
    let mut c = context(&b);
    let mut f = Fake::new();
    let mut o = Observer::default();
    assert!(call(&mut o, &mut f, &c, 1).accepts(req(1)));
    o.delivery_failed(4);
    f.command(2); // unrelated rejected reply is local too.
    assert!(call(&mut o, &mut f, &c, 2).accepts(req(2)));
    o.delivery_failed(3);
    f.command(3);
    let reads = f.reads.len();
    assert_eq!(
        call(&mut o, &mut f, &c, 3).error.unwrap().error,
        Error::Sequence
    );
    assert_eq!(reads, f.reads.len());
    c.owner = Some(4);
    c.client = 4;
    assert_eq!(
        call(&mut o, &mut f, &c, 1).error.unwrap().error,
        Error::Owner
    );
    assert_eq!(reads, f.reads.len());
}
#[test]
fn same_client_owner_or_resource_refusal_is_terminal_even_if_metadata_recovers() {
    let b = bridges();
    for kind in 0..3 {
        let mut c = context(&b);
        let mut f = Fake::new();
        let mut o = Observer::default();
        assert!(call(&mut o, &mut f, &c, 1).accepts(req(1)));
        f.command(2);
        let reads = f.reads.len();
        match kind {
            0 => c.owner = None,
            1 => c.domain = Some(91),
            _ => c.irq_count = 1,
        }
        assert_eq!(
            call(&mut o, &mut f, &c, 2).error.unwrap().error,
            Error::Owner
        );
        c.owner = Some(c.client);
        c.domain = None;
        c.irq_count = 0;
        assert_eq!(
            call(&mut o, &mut f, &c, 2).error.unwrap().error,
            Error::Sequence
        );
        assert_eq!(reads, f.reads.len());
    }
}
#[test]
fn valid_but_changed_cross_phase_window_or_roster_is_not_same_path_proof() {
    let b = bridges();
    let c = context(&b);
    for kind in 0..2 {
        let mut f = Fake::new();
        let mut o = Observer::default();
        assert!(call(&mut o, &mut f, &c, 1).accepts(req(1)));
        f.command(2);
        if kind == 0 {
            f.put(PARENT, 0x20, 4, 0x8030_8010);
        } else {
            f.put(0xa, 0x18, 4, 0x0002_0200);
        }
        assert_eq!(
            call(&mut o, &mut f, &c, 2).error.unwrap().error,
            Error::Changed
        );
    }
}
#[test]
fn only_whitelisted_standard_config_fields_are_ever_read() {
    let b = bridges();
    let c = context(&b);
    let mut f = Fake::new();
    assert!(call(&mut Observer::default(), &mut f, &c, 1).accepts(req(1)));
    for &(bdf, at, width) in &f.reads {
        if bdf == PARENT {
            assert!(READS.contains(&(at, width)));
        } else if bdf == 0xa {
            assert!([(0, 4), (8, 4), (14, 1), (0x18, 4)].contains(&(at, width)));
        } else {
            assert_eq!(bdf, LEAF);
            assert!(
                [
                    (0, 4),
                    (8, 4),
                    (14, 1),
                    (0x2c, 4),
                    (0x10, 4),
                    (0x14, 4),
                    (0x18, 4),
                    (0x1c, 4),
                    (0x20, 4),
                    (0x24, 4),
                    (0x34, 1),
                    (0x48, 2),
                    (0x4a, 1),
                    (0x50, 2),
                    (0x52, 2),
                    (0x64, 2),
                    (0x66, 2),
                    (0xa0, 2),
                    (0xa2, 2),
                    (0x54, 2),
                    (4, 2),
                    (6, 2),
                    (0x6e, 2),
                    (0x76, 2),
                ]
                .contains(&(at, width))
            );
        }
    }
}
#[test]
fn reply_codec_rejects_handles_truncation_oversize_reserved_identity_and_status() {
    let b = bridges();
    let c = context(&b);
    let mut f = Fake::new();
    let r = call(&mut Observer::default(), &mut f, &c, 1);
    let bytes = r.encode();
    assert!(Reply::decode(&bytes, 1).is_none());
    assert!(Reply::decode(&bytes[..271], 0).is_none());
    let mut longer = bytes.to_vec();
    longer.push(0);
    assert!(Reply::decode(&longer, 0).is_none());
    for at in [0, 76, 78, 84, 86, 95] {
        let mut bad = bytes;
        bad[at] ^= 1;
        assert!(Reply::decode(&bad, 0).is_none());
    }
    let mut bad = bytes;
    bad[24..28].copy_from_slice(&(-99i32).to_le_bytes());
    assert!(Reply::decode(&bad, 0).is_none());
    let mut nonce = req(1);
    nonce.nonce += 1;
    assert!(!r.accepts(nonce));
    let mut seq = req(1);
    seq.sequence += 1;
    assert!(!r.accepts(seq));
    let mut phase = req(1);
    phase.phase = 2;
    assert!(!r.accepts(phase));
    // Matching first/last fields cannot launder an invalid positive receipt.
    for kind in 0..5 {
        let mut invalid = r;
        match kind {
            0 => {
                invalid.first[3] &= !2;
                invalid.last = invalid.first;
            }
            1 => invalid.power_epoch = 1,
            2 => invalid.saved_count = 1,
            3 => invalid.running = false,
            _ => invalid.bar_start = 0x80400000,
        }
        assert!(Reply::decode(&invalid.encode(), 0).is_none());
    }
}
