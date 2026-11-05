use deck_spcheck::{BDF, BUDGET_NS, Error, READS, Reply, Session, Transport};
use dross_rt::pci::{Bar, INFO_LEN, Info, Request, op, reply};
use std::{cell::RefCell, rc::Rc};

const STOCK: &[u8; 4096] = include_bytes!("data/stock0402-config.bin");
fn info() -> Info {
    let mut bars = [Bar::default(); 6];
    bars[2] = Bar {
        phys: 0x80200000,
        size: 0x100000,
        flags: 0,
    };
    bars[5] = Bar {
        phys: 0x803c4000,
        size: 0x2000,
        flags: 0,
    };
    Info {
        bdf: BDF,
        vendor: 0x1022,
        device: 0x1649,
        class: 0x108000,
        bars,
    }
}
#[derive(Clone, Copy)]
enum Fault {
    Timeout,
    PeerClosed,
    Late,
    Short,
    Handles,
    Server,
    HugeValue,
    Extra,
    BadCount,
}
struct State {
    now: u64,
    cost: u64,
    requests: Vec<(Request, u64)>,
    quiet: bool,
    opened: bool,
    dropped: bool,
    reads: Vec<(u8, u16, u8, u32)>,
    fault: Option<(usize, Fault)>,
    list: Vec<u8>,
    opened_info: Vec<u8>,
    cfg: [u8; 4096],
    second: Option<(u16, u8, u32)>,
    rollback: bool,
}
impl State {
    fn fresh() -> Self {
        Self {
            now: 0,
            cost: 0,
            requests: Vec::new(),
            quiet: false,
            opened: false,
            dropped: false,
            reads: Vec::new(),
            fault: None,
            list: info().encode(),
            opened_info: info().encode(),
            cfg: *STOCK,
            second: None,
            rollback: false,
        }
    }
    fn set(&mut self, at: u16, width: u8, v: u32) {
        self.cfg[at as usize..at as usize + width as usize]
            .copy_from_slice(&v.to_le_bytes()[..width as usize]);
    }
}
struct Fake(Rc<RefCell<State>>);
impl Drop for Fake {
    fn drop(&mut self) {
        self.0.borrow_mut().dropped = true;
    }
}
impl Transport for Fake {
    fn now_ns(&mut self) -> u64 {
        let mut s = self.0.borrow_mut();
        if s.rollback && !s.requests.is_empty() {
            s.now = 0;
        }
        s.now
    }
    fn retain_quiet(&mut self) -> deck_spcheck::Result<()> {
        let mut s = self.0.borrow_mut();
        assert!(s.requests.is_empty());
        assert!(!s.quiet);
        s.quiet = true;
        Ok(())
    }
    fn exchange(&mut self, bytes: &[u8; 32], until: u64) -> deck_spcheck::Result<Reply> {
        let r = Request::decode(bytes).unwrap();
        assert!(
            deck_spcheck::request_allowed(bytes),
            "forbidden pcid operation"
        );
        let mut s = self.0.borrow_mut();
        assert!(s.quiet, "no traffic before retained duplicate");
        assert!(s.now < until && until <= BUDGET_NS && until - s.now <= 1_000_000_000);
        s.requests.push((r, until));
        let call = s.requests.len();
        if r.op == op::OPEN {
            s.opened = true;
        }
        if r.op == op::CONFIG_READ
            && call == 3 + READS.len()
            && let Some((at, n, v)) = s.second
        {
            s.set(at, n, v);
        }
        let body = match r.op {
            op::LIST => reply(Ok((s.list.len() / INFO_LEN) as u64), &s.list),
            op::OPEN => reply(Ok(0), &s.opened_info),
            op::CONFIG_READ => {
                assert!(s.opened && r.bdf == BDF as u32);
                let at = r.a as usize;
                let val =
                    (0..r.b as usize).fold(0u64, |v, i| v | (s.cfg[at + i] as u64) << (i * 8));
                reply(Ok(val), &[])
            }
            _ => panic!("writes/maps/IRQ/DMA are never permitted"),
        };
        s.now = s.now.checked_add(s.cost).unwrap();
        let mut answer = Reply {
            bytes: body,
            handles: 0,
        };
        if let Some((at, fault)) = s.fault
            && at == call
        {
            match fault {
                Fault::Timeout => return Err(Error::Timeout),
                Fault::PeerClosed => return Err(Error::Transport),
                Fault::Late => s.now = until,
                Fault::Short => answer.bytes.truncate(15),
                Fault::Handles => answer.handles = 1,
                Fault::Server => answer.bytes[..8].copy_from_slice(&(-11i64).to_le_bytes()),
                Fault::HugeValue => answer.bytes[8..16].copy_from_slice(&u64::MAX.to_le_bytes()),
                Fault::Extra => answer.bytes.push(0),
                Fault::BadCount => answer.bytes[8..16].copy_from_slice(&99u64.to_le_bytes()),
            }
        }
        Ok(answer)
    }
    fn observed(&mut self, snap: u8, at: u16, n: u8, value: u32) {
        self.0.borrow_mut().reads.push((snap, at, n, value));
    }
}
fn setup() -> (Rc<RefCell<State>>, Session<Fake>) {
    let state = Rc::new(RefCell::new(State::fresh()));
    let session = Session::new(Fake(state.clone())).unwrap();
    (state, session)
}
fn retained_stopped(s: &Rc<RefCell<State>>, session: &mut Session<Fake>) {
    let before = s.borrow().requests.len();
    assert_eq!(session.observe(), Err(Error::Stopped));
    let s = s.borrow();
    assert_eq!(s.requests.len(), before);
    assert!(s.quiet && !s.dropped);
}

