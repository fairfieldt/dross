extern crate std;
use super::*;
use crate::{Reply, Transport};
use dross_rt::pci::{Bar, Request};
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
        };
        s.cfg.insert(
            parent::PARENT,
            *include_bytes!("../../../pcid/src/acp_parent/stock0041-config.bin"),
        );
        s.cfg.insert(
            BDF,
            *include_bytes!("../../tests/data/stock0405-config.bin"),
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
    fn retain_quiet(&mut self) -> crate::Result<()> {
        assert!(!self.quiet);
        self.quiet = true;
        Ok(())
    }
    fn exchange(&mut self, bytes: &[u8; 32], _deadline: u64) -> crate::Result<Reply> {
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
            return Err(crate::Error::Transport);
        }
        if self.late_at == Some(self.calls) {
            self.clock += RPC_NS;
        }
        Ok(reply)
    }
    fn observed(&mut self, _n: u8, _at: u16, _width: u8, _v: u32) {}
}
impl Io for Backend {
    fn map_retained_bar0_read_only(&mut self) -> crate::Result<Mapping> {
        assert_eq!(self.maps, 1);
        assert!(self.retained >= 1);
        Ok(self.mapping)
    }
    fn pgfsm_status_once(&mut self, m: Mapping, deadline_ns: u64) -> crate::Result<u32> {
        if self.late_before_load {
            self.clock += crate::BUDGET_NS;
        }
        if self.clock >= deadline_ns {
            return Err(crate::Error::Timeout);
        }
        assert!(self.clock < deadline_ns);
        assert_eq!(m, self.mapping);
        assert!(m.read_only);
        assert_eq!(self.loads, 0);
        assert_eq!(self.writes.len(), 2);
        assert_eq!(self.phases, [1, 2, 3]);
        self.loads += 1;
        if self.late_load {
            self.clock += crate::BUDGET_NS;
        }
        Ok(self.raw)
    }
}
fn probe(raw: u32) -> Probe<Backend> {
    Probe::new(Backend::new(raw), 0x7c21).unwrap()
}
#[test]
fn actual_provider_wire_four_phases_two_word_stores_one_read_and_no_cleanup() {
    for status in 0..=3 {
        let mut p = probe(status);
        let result = p.observe().unwrap();
        assert_eq!(result.raw, status);
        assert!(p.complete);
        assert_eq!(p.stage, Stage::Complete);
        assert_eq!(p.writes_attempted, 2);
        assert!(p.load_attempted);
        assert_eq!(p.inner.io.writes, [(4, 2, 0x400), (4, 2, 0x402)]);
        assert_eq!(p.inner.io.get(BDF, 6, 2), 0x10);
        assert_eq!(p.inner.io.phases, [1, 2, 3, 4]);
        assert_eq!(p.inner.io.maps, 1);
        assert_eq!(p.inner.io.loads, 1);
        assert_eq!(p.parents.iter().flatten().count(), 4);
        assert!(p.inner.io.quiet && p.inner.io.owner);
        let calls = p.inner.io.calls;
        assert_eq!(p.observe(), Err(Error::Stopped));
        assert_eq!(calls, p.inner.io.calls);
    }
}
#[test]
fn any_rpc_failure_is_terminal_even_after_uncertain_config_store_or_map() {
    let mut good = probe(2);
    good.observe().unwrap();
    let total = good.inner.io.calls;
    for call in 1..=total {
        let mut p = probe(2);
        p.inner.io.fail_at = Some(call);
        assert!(p.observe().is_err(), "call{call}");
        assert!(!p.complete);
        assert!(p.inner.io.writes.len() <= 2);
        assert!(p.inner.io.loads <= 1);
        let stopped = p.inner.io.calls;
        assert_eq!(p.observe(), Err(Error::Stopped));
        assert_eq!(stopped, p.inner.io.calls);
        assert!(p.inner.io.quiet); // Native keeper retains the whole live object.
    }
}
#[test]
fn each_parent_refusal_stops_at_its_exact_mutation_boundary() {
    for phase in 1..=4 {
        let mut p = probe(0);
        p.inner.io.bad_parent = Some(phase);
        assert_eq!(p.observe(), Err(Error::Parent));
        assert!(!p.complete);
        assert_eq!(
            p.writes_attempted,
            match phase {
                1 => 0,
                2 => 1,
                _ => 2,
            }
        );
        assert_eq!(p.inner.io.maps, usize::from(phase == 4));
        assert_eq!(p.inner.io.loads, usize::from(phase == 4));
        if phase == 1 {
            assert!(p.mapping.is_none());
            assert!(!p.load_attempted);
        }
    }
}
#[test]
fn non_running_provider_is_not_replaced_by_leaf_d0_or_cached_metadata() {
    let mut p = probe(0);
    p.inner.io.cold = false;
    assert_eq!(p.observe(), Err(Error::Parent));
    assert_eq!(p.writes_attempted, 0);
    assert_eq!(p.inner.io.maps, 0);
    assert_eq!(p.inner.io.loads, 0);
}
#[test]
fn malformed_or_stale_actual_provider_replies_never_authorize_first_store() {
    for kind in 0..9 {
        let mut p = probe(0);
        p.inner.io.corrupt_parent = Some(kind);
        assert_eq!(p.observe(), Err(Error::Parent));
        assert!(!p.complete);
        assert_eq!(p.writes_attempted, 0);
        assert_eq!(p.inner.io.maps, 0);
        assert_eq!(p.inner.io.loads, 0);
        assert!(p.last_reply_bytes >= 271);
    }
}
#[test]
fn changed_or_wrong_leaf_readback_after_first_store_prevents_second_store() {
    for change in [
        (4, 2, 0),
        (0x54, 2, 0x108),
        (0x68, 4, 0),
        (0xa2, 2, 0x81),
        (0x50, 2, 0x6801),
    ] {
        let mut p = probe(0);
        p.inner.io.after_first_write = Some(change);
        assert!(p.observe().is_err());
        assert_eq!(p.writes_attempted, 1);
        assert_eq!(p.inner.io.writes.len(), 1);
        assert_eq!(p.inner.io.maps, 0);
        assert_eq!(p.inner.io.loads, 0);
        let calls = p.inner.io.calls;
        assert_eq!(p.observe(), Err(Error::Stopped));
        assert_eq!(p.inner.io.calls, calls);
    }
}
#[test]
fn every_preparation_leaf_blocker_refuses_before_mutations_or_mapping() {
    for (at, width, value) in [
        (4, 2, 0x400),
        (4, 2, 0x402),
        (4, 2, 4),
        (6, 2, 0x18),
        (0x54, 2, 0xb),
        (0x54, 2, 0x8008),
        (0xa2, 2, 0x81),
        (0x3c, 2, 0x03ff),
        (0x6c, 4, 0x0020_0000),
        (0x74, 4, 1 << 27),
        (0x100, 4, 0x0001_0001),
        (0x104, 4, 0x0101_0002),
    ] {
        let mut p = probe(0);
        p.inner.io.put(BDF, at, width, value);
        assert!(p.observe().is_err(), "{at:x}");
        assert_eq!(p.writes_attempted, 0);
        assert_eq!(p.inner.io.maps, 0);
        assert_eq!(p.inner.io.loads, 0);
    }
}
#[test]
fn unknown_or_ffff_status_is_retained_partial_observation_without_post_read_retry() {
    for raw in [4, 0x100, u32::MAX] {
        let mut p = probe(raw);
        assert_eq!(p.observe(), Err(Error::Status));
        assert_eq!(p.reading.unwrap().raw, raw);
        assert_eq!(p.inner.io.loads, 1);
        assert_eq!(p.inner.io.phases, [1, 2, 3]);
        assert!(!p.complete);
        let calls = p.inner.io.calls;
        assert_eq!(p.observe(), Err(Error::Stopped));
        assert_eq!(p.inner.io.calls, calls);
    }
}
#[test]
fn unexpected_handles_at_each_rpc_stop_and_stay_retained() {
    let mut good = probe(0);
    good.observe().unwrap();
    let total = good.inner.io.calls;
    for call in 1..=total {
        let mut p = probe(0);
        p.inner.io.handles_at = Some(call);
        assert!(p.observe().is_err());
        assert!(p.inner.io.retained >= 1);
        assert!(!p.complete);
        let stopped = p.inner.io.calls;
        assert_eq!(p.observe(), Err(Error::Stopped));
        assert_eq!(stopped, p.inner.io.calls);
    }
}
#[test]
fn late_reply_at_each_rpc_and_post_load_budget_expiry_never_continue() {
    let mut good = probe(0);
    good.observe().unwrap();
    let total = good.inner.io.calls;
    for call in 1..=total {
        let mut p = probe(0);
        p.inner.io.late_at = Some(call);
        assert!(p.observe().is_err());
        assert!(!p.complete);
        let stopped = p.inner.io.calls;
        assert_eq!(p.observe(), Err(Error::Stopped));
        assert_eq!(p.inner.io.calls, stopped);
    }
    let mut p = probe(2);
    p.inner.io.late_load = true;
    assert!(p.observe().is_err());
    assert_eq!(p.reading.unwrap().raw, 2);
    assert_eq!(p.reading.unwrap().after_ns, 0);
    assert_eq!(p.inner.io.loads, 1);
    assert_eq!(p.inner.io.phases, [1, 2, 3]);
    let mut p = probe(0);
    p.inner.io.late_before_load = true;
    assert!(p.observe().is_err());
    assert_eq!(p.inner.io.loads, 0);
    assert!(p.load_attempted);
    assert!(p.reading.is_none());
    assert_eq!(p.inner.io.phases, [1, 2, 3]);
}
#[test]
fn wrong_mapping_shape_prevents_the_only_mmio_load_and_is_retained() {
    for kind in 0..5 {
        let mut p = probe(0);
        match kind {
            0 => p.inner.io.mapping.address = 0,
            1 => p.inner.io.mapping.address += 1,
            2 => p.inner.io.mapping.size -= 1,
            3 => p.inner.io.mapping.read_only = false,
            _ => p.inner.io.mapping.address = dross_abi::USER_TOP,
        }
        assert_eq!(p.observe(), Err(Error::Mapping));
        assert!(p.mapping.is_some());
        assert!(!p.load_attempted);
        assert_eq!(p.inner.io.maps, 1);
        assert_eq!(p.inner.io.loads, 0);
    }
}
#[test]
fn actual_request_whitelist_has_no_general_write_map_irq_or_parent_read() {
    for (op_, bdf, at, width, value) in [
        (op::CONFIG_WRITE, 0x405, 4, 4, 0x400),
        (op::CONFIG_WRITE, 0x405, 4, 2, 0x406),
        (op::CONFIG_WRITE, 0x405, 0x54, 2, 0),
        (op::CONFIG_WRITE, 0x405, 0xa2, 2, 0x81),
        (op::CONFIG_WRITE, 0x41, 4, 2, 0x402),
        (op::MAP_BAR, 0x405, 1, 0, 0),
        (op::DOMAIN, 0x405, 0, 0, 0),
        (op::MSI, 0x405, 0, 0, 0),
        (op::RELEASE, 0x405, 0, 0, 0),
        (op::CONFIG_READ, 0x41, 0, 4, 0),
    ] {
        assert!(!request_allowed(
            &Request {
                op: op_,
                bdf,
                a: at,
                b: width,
                c: value
            }
            .encode()
        ));
    }
    for value in [0x400, 0x402] {
        assert!(request_allowed(
            &Request {
                op: op::CONFIG_WRITE,
                bdf: BDF as u32,
                a: 4,
                b: 2,
                c: value
            }
            .encode()
        ));
    }
}
