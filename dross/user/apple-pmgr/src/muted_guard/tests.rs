extern crate std;
use super::*;
use apple_sio_admac_deny_probe::model::image;
use std::vec::Vec;
fn binding() -> Binding {
    Binding {
        boot: 7,
        deny_epoch: 1,
        pmgr_session: 1,
        kernel_source: [1; 32],
        pmgr_source: [1; 32],
    }
}
struct Fake {
    v: [u32; 54],
    time: u64,
    calls: usize,
    fail: usize,
    late: usize,
    reverse: usize,
    status_mutation: Option<fn(&mut abi::Snapshot)>,
    bad_status: bool,
    closed: bool,
    mutate: Option<usize>,
    reads: Vec<(u16, u16)>,
}
impl Fake {
    fn new() -> Self {
        let mut v = image();
        v[14] = 0x102;
        v[21] = 4;
        v[24] = 0;
        Self {
            v,
            time: 1000,
            calls: 0,
            fail: 0,
            late: 0,
            reverse: 0,
            status_mutation: None,
            bad_status: false,
            closed: false,
            mutate: None,
            reads: Vec::new(),
        }
    }
    fn event(&mut self) -> Result<(), Fault> {
        self.calls += 1;
        self.time += 1;
        if self.calls == self.late {
            self.time += admac_muted_plan::LIMIT_NS;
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
impl SourceIo for Fake {
    fn now(&mut self) -> Result<u64, Fault> {
        self.event()?;
        Ok(self.time)
    }
    fn peer_live(&mut self) -> Result<(), Fault> {
        self.event()?;
        if self.closed {
            Err(Fault::Closed)
        } else {
            Ok(())
        }
    }
    fn snapshot(&mut self, e: u64) -> Result<abi::Snapshot, Fault> {
        self.event()?;
        assert_eq!(e, 1);
        let mut observed = image();
        observed[14] = 0x102;
        observed[21] = 4;
        observed[24] = 0;
        let mut s = abi::Snapshot {
            version: 1,
            scope: abi::SCOPE,
            epoch: e,
            phase: if self.bad_status { 12 } else { 11 },
            started_ns: 100,
            last_ns: 500,
            deadline_ns: 1_000_000_100,
            attempted_store: 1,
            before: image(),
            observed,
            ..Default::default()
        };
        if let Some(f) = self.status_mutation {
            f(&mut s);
        }
        Ok(s)
    }
    fn load(&mut self, p: u16, o: u16) -> Result<u32, Fault> {
        self.event()?;
        self.reads.push((p, o));
        let i = match p {
            0 => [
                0x120, 0x1b0, 0x1b8, 0x208, 0x210, 0x218, 0x2b0, 0x1c0, 0x2a8,
            ]
            .iter()
            .position(|x| *x == o)
            .unwrap(),
            1 => {
                assert_eq!(o, 352);
                9
            }
            6 => {
                10 + [
                    0, 4, 8, 12, 0x80, 0x100, 0x104, 0x170, 0x174, 0x200, 0x208, 0xc00,
                ]
                .iter()
                .position(|x| *x == o)
                .unwrap()
            }
            7 if o < 0x400 => 22 + o as usize / 4,
            7 => 38 + (o as usize - 0x400) / 4,
            2 => {
                assert!([0x94, 0x98].contains(&o));
                return Ok(65536);
            }
            _ => panic!("unexpected page"),
        };
        Ok(self.v[i] ^ if self.mutate == Some(i) { 1 } else { 0 })
    }
}
fn guard() -> LiveGuard<Fake> {
    let mut g = LiveGuard::new(Fake::new(), image(), binding(), 1000);
    g.arm(3, 100_000_000).unwrap();
    g
}
#[test]
fn exact_production_guard_reads_fresh_hardware_instead_of_cached_query() {
    let mut g = guard();
    let r = g.fresh().unwrap();
    assert_eq!(r.image, g.io.v);
    assert!(r.started <= r.finished);
    assert_eq!(r.binding.pmgr_session, 3);
    assert!(g.io.reads.contains(&(7, 0x408)));
    assert!(g.io.reads.iter().all(|(p, _)| *p <= 7));
    let mut g = guard();
    g.io.v[24] = 0x106;
    assert!(g.fresh().is_err()); // cached Snapshot still says denied
    let mut g = guard();
    g.prepare_store().unwrap();
    g.io.v[8] = 255;
    assert!(g.fresh().is_ok());
    assert_eq!(g.sizes(0x94), Ok(65536));
    assert_eq!(g.prepare_store(), Err(Fault::Reused));
    assert_eq!(g.sizes(0x1010), Err(Fault::Closed));
}
#[test]
fn every_production_guard_operation_failure_lateness_and_clock_reversal_is_sticky() {
    let mut baseline = guard();
    baseline.fresh().unwrap();
    for i in 2..=baseline.io.calls {
        for mode in 0..3 {
            let mut g = guard();
            match mode {
                0 => g.io.fail = i,
                1 => g.io.late = i,
                _ => g.io.reverse = i,
            };
            assert!(g.fresh().is_err(), "op {i}, mode {mode}");
            let n = g.io.calls;
            assert_eq!(g.fresh().err(), Some(Fault::Closed));
            assert_eq!(g.io.calls, n);
        }
    }
}
#[test]
fn every_raw_guard_word_bad_status_and_peer_closure_is_refused_before_store() {
    for i in 0..54 {
        let mut g = guard();
        g.io.mutate = Some(i);
        assert!(g.prepare_store().is_err(), "word {i}");
    }
    let mut g = guard();
    g.io.bad_status = true;
    assert!(g.prepare_store().is_err());
    let mut g = guard();
    g.io.closed = true;
    assert!(g.prepare_store().is_err());
    assert!(g.io.reads.is_empty());
    let mut g = guard();
    assert_eq!(g.arm(4, 10000000), Err(Fault::Reused));
    let mut g = guard();
    g.prepare_store().unwrap();
    g.io.v[8] = 15;
    assert!(g.sizes(0x94).is_err());
    assert!(!g.io.reads.iter().any(|(p, _)| *p == 2));
}

#[test]
fn actual_shared_engine_adapter_never_writes_after_final_guard_closes() {
    struct R {
        stores: usize,
    }
    impl crate::engine::Registers for R {
        fn now(&mut self) -> u64 {
            1000
        }
        fn read(&mut self, i: usize) -> Result<u32, crate::engine::Fault> {
            Ok(if i == 11 { 0x200 } else { 255 })
        }
        fn write(&mut self, i: usize, v: u32) -> Result<(), crate::engine::Fault> {
            assert_eq!((i, v), (11, 15));
            self.stores += 1;
            Ok(())
        }
        fn wait(&mut self) {}
    }
    struct Closing {
        g: LiveGuard<Fake>,
        closed: bool,
    }
    impl Guards for Closing {
        fn now(&mut self) -> Result<u64, Fault> {
            self.g.now()
        }
        fn fresh(&mut self) -> Result<Guard, Fault> {
            self.g.fresh()
        }
        fn sizes(&mut self, o: u16) -> Result<u32, Fault> {
            self.g.sizes(o)
        }
        fn prepare_store(&mut self) -> Result<(), Fault> {
            self.closed = true;
            Err(Fault::Closed)
        }
    }
    let mut c = Closing {
        g: guard(),
        closed: false,
    };
    let mut p = admac_muted_plan::Plan::new(c.g.binding, c.g.before);
    let mut e = crate::engine::Engine::new(R { stores: 0 });
    assert_eq!(
        e.muted_probe(&mut p, &mut c, 100_000_000),
        Err(Fault::Closed)
    );
    assert!(c.closed);
    assert_eq!(e.registers().stores, 0);
    assert!(e.poisoned());
    assert_eq!(
        e.ensure_on(crate::Domain::I2c1, 2000),
        Err(crate::engine::Fault::Poisoned)
    );
}

#[test]
fn every_kernel_status_field_and_cached_image_is_bound() {
    let cases: &[fn(&mut abi::Snapshot)] = &[
        |s| s.version += 1,
        |s| s.scope += 1,
        |s| s.epoch += 1,
        |s| s.phase = 12,
        |s| s.error = 1,
        |s| s.irq_seen = 1,
        |s| s.irq_at_ns = 1,
        |s| s.irq_duplicate = 1,
        |s| s.irq_source = 769,
        |s| s.attempted_store = 0,
        |s| s.started_ns = 0,
        |s| s.last_ns = 1,
        |s| s.last_ns = u64::MAX,
        |s| s.deadline_ns += 1,
        |s| s.before[9] ^= 1,
        |s| s.observed[24] = 0x106,
    ];
    for f in cases {
        let mut g = guard();
        g.io.status_mutation = Some(*f);
        assert!(g.prepare_store().is_err());
        assert!(g.io.reads.is_empty());
    }
}
#[test]
fn production_shared_engine_and_live_guard_complete_one_wake_and_snapshot() {
    use std::{cell::RefCell, rc::Rc};
    struct Shared(Rc<RefCell<Fake>>);
    impl SourceIo for Shared {
        fn now(&mut self) -> Result<u64, Fault> {
            self.0.borrow_mut().now()
        }
        fn peer_live(&mut self) -> Result<(), Fault> {
            self.0.borrow_mut().peer_live()
        }
        fn snapshot(&mut self, e: u64) -> Result<abi::Snapshot, Fault> {
            self.0.borrow_mut().snapshot(e)
        }
        fn load(&mut self, p: u16, o: u16) -> Result<u32, Fault> {
            self.0.borrow_mut().load(p, o)
        }
    }
    struct R {
        shared: Rc<RefCell<Fake>>,
        stores: Vec<(usize, u32)>,
        fail: bool,
    }
    impl crate::engine::Registers for R {
        fn now(&mut self) -> u64 {
            self.shared.borrow().time
        }
        fn read(&mut self, i: usize) -> Result<u32, crate::engine::Fault> {
            Ok(if i == 11 {
                self.shared.borrow().v[8]
            } else {
                255
            })
        }
        fn write(&mut self, i: usize, v: u32) -> Result<(), crate::engine::Fault> {
            assert_eq!((i, v), (11, 15));
            self.stores.push((i, v));
            self.shared.borrow_mut().v[8] = 255;
            if self.fail {
                Err(crate::engine::Fault::Hardware)
            } else {
                Ok(())
            }
        }
        fn wait(&mut self) {}
    }
    for fail in [false, true] {
        let raw = Rc::new(RefCell::new(Fake::new()));
        let mut g = LiveGuard::new(Shared(raw.clone()), image(), binding(), 1000);
        g.arm(3, 100_000_000).unwrap();
        let mut p = admac_muted_plan::Plan::new(g.binding, g.before);
        let mut e = crate::engine::Engine::new(R {
            shared: raw.clone(),
            stores: Vec::new(),
            fail,
        });
        let r = e.muted_probe(&mut p, &mut g, 100_000_000);
        assert_eq!(e.registers().stores, [(11, 15)]);
        if fail {
            assert_eq!(r, Err(Fault::Io));
            assert!(e.poisoned());
            assert!(raw.borrow().reads.iter().all(|(p, _)| *p != 2));
        } else {
            assert_eq!(r, Ok([65536; 2]));
            let c = g.capture();
            assert_eq!(c.before[8], 0x200);
            assert_eq!(c.after[8], 255);
            let request = crate::muted::Request {
                boot: 7,
                session: 3,
                deadline: 100_000_000,
            };
            let now = g.now().unwrap();
            let frame = crate::muted::snapshot_reply(request, 1, r, true, now, c);
            assert_eq!(
                crate::muted::decode_snapshot(&frame, 0, request, 1000, now),
                Some((
                    crate::muted::Outcome::PoweredReadOnly { sizes: [65536; 2] },
                    c
                ))
            );
        }
    }
}

#[test]
fn final_audit_crossing_only_wake_deadline_cannot_reach_actual_writer() {
    struct R {
        stores: usize,
    }
    impl crate::engine::Registers for R {
        fn now(&mut self) -> u64 {
            1000
        }
        fn read(&mut self, i: usize) -> Result<u32, crate::engine::Fault> {
            Ok(if i == 11 { 0x200 } else { 255 })
        }
        fn write(&mut self, _: usize, _: u32) -> Result<(), crate::engine::Fault> {
            self.stores += 1;
            Ok(())
        }
        fn wait(&mut self) {}
    }
    struct Delayed(LiveGuard<Fake>);
    impl Guards for Delayed {
        fn now(&mut self) -> Result<u64, Fault> {
            self.0.now()
        }
        fn fresh(&mut self) -> Result<Guard, Fault> {
            self.0.fresh()
        }
        fn sizes(&mut self, o: u16) -> Result<u32, Fault> {
            self.0.sizes(o)
        }
        fn prepare_store(&mut self) -> Result<(), Fault> {
            self.0.prepare_store()?;
            self.0.io.time += admac_muted_plan::WAKE_NS;
            Ok(())
        }
    }
    let mut g = Delayed(guard());
    let mut p = admac_muted_plan::Plan::new(g.0.binding, g.0.before);
    let mut e = crate::engine::Engine::new(R { stores: 0 });
    assert_eq!(
        e.muted_probe(&mut p, &mut g, 100_000_000),
        Err(Fault::Deadline)
    );
    assert!(g.0.io.time < 100_000_000);
    assert_eq!(e.registers().stores, 0);
    assert!(e.poisoned());
}

#[test]
fn cached_kernel_and_fresh_hardware_failures_have_distinct_bounded_diagnostics() {
    use crate::diagnostic::Site;
    let mut g = guard();
    g.io.bad_status = true;
    assert!(g.fresh().is_err());
    let d = g.diagnostic();
    assert_eq!(d.site, Site::StatusMetadata);
    assert_eq!((d.flags & 1, d.epoch, d.phase), (1, 1, 12));
    let mut g = guard();
    g.io.v[9] ^= 1;
    assert!(g.fresh().is_err());
    let d = g.diagnostic();
    assert_eq!(d.site, Site::HeaderCompare);
    assert_eq!(d.word, 10);
    assert_eq!(d.raw, d.reference ^ 1);
    let mut g = guard();
    g.io.v[24] = 0x106;
    assert!(g.fresh().is_err());
    let d = g.diagnostic();
    assert_eq!(d.site, Site::FreshAudit);
    assert_eq!((d.word, d.reference, d.raw), (25, 0, 0x106));
    assert_eq!((d.epoch, d.phase), (1, 11));
    let calls = g.io.calls;
    assert!(g.fresh().is_err());
    assert_eq!(g.io.calls, calls);
    assert_eq!(g.diagnostic(), d);
}