#[test]
fn actual_protocol_two_exact_snapshots_no_mapping_or_write() {
    let (s, mut session) = setup();
    let o = session.observe().unwrap();
    assert_eq!(o.first, o.second);
    assert!(o.blockers.bus_master_enabled && o.blockers.msix_enabled);
    assert!(!o.blockers.intx_enabled_with_pin && !o.blockers.msix_function_masked);
    assert_eq!(o.first.facts().msix_control, 0x8001);
    assert_eq!(
        (o.first.facts().msix_table, o.first.facts().msix_pba),
        (5, 0x1005)
    );
    assert!(o.blockers.psp_firmware_rings_and_msix_memory_unobserved);
    assert!(!o.blockers.memory_decode_off && !o.blockers.state_changed);
    assert_eq!(s.borrow().requests.len(), 2 + READS.len() * 2);
    assert_eq!(s.borrow().requests[0].0.op, op::LIST);
    assert_eq!(s.borrow().requests[1].0.op, op::OPEN);
    for (i, (r, _)) in s.borrow().requests[2..].iter().enumerate() {
        assert_eq!(
            (r.op, r.bdf, r.a, r.b, r.c),
            (
                op::CONFIG_READ,
                BDF as u32,
                READS[i % READS.len()].0 as u64,
                READS[i % READS.len()].1 as u64,
                0
            )
        );
    }
    retained_stopped(&s, &mut session);
}

#[test]
fn request_guard_exhaustively_rejects_extra_offsets_widths_ops_and_fields() {
    for at in 0..4096u64 {
        for n in [1, 2, 4, 8] {
            let r = Request {
                op: op::CONFIG_READ,
                bdf: BDF as u32,
                a: at,
                b: n,
                c: 0,
            };
            assert_eq!(
                deck_spcheck::request_allowed(&r.encode()),
                READS.contains(&(at as u16, n as u8))
            );
        }
    }
    for operation in 0..16 {
        let r = Request {
            op: operation,
            ..Default::default()
        };
        assert_eq!(
            deck_spcheck::request_allowed(&r.encode()),
            operation == op::LIST
        );
    }
    for r in [
        Request {
            op: op::OPEN,
            bdf: 0x400,
            ..Default::default()
        },
        Request {
            op: op::LIST,
            a: 1,
            ..Default::default()
        },
        Request {
            op: op::OPEN,
            bdf: BDF as u32,
            c: 1,
            ..Default::default()
        },
        Request {
            op: op::CONFIG_READ,
            bdf: BDF as u32,
            a: 0,
            b: 4,
            c: 1,
        },
        Request {
            op: op::CONFIG_READ,
            bdf: 0x41,
            a: 0,
            b: 4,
            c: 0,
        },
    ] {
        assert!(!deck_spcheck::request_allowed(&r.encode()));
    }
    assert!(!deck_spcheck::request_allowed(&[0; 31]));
    assert!(!deck_spcheck::request_allowed(&[0; 33]));
}

