extern crate std;
use deck_acp_controlcheck::{self as control, Outcome, Partial, Registers, Trace};
use deck_acpcheck::pgfsm::{Io, Mapping, Probe, parent, request_allowed};
use deck_acpcheck::{BAR_BYTES, BDF, RPC_NS};
use deck_acpcheck::{Reply, Transport};
use dross_rt::pci::{Bar, Info, Request, op};
use std::{collections::BTreeMap, vec::Vec};

struct Backend {
    cfg: BTreeMap<u16, [u8; 4096]>,
    observer: parent::Observer,
    clock: u64,
    calls: usize,
    writes: Vec<(u16, u8, u32)>,
    phases: Vec<u32>,
    maps: usize,
    loads: usize,
    retained: usize,
    fail_at: Option<usize>,
    late_at: Option<usize>,
    handles_at: Option<usize>,
    bad_parent: Option<u32>,
    corrupt_parent: Option<u8>,
    after_first_write: Option<(u16, u8, u32)>,
    cold: bool,
    raw: u32,
    mapping: Mapping,
    late_load: bool,
    late_before_load: bool,
    quiet: bool,
    owner: bool,
    values: [u32; 3],
    trace: Trace,
    bar_loads: [usize; 4],
    field_fail: Option<usize>,
}
impl Backend {
    fn new(raw: u32) -> Self {
        let mut s = Self {
            cfg: BTreeMap::new(),
            observer: parent::Observer::default(),
            clock: 1000,
            calls: 0,
            writes: Vec::new(),
            phases: Vec::new(),
            maps: 0,
            loads: 0,
            retained: 0,
            fail_at: None,
            late_at: None,
            handles_at: None,
            bad_parent: None,
            corrupt_parent: None,
            after_first_write: None,
            cold: true,
            raw,
            mapping: Mapping {
                address: 0x1000000,
                size: BAR_BYTES,
                read_only: true,
            },
            late_load: false,
            late_before_load: false,
            quiet: false,
            owner: false,
            values: [1, 3, 0],
            trace: Trace::default(),
            bar_loads: [0; 4],
            field_fail: None,
        };
        s.cfg.insert(
            parent::PARENT,
            *include_bytes!("../../pcid/src/acp_parent/stock0041-config.bin"),
        );
        s.cfg.insert(
            BDF,
            *include_bytes!("../../deck-acpcheck/tests/data/stock0405-config.bin"),
        );
        for (at, width, v) in [
            (4, 2, 0),
            (6, 2, 0x10),
            (0x54, 2, 8),
            (0xa2, 2, 0x80),
            (0x6e, 2, 0),
        ] {
            s.put(BDF, at, width, v);
        }
        s
    }
    fn info(&self) -> Info {
        let mut i = Info {
            bdf: BDF,
            vendor: 0x1022,
            device: 0x15e2,
            class: 0x048000,
            ..Info::default()
        };
        i.bars[0] = Bar {
            phys: 0x80380000,
            size: BAR_BYTES,
            flags: 0,
        };
        i
    }
    fn put(&mut self, b: u16, at: u16, width: u8, v: u32) {
        self.cfg.get_mut(&b).unwrap()[at as usize..at as usize + width as usize]
            .copy_from_slice(&v.to_le_bytes()[..width as usize]);
    }
    fn get(&self, b: u16, at: u16, width: u8) -> u32 {
        let c = &self.cfg[&b];
        let mut v = [0; 4];
        v[..width as usize].copy_from_slice(&c[at as usize..at as usize + width as usize]);
        u32::from_le_bytes(v)
    }
}
impl parent::Host for Backend {
    fn now_ns(&mut self) -> u64 {
        self.clock += 1000;
        self.clock
    }
    fn read(&mut self, b: u16, a: u16, w: u8) -> u32 {
        self.get(b, a, w)
    }
}
impl Transport for Backend {
    fn now_ns(&mut self) -> u64 {
        parent::Host::now_ns(self)
    }
    fn retain_quiet(&mut self) -> deck_acpcheck::Result<()> {
        assert!(!self.quiet);
        self.quiet = true;
        Ok(())
    }
    fn exchange(&mut self, bytes: &[u8; 32], _deadline: u64) -> deck_acpcheck::Result<Reply> {
        assert!(self.quiet);
        assert!(request_allowed(bytes));
        self.calls += 1;
        let mut reply = if parent::is_request(bytes) {
            let request = parent::Request::decode(bytes).unwrap();
            self.phases.push(request.phase);
            if self.bad_parent == Some(request.phase) {
                self.put(parent::PARENT, 0x20, 4, 0x8020_8000);
            }
            let bridges = [parent::Bridge {
                bdf: parent::PARENT,
                id: 0x1648_1022,
                class: 0x060400,
            }];
            let info = self.info();
            let c = parent::Context {
                client: 3,
                owner: self.owner.then_some(3),
                domain: None,
                irq_count: 0,
                running: self.cold,
                power_epoch: 0,
                saved_count: 0,
                first_bus: 0,
                last_bus: 6,
                leaf: Some(parent::Leaf {
                    bdf: BDF,
                    id: 0x15e2_1022,
                    class: 0x048000,
                    bars: info.bars.map(|b| parent::Bar {
                        phys: b.phys,
                        size: b.size,
                        flags: b.flags,
                    }),
                }),
                bridges: &bridges,
            };
            let mut observer = core::mem::take(&mut self.observer);
            let output = observer.route(self, &c, bytes, 0).unwrap();
            self.observer = observer;
            let mut output = output.to_vec();
            if let Some(kind) = self.corrupt_parent {
                match kind {
                    0 => output[8] ^= 1,
                    1 => output[4] = 2,
                    2 => output[16] = 2,
                    3 => output[92] = 1,
                    4 => output[24..28].copy_from_slice(&(-99i32).to_le_bytes()),
                    5 => output[88] = 1,
                    6 => {
                        output[32..40].copy_from_slice(&1u64.to_le_bytes());
                        output[40..48].copy_from_slice(&2u64.to_le_bytes());
                    }
                    7 => {
                        output.pop();
                    }
                    _ => output.push(0),
                }
            }
            Reply {
                bytes: output,
                handles: 0,
            }
        } else {
            let r = Request::decode(bytes).unwrap();
            let (value, payload, handles) = match r.op {
                op::LIST => (1, self.info().encode(), 0),
                op::OPEN => {
                    assert_eq!(r.bdf, BDF as u32);
                    self.owner = true;
                    (0, self.info().encode(), 0)
                }
                op::CONFIG_READ => {
                    assert!(self.owner);
                    assert_eq!(r.bdf, BDF as u32);
                    (self.get(BDF, r.a as u16, r.b as u8) as u64, Vec::new(), 0)
                }
                op::CONFIG_WRITE => {
                    assert!(self.owner);
                    assert_eq!((r.bdf, r.a, r.b), (BDF as u32, 4, 2));
                    assert_eq!(r.c, if self.writes.is_empty() { 0x400 } else { 0x402 });
                    assert!(self.writes.len() < 2);
                    self.writes.push((4, 2, r.c as u32));
                    self.put(BDF, 4, 2, r.c as u32);
                    if self.writes.len() == 1
                        && let Some((at, width, value)) = self.after_first_write
                    {
                        self.put(BDF, at, width, value);
                    }
                    (0, Vec::new(), 0)
                }
                op::MAP_BAR => {
                    assert_eq!((r.bdf, r.a, r.b, r.c), (BDF as u32, 0, 0, 0));
                    self.maps += 1;
                    assert_eq!(self.get(BDF, 4, 2), 0x402);
                    (0, Vec::new(), 1)
                }
                _ => panic!("unapproved PCI operation"),
            };
            Reply {
                bytes: dross_rt::pci::reply(Ok(value), &payload),
                handles,
            }
        };
        if self.handles_at == Some(self.calls) {
            reply.handles += 1;
        }
        self.retained += reply.handles;
        if self.fail_at == Some(self.calls) {
            if parent::is_request(bytes) {
                self.observer.delivery_failed(3);
            }
            return Err(deck_acpcheck::Error::Transport);
        }
        if self.late_at == Some(self.calls) {
            self.clock += RPC_NS;
        }
        Ok(reply)
    }
    fn observed(&mut self, _n: u8, _at: u16, _width: u8, _v: u32) {}
}
impl Io for Backend {
    fn map_retained_bar0_read_only(&mut self) -> deck_acpcheck::Result<Mapping> {
        assert_eq!(self.maps, 1);
        assert!(self.retained >= 1);
        Ok(self.mapping)
    }
    fn pgfsm_status_once(&mut self, m: Mapping, deadline: u64) -> deck_acpcheck::Result<u32> {
        assert_eq!(m, self.mapping);
        assert!(m.read_only);
        assert_eq!(self.writes.len(), 2);
        assert_eq!(self.phases, [1, 2, 3]);
        let mut trace = core::mem::take(&mut self.trace);
        let result = control::capture(self, &mut trace, deadline);
        self.trace = trace;
        result
    }
}
impl Backend {
    fn bar_read(&mut self, n: usize, before: u64, deadline: u64) -> deck_acpcheck::Result<u32> {
        assert!(self.clock >= before);
        assert!(self.clock < deadline);
        if self.late_before_load && n == 0 {
            self.clock += deck_acpcheck::BUDGET_NS;
            return Err(deck_acpcheck::Error::Timeout);
        }
        assert_eq!(self.bar_loads[n], 0);
        self.bar_loads[n] += 1;
        if self.field_fail == Some(n) {
            return Err(deck_acpcheck::Error::Transport);
        }
        if n == 0 {
            self.loads += 1;
            if self.late_load {
                self.clock += deck_acpcheck::BUDGET_NS;
            }
            Ok(self.raw)
        } else {
            Ok(self.values[n - 1])
        }
    }
}
impl Registers for Backend {
    fn now_ns(&mut self) -> u64 {
        parent::Host::now_ns(self)
    }
    fn pgfsm_once(&mut self, b: u64, d: u64) -> deck_acpcheck::Result<u32> {
        self.bar_read(0, b, d)
    }
    fn control_once(&mut self, b: u64, d: u64) -> deck_acpcheck::Result<u32> {
        assert_eq!(self.raw, 0);
        self.bar_read(1, b, d)
    }
    fn clkmux_once(&mut self, b: u64, d: u64) -> deck_acpcheck::Result<u32> {
        assert_eq!(self.values[0], 1);
        self.bar_read(2, b, d)
    }
    fn soft_reset_once(&mut self, b: u64, d: u64) -> deck_acpcheck::Result<u32> {
        assert_eq!(self.values[1], 3);
        self.bar_read(3, b, d)
    }
}
fn probe() -> Probe<Backend> {
    Probe::new(Backend::new(0), 0x7c21).unwrap()
}
#[test]
fn real_provider_four_phases_and_qualified_control_snapshot() {
    let mut p = probe();
    assert_eq!(p.observe().unwrap().raw, 0);
    assert!(p.complete);
    assert!(p.io().trace.legacy_context_qualified(p.complete));
    assert_eq!(p.io().bar_loads, [1; 4]);
    assert_eq!(p.io().writes, [(4, 2, 0x400), (4, 2, 0x402)]);
    assert_eq!(p.io().phases, [1, 2, 3, 4]);
    let a = p.parents[2].unwrap();
    let b = p.parents[3].unwrap();
    let t = p.io().trace;
    assert!(a.end_ns <= t.pgfsm.before_ns.unwrap());
    assert!(t.soft_reset.after_ns.unwrap() <= b.start_ns);
}
#[test]
fn protocol_complete_is_not_legacy_context_when_conditional_reads_stop() {
    for (values, loads, reason) in [
        ([0, 3, 0], [1, 1, 0, 0], Partial::Control(0)),
        ([1, 0, 0], [1, 1, 1, 0], Partial::Clockmux(0)),
        ([1, 3, 1], [1; 4], Partial::SoftReset(1)),
    ] {
        let mut b = Backend::new(0);
        b.values = values;
        let mut p = Probe::new(b, 5).unwrap();
        p.observe().unwrap();
        assert!(p.complete);
        assert_eq!(p.io().phases, [1, 2, 3, 4]);
        assert_eq!(p.io().bar_loads, loads);
        assert_eq!(p.io().trace.outcome, Outcome::Partial(reason));
        assert!(!p.io().trace.legacy_context_qualified(p.complete));
        if loads[2] == 0 {
            assert_eq!(p.io().trace.clkmux.raw, None);
        }
        if loads[3] == 0 {
            assert_eq!(p.io().trace.soft_reset.raw, None);
        }
    }
}
#[test]
fn fresh_pgfsm_other_value_never_reaches_control_even_with_post_guards() {
    for raw in [1, 2, 3, u32::MAX] {
        let mut p = Probe::new(Backend::new(raw), 9).unwrap();
        let result = p.observe();
        assert_eq!(p.io().bar_loads, [1, 0, 0, 0]);
        assert_eq!(p.io().trace.control.raw, None);
        assert!(!p.io().trace.legacy_context_qualified(p.complete));
        if raw <= 3 {
            assert!(result.is_ok());
            assert!(p.complete);
            assert_eq!(p.io().phases, [1, 2, 3, 4]);
        } else {
            assert!(result.is_err());
            assert!(!p.complete);
            assert_eq!(p.io().phases, [1, 2, 3]);
        }
    }
}
#[test]
fn transport_failure_at_every_field_stops_all_later_traffic() {
    for n in 0..4 {
        let mut b = Backend::new(0);
        b.field_fail = Some(n);
        let mut p = Probe::new(b, 8).unwrap();
        assert!(p.observe().is_err());
        assert!(!p.complete);
        assert_eq!(p.io().phases, [1, 2, 3]);
        let calls = p.io().calls;
        let fields = p.io().bar_loads;
        assert!(p.observe().is_err());
        assert_eq!(p.io().calls, calls);
        assert_eq!(p.io().bar_loads, fields);
        assert!(!p.io().trace.legacy_context_qualified(true));
    }
}
#[test]
fn every_lost_late_or_extra_handle_rpc_is_terminal_and_retained() {
    let mut good = probe();
    good.observe().unwrap();
    let total = good.io().calls;
    for kind in 0..3 {
        for call in 1..=total {
            let mut b = Backend::new(0);
            match kind {
                0 => b.fail_at = Some(call),
                1 => b.late_at = Some(call),
                _ => b.handles_at = Some(call),
            }
            let mut p = Probe::new(b, 3).unwrap();
            assert!(p.observe().is_err());
            assert!(!p.complete);
            assert!(p.io().quiet);
            if kind == 2 {
                assert!(p.io().retained >= 1);
            }
            let calls = p.io().calls;
            let fields = p.io().bar_loads;
            assert!(p.observe().is_err());
            assert_eq!(p.io().calls, calls);
            assert_eq!(p.io().bar_loads, fields);
            assert!(!p.io().trace.legacy_context_qualified(p.complete));
        }
    }
}
#[test]
fn phase1_refusal_has_no_store_mapping_or_bar_read_and_other_phases_are_strict() {
    for phase in 1..=4 {
        let mut b = Backend::new(0);
        b.bad_parent = Some(phase);
        let mut p = Probe::new(b, 7).unwrap();
        assert!(p.observe().is_err());
        assert!(!p.complete);
        assert!(!p.io().trace.legacy_context_qualified(p.complete));
        if phase == 1 {
            assert!(p.io().writes.is_empty());
            assert_eq!(p.io().maps, 0);
            assert_eq!(p.io().bar_loads, [0; 4]);
        }
        if phase <= 3 {
            assert_eq!(p.io().bar_loads, [0; 4]);
        }
    }
}
#[test]
fn malformed_or_old_positive_parent_reply_never_authorizes_a_bar_read() {
    for kind in 0..9 {
        let mut b = Backend::new(0);
        b.corrupt_parent = Some(kind);
        let mut p = Probe::new(b, 4).unwrap();
        assert!(p.observe().is_err());
        assert!(p.io().writes.is_empty());
        assert_eq!(p.io().bar_loads, [0; 4]);
    }
}