#[test]
fn decode_off_d3_and_interrupt_blockers_are_raw_facts_without_mutation() {
    let (s, mut session) = setup();
    let original = {
        let mut v = s.borrow_mut();
        v.set(4, 4, 0x0010_0000);
        v.set(0x54, 2, 0x810b);
        v.set(0xa2, 2, 0x83);
        v.set(0x6c, 4, 0x002f_2910);
        v.cfg
    };
    let o = session.observe().unwrap();
    assert!(o.blockers.memory_decode_off && o.blockers.not_d0 && o.blockers.pme_enabled_or_pending);
    assert!(
        o.blockers.msi_enabled
            && o.blockers.pcie_transaction_pending
            && o.blockers.pci_or_pcie_error
    );
    assert_eq!(s.borrow().cfg, original);
    retained_stopped(&s, &mut session);
}

#[test]
fn no_clear_pci_snapshot_can_claim_engine_or_power_state() {
    let (s, mut session) = setup();
    s.borrow_mut().set(4, 4, 0x0010_0402);
    s.borrow_mut().set(0xc2, 2, 1);
    let o = session.observe().unwrap();
    assert!(
        !o.blockers.memory_decode_off
            && !o.blockers.bus_master_enabled
            && !o.blockers.intx_enabled_with_pin
    );
    assert!(!o.blockers.msix_enabled);
    assert!(o.blockers.psp_firmware_rings_and_msix_memory_unobserved);
}

#[test]
fn exact_inventory_guards_run_before_open() {
    for kind in 0..15 {
        let (s, mut session) = setup();
        let mut i = info();
        match kind {
            0 => i.bdf = 0x406,
            1 => i.vendor = 0x1002,
            2 => i.device = 0x1640,
            3 => i.class = 0x040300,
            4 => i.bars[2].size = 0x4000,
            5 => i.bars[2].flags = 2,
            6 => i.bars[2].phys += 0x1000,
            7 => i.bars[2].phys = 0,
            8 => i.bars[1].size = 4096,
            9 => i.bars[2].phys = 0x1_0000_0000,
            10 => i.bars[5].size = 0x1000,
            11 => i.bars[5].flags = 1,
            12 => i.bars[5].phys += 4,
            13 => i.bars[5].phys = 0,
            _ => i.bars[5].phys = i.bars[2].phys + 0x2000,
        }
        s.borrow_mut().list = i.encode();
        assert!(session.observe().is_err());
        assert!(!s.borrow().opened);
        retained_stopped(&s, &mut session);
    }
}

#[test]
fn list_count_padding_duplicate_identity_and_open_echo_are_checked() {
    for kind in 0..6 {
        let (s, mut session) = setup();
        {
            let mut v = s.borrow_mut();
            match kind {
                0 => v.list.extend_from_slice(&info().encode()),
                1 => v.list[6] = 1,
                2 => v.list.push(0),
                3 => v.fault = Some((1, Fault::BadCount)),
                4 => v.opened_info[2] ^= 1,
                _ => v.opened_info.push(0),
            }
        }
        assert!(session.observe().is_err());
        retained_stopped(&s, &mut session);
    }
}

#[test]
fn changed_identity_bar_and_multifunction_header_refuse() {
    for (at, n, val, error) in [
        (0, 4, 0x15e3_1022, Error::Identity),
        (8, 4, 0x1080_0001, Error::Identity),
        (0xc, 4, 0x0000_0010, Error::Identity),
        (0x2c, 4, 0x1777_1e44, Error::Identity),
        (0x18, 4, 0x8020_0004, Error::Bar),
        (0x24, 4, 0x803c_5000, Error::Bar),
        (0x14, 4, 1, Error::Bar),
    ] {
        let (s, mut session) = setup();
        s.borrow_mut().set(at, n, val);
        assert_eq!(session.observe(), Err(error));
        retained_stopped(&s, &mut session);
    }
}

#[test]
fn capability_refusal_precedes_unknown_payload_reads() {
    for (at, n, val, forbidden_next) in [
        (0x34, 1, 0x49, 0x48),
        (0x48, 2, 0x5011, 0x4a),
        (0x4a, 1, 12, 0x50),
        (0x50, 2, 0x6405, 0x52),
        (0x52, 2, 0x0002, 0x54),
        (0x64, 2, 0x8810, 0x66),
        (0x66, 2, 0x12, 0x68),
        (0xa0, 2, 0x0005, 0xa2),
        (0xa2, 2, 0x180, 0xc0),
        (0xc0, 2, 0x0010, 0xc2),
        (0xc2, 2, 0x8002, 0xc4),
        (0xc4, 4, 0x00000002, 0xc8),
        (0xc4, 4, 0x00001ffd, 0xc8),
        (0xc8, 4, 0x00002005, 0x100),
        (0x100, 4, 0x2001_000b, 0x104),
        (0x100, 4, 0x0000_000b, 0x104),
        (0x104, 4, 0x0102_0001, 0xffff),
    ] {
        let (s, mut session) = setup();
        s.borrow_mut().set(at, n, val);
        assert_eq!(session.observe(), Err(Error::Capabilities));
        assert!(
            !s.borrow()
                .requests
                .iter()
                .any(|(r, _)| r.op == op::CONFIG_READ && r.a == forbidden_next as u64)
        );
        assert!(
            !s.borrow()
                .requests
                .iter()
                .any(|(r, _)| r.op == op::CONFIG_READ && [0x4b, 0x4c, 0x108, 0x10c].contains(&r.a))
        );
        retained_stopped(&s, &mut session);
    }
}

#[test]
fn ffff_device_loss_stops_at_the_observed_value() {
    let (s, mut session) = setup();
    s.borrow_mut().set(0x68, 4, u32::MAX);
    assert_eq!(session.observe(), Err(Error::DeviceGone));
    assert_eq!(s.borrow().reads.last().unwrap().1, 0x68);
    retained_stopped(&s, &mut session);
}

#[test]
fn immutable_second_snapshot_change_refuses_but_dynamic_change_is_reported() {
    let (s, mut session) = setup();
    s.borrow_mut().second = Some((0x68, 4, 0x8fa0));
    assert_eq!(session.observe(), Err(Error::Changed));
    retained_stopped(&s, &mut session);
    let (s, mut session) = setup();
    s.borrow_mut().second = Some((4, 4, 0x0010_0402));
    let o = session.observe().unwrap();
    assert!(o.blockers.state_changed && o.blockers.bus_master_enabled);
}

#[test]
fn every_protocol_fault_and_ambiguous_open_stops_and_retains() {
    for fault in [
        Fault::Timeout,
        Fault::PeerClosed,
        Fault::Late,
        Fault::Short,
        Fault::Handles,
        Fault::Server,
        Fault::Extra,
    ] {
        for call in [1, 2, 3] {
            let (s, mut session) = setup();
            s.borrow_mut().fault = Some((call, fault));
            assert!(session.observe().is_err());
            if call == 2 {
                assert!(
                    s.borrow().opened,
                    "server assigned OPEN before reply uncertainty"
                );
            }
            retained_stopped(&s, &mut session);
        }
    }
    let (s, mut session) = setup();
    s.borrow_mut().fault = Some((3, Fault::HugeValue));
    assert_eq!(session.observe(), Err(Error::Protocol));
    retained_stopped(&s, &mut session);
}

#[test]
fn single_budget_includes_list_open_both_snapshots_and_late_reply() {
    let (s, mut session) = setup();
    s.borrow_mut().cost = 100_000_000;
    assert_eq!(session.observe(), Err(Error::Timeout));
    let v = s.borrow();
    assert_eq!(v.now, BUDGET_NS);
    assert_eq!(v.requests.len(), 50);
    assert_eq!(v.requests.last().unwrap().1, BUDGET_NS);
    drop(v);
    retained_stopped(&s, &mut session);
    let (s, mut session) = setup();
    s.borrow_mut().fault = Some((2, Fault::Late));
    assert_eq!(session.observe(), Err(Error::Timeout));
    assert!(s.borrow().opened);
    retained_stopped(&s, &mut session);
}

#[test]
fn elapsed_duplicate_budget_and_clock_rollback_never_send_more_requests() {
    let (s, mut session) = setup();
    s.borrow_mut().now = BUDGET_NS;
    assert_eq!(session.observe(), Err(Error::Timeout));
    assert!(s.borrow().requests.is_empty());
    retained_stopped(&s, &mut session);
    let state = Rc::new(RefCell::new(State::fresh()));
    state.borrow_mut().now = 10;
    let mut session = Session::new(Fake(state.clone())).unwrap();
    state.borrow_mut().rollback = true;
    assert_eq!(session.observe(), Err(Error::Clock));
    retained_stopped(&state, &mut session);
}

#[test]
fn absent_capability_status_refuses_before_any_capability_payload() {
    let (s, mut session) = setup();
    s.borrow_mut().set(4, 4, 0);
    assert_eq!(session.observe(), Err(Error::Capabilities));
    assert_eq!(s.borrow().requests.len(), 4); // LIST, OPEN, identity, status.
    assert_eq!(s.borrow().reads.last().unwrap().1, 4);
    retained_stopped(&s, &mut session);
}

#[test]
fn read_only_pm_and_status_properties_must_match_between_snapshots() {
    for (at, n, value) in [(0x54, 2, 0), (4, 4, 0x0030_0006)] {
        let (s, mut session) = setup();
        s.borrow_mut().second = Some((at, n, value));
        assert_eq!(session.observe(), Err(Error::Changed));
        retained_stopped(&s, &mut session);
    }
}

#[test]
fn deadline_overflow_refuses_before_duplication_or_open() {
    for start in [u64::MAX - 1, u64::MAX - BUDGET_NS] {
        let state = Rc::new(RefCell::new(State::fresh()));
        state.borrow_mut().now = start;
        assert!(matches!(
            Session::new(Fake(state.clone())),
            Err(Error::Clock)
        ));
        let s = state.borrow();
        assert!(!s.quiet && !s.opened && s.requests.is_empty());
    }
}

#[test]
fn valid_msi_mme_is_dynamic_but_cannot_exceed_advertised_maximum() {
    for ctl in [0x82, 0x83, 0x92, 0x93] {
        let (s, mut session) = setup();
        s.borrow_mut().set(0xa2, 2, ctl);
        let o = session.observe().unwrap();
        assert_eq!(o.blockers.msi_enabled, ctl & 1 != 0);
        assert_eq!(
            o.blockers.msi_configured_messages_first,
            if ctl & 0x10 == 0 { 1 } else { 2 }
        );
        retained_stopped(&s, &mut session);
    }
    for ctl in [0xa2, 0xf2, 0x80, 0x182] {
        let (s, mut session) = setup();
        s.borrow_mut().set(0xa2, 2, ctl);
        assert_eq!(session.observe(), Err(Error::Capabilities));
        assert!(
            !s.borrow()
                .requests
                .iter()
                .any(|(r, _)| r.op == op::CONFIG_READ && r.a == 0xc0)
        );
        retained_stopped(&s, &mut session);
    }
    let (s, mut session) = setup();
    s.borrow_mut().second = Some((0xa2, 2, 0x92));
    let o = session.observe().unwrap();
    assert!(o.blockers.state_changed);
    assert_eq!(
        (
            o.blockers.msi_configured_messages_first,
            o.blockers.msi_configured_messages_second
        ),
        (1, 2)
    );
}

#[test]
fn msix_enable_and_mask_are_dynamic_and_never_prove_no_pending_memory() {
    for ctl in [1, 0x4001, 0x8001, 0xc001] {
        let (s, mut session) = setup();
        s.borrow_mut().set(0xc2, 2, ctl);
        let o = session.observe().unwrap();
        assert_eq!(o.blockers.msix_enabled, ctl & 0x8000 != 0);
        assert_eq!(o.blockers.msix_function_masked, ctl & 0x4000 != 0);
        assert!(o.blockers.psp_firmware_rings_and_msix_memory_unobserved);
        retained_stopped(&s, &mut session);
    }
    let (s, mut session) = setup();
    s.borrow_mut().second = Some((0xc2, 2, 0xc001));
    let o = session.observe().unwrap();
    assert!(o.blockers.state_changed && o.blockers.msix_enabled && o.blockers.msix_function_masked);
}

#[test]
fn msix_layout_changes_refuse_before_extcap_or_memory_access() {
    for (at, width, value) in [
        (0xc2, 2, 0x8801),
        (0xc2, 2, 0x8000),
        (0xc4, 4, 0x1005),
        (0xc8, 4, 5),
        (0xc8, 4, 0x1004),
    ] {
        let (s, mut session) = setup();
        s.borrow_mut().second = Some((at, width, value));
        assert_eq!(session.observe(), Err(Error::Capabilities));
        // Exactly the first complete snapshot reached100/104; no second extcap.
        assert_eq!(
            s.borrow()
                .requests
                .iter()
                .filter(|(r, _)| r.op == op::CONFIG_READ && r.a == 0x100)
                .count(),
            1
        );
        retained_stopped(&s, &mut session);
    }
}
