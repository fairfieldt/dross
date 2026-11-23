// SPDX-License-Identifier: GPL-2.0-only
//! Opt-in QEMU-only audit: real kernel Process/handles/account/pmm/direct map.
//! The existing deny controller operates on ordinary RAM, never MMIO here.
use super::{
    control::Controller,
    core::{Barrier, FaultLatch, Io, Read, Store},
    empty::{Registry, Stage},
    empty_guard::{Fault, ROOT_BYTES},
};
use crate::{
    account::Account,
    ipc::ChannelEnd,
    object::{Entry, Object},
    process::Process,
    resource::{Kind, Resource},
};
use alloc::{boxed::Box, sync::Arc};
use core::cell::{Cell, RefCell};
use dross_abi::{rights, sio_admac_deny as abi};
struct Bus {
    words: [u32; 54],
    now: u64,
    calls: usize,
    guard_clock: Option<u64>,
    trip: Option<&'static FaultLatch>,
}
fn original() -> [u32; 54] {
    let mut v = [0; 54];
    v[..10].copy_from_slice(&[
        0xff, 0xf0000ff, 0xf0000ff, 0x2ff, 0x2ff, 0x2ff, 0xff, 0xf0000ff, 0x200, 0x76a02,
    ]);
    v[10..22].copy_from_slice(&[
        0xbed01022, 0x31221003, 0x24200101, 0x40010, 0x100, 0x10900000, 0, 0x25040804, 0xe, 2, 2, 0,
    ]);
    v[22..38].copy_from_slice(&[
        1, 1, 0x106, 0x801, 0x301, 0x701, 1, 0x501, 0x201, 0x601, 0x901, 0xa01, 0x301, 0x301,
        0xd06, 0xd01,
    ]);
    v[38..].copy_from_slice(&[
        0, 0, 0, 0x66214, 0x8d21f0, 0x42420, 0x1e490, 0xc0e5b8, 0xc23c84, 0x275f44, 0x125320,
        0x6659d0, 0x553a8, 0x83e294, 0x310570, 0x913240,
    ]);
    v
}
fn index(r: Read) -> usize {
    match r {
        Read::Power(o) => [
            0x120, 0x1b0, 0x1b8, 0x208, 0x210, 0x218, 0x2b0, 0x1c0, 0x2a8,
        ]
        .iter()
        .position(|&n| n == o)
        .unwrap(),
        Read::Shutdown => 9,
        Read::Dart(o) if (0x1000..0x1040).contains(&o) => 22 + (o as usize - 0x1000) / 4,
        Read::Dart(o) if (0x1400..0x1440).contains(&o) => 38 + (o as usize - 0x1400) / 4,
        Read::Dart(o) => {
            10 + [
                0, 4, 8, 12, 0x80, 0x100, 0x104, 0x170, 0x174, 0x200, 0x208, 0xc00,
            ]
            .iter()
            .position(|&n| n == o)
            .unwrap()
        }
    }
}
impl Io for Bus {
    fn now(&mut self) -> u64 {
        self.calls += 1;
        self.now += 100;
        self.now
    }
    fn read(&mut self, r: Read) -> Result<u32, ()> {
        self.calls += 1;
        Ok(self.words[index(r)])
    }
    fn store(&mut self, s: Store) -> Result<(), ()> {
        self.calls += 1;
        match s {
            Store::DenySid2 => self.words[24] = 0,
            Store::FlushSid2 => self.words[14] = 0x102,
            Store::EnableSid2Preserving { expected } => {
                assert_eq!(self.words[21], expected);
                self.words[21] = expected | 4;
            }
        }
        Ok(())
    }
    fn barrier(&mut self, _: Barrier) -> Result<(), ()> {
        self.calls += 1;
        Ok(())
    }
}
struct Case {
    c: Controller<Bus>,
    p: Arc<Process>,
    h: u32,
    epoch: u64,
    route: Arc<ChannelEnd>,
    _peer: RefCell<Option<Arc<ChannelEnd>>>,
}
impl Case {
    fn new() -> Self {
        let parent = Account::new(8 << 20);
        let p = Process::new_in("sio-empty-cpu", Account::child(parent, 4 << 20).unwrap()).unwrap();
        let h = p
            .handles
            .lock()
            .insert(Entry::with_rights(
                Object::Resource(Arc::new(Resource {
                    kind: Kind::SioAdmacDeny,
                    base: abi::SCOPE,
                    size: 1,
                })),
                rights::READ | rights::WRITE | rights::TRANSFER,
            ))
            .unwrap();
        let c = Controller::new(
            Bus {
                words: original(),
                now: 1000,
                calls: 0,
                guard_clock: None,
                trip: None,
            },
            Box::leak(Box::new(FaultLatch::new())),
        );
        let epoch = c.request(&p, h, abi::CLAIM, 0).unwrap();
        for _ in 0..256 {
            if c.request(&p, h, abi::ADVANCE, epoch).unwrap() == 11 {
                break;
            }
        }
        assert_eq!(c.query(&p, h, epoch).unwrap().phase, 11);
        let (route, peer) = ChannelEnd::pair();
        Self {
            c,
            p,
            h,
            epoch,
            route,
            _peer: RefCell::new(Some(peer)),
        }
    }
    fn session(&self, span: u64) -> Arc<super::empty::PmgrSession> {
        let floor = crate::time::now_ns();
        self.c
            .fixture_session(
                &self.p,
                self.h,
                self.epoch,
                self.route.clone(),
                floor,
                floor + span,
            )
            .unwrap()
    }
    fn close(&self) {
        let e = self.p.handles.lock().remove(self.h).unwrap();
        self.c.handle_closed(&self.p, self.h, &e);
    }
    fn calls(&self) -> usize {
        self.c.gate.lock().1.calls
    }
}
pub(crate) fn run() {
    assert_eq!(crate::cpu::index(), 0);
    enrollment_cases();
    enrollment_failures();
    // Success owns actual four pmm frames and keeps all kernel object references
    // after every transient controller/session/caller reference is dropped.
    let c = Case::new();
    let root = Registry::fixture_new();
    let session = c.session(100_000_000);
    let process = Arc::downgrade(&c.p);
    let account = Arc::downgrade(&c.p.account);
    let resource = Arc::downgrade(&c.c.binding.lock().as_ref().unwrap().resource);
    let route = Arc::downgrade(&c.route);
    let charged = c.p.account.stats()[0];
    let calls = c.calls();
    c.c.fixture_empty(root, &c.p, c.h, c.epoch, session.clone(), |_| {
        assert!(
            c.c.gate.try_lock().is_some(),
            "allocator/zero checkpoints outside Gate"
        );
        assert!(root.fixture_reserved());
    })
    .unwrap();
    let (stage, fault, bytes, physical) = root.fixture_state();
    assert_eq!(stage, Stage::RootRetainedAwaitingFreshGuard);
    assert_eq!(fault, None);
    assert_eq!(bytes, ROOT_BYTES);
    assert_eq!(c.p.account.stats()[0], charged + ROOT_BYTES);
    assert_eq!(c.calls(), calls, "no deny IO after terminal phase");
    let physical = physical.unwrap();
    assert_eq!(physical % ROOT_BYTES, 0);
    for i in 0..2048 {
        assert_eq!(
            unsafe { ((crate::mem::virt(physical) as *const u64).add(i)).read_volatile() },
            0
        );
    }
    assert_eq!(
        c.c.fixture_empty(root, &c.p, c.h, c.epoch, session.clone(), |_| {}),
        Err(Fault::Reused)
    );
    let mut powered = original();
    powered[14] = 0x102;
    powered[21] = 4;
    powered[24] = 0;
    powered[8] = 0x2ff;
    assert_eq!(root.fixture_predicate(&powered), Ok(()));
    powered[9] |= 1;
    assert_eq!(root.fixture_predicate(&powered), Err(Fault::Guard));
    drop(session);
    drop(c);
    assert!(
        process.upgrade().is_some()
            && account.upgrade().is_some()
            && resource.upgrade().is_some()
            && route.upgrade().is_some()
    );
    assert_eq!(root.fixture_state().3, Some(physical));
    crate::println!(
        "sio-empty: actual permanent Process/resource/account/route and four zero root frames retained; no IO"
    );

    // Real wrong Process/resource/slot/epoch and absent deny completion reject
    // before the fixed root slot is consumed or any root frame is allocated.
    let c = Case::new();
    let session = c.session(100_000_000);
    let other = Case::new();
    let same_kind = Arc::new(Resource {
        kind: Kind::SioAdmacDeny,
        base: abi::SCOPE,
        size: 1,
    });
    let wrong_slot =
        c.p.handles
            .lock()
            .insert(Entry::with_rights(
                Object::Resource(same_kind),
                rights::READ | rights::WRITE,
            ))
            .unwrap();
    for (p, h, epoch) in [
        (&other.p, other.h, c.epoch),
        (&c.p, wrong_slot, c.epoch),
        (&c.p, c.h, c.epoch + 1),
    ] {
        let root = Registry::fixture_new();
        assert_eq!(
            c.c.fixture_empty(root, p, h, epoch, session.clone(), |_| {}),
            Err(Fault::Binding)
        );
        assert!(!root.fixture_reserved());
    }
    let root = Registry::fixture_new();
    assert_eq!(
        other
            .c
            .fixture_empty(root, &other.p, other.h, other.epoch, session, |_| {}),
        Err(Fault::Binding)
    );
    assert!(!root.fixture_reserved());
    crate::println!("sio-empty: actual wrong owner/resource/slot/epoch rejected before custody");

    // Cancellation/fault at every outside-Gate checkpoint; allocations that
    // completed before observed loss remain permanently charged and recorded.
    for at in 0..4 {
        for kind in 0..4 {
            let c = Case::new();
            let root = Registry::fixture_new();
            let session = c.session(100_000_000);
            let calls = c.calls();
            let hit = Cell::new(false);
            let result =
                c.c.fixture_empty(root, &c.p, c.h, c.epoch, session, |point| {
                    assert!(c.c.gate.try_lock().is_some());
                    if point == at && !hit.replace(true) {
                        if point == 2 {
                            let p = root.fixture_state().3.unwrap();
                            unsafe {
                                (crate::mem::virt(p) as *mut u64)
                                    .write_volatile(0x5a5a5a5a5a5a5a5a);
                            }
                        }
                        match kind {
                            0 => c.close(),
                            1 => {
                                c.p.begin_dying();
                            }
                            2 => c.c.fault(769, crate::time::now_ns()),
                            _ => drop(c._peer.borrow_mut().take()),
                        }
                    }
                });
            let expected = if kind == 2 { Fault::Irq } else { Fault::Closed };
            assert_eq!(result, Err(expected));
            assert!(hit.get());
            let (stage, fault, bytes, p) = root.fixture_state();
            assert_eq!(stage, Stage::FaultRetained);
            assert_eq!(fault, Some(expected));
            assert_eq!(bytes, ROOT_BYTES);
            assert_eq!(p.is_some(), at >= 2);
            if at == 2 {
                assert_eq!(
                    unsafe { (crate::mem::virt(p.unwrap()) as *const u64).read_volatile() },
                    0x5a5a5a5a5a5a5a5a,
                    "no zero after observed loss"
                );
            }
            assert_eq!(c.calls(), calls);
        }
    }
    crate::println!(
        "sio-empty: actual handle close/death/IRQ at all four checkpoints retains charge and any root; no later IO"
    );

    // Budget failure consumes registry identity, with no physical attempt. The
    // standard pmm injection then proves allocation None keeps its full charge.
    let c = Case::new();
    let root = Registry::fixture_new();
    let session = c.session(100_000_000);
    let stats = c.p.account.stats();
    let _full = c.p.account.reserve(stats[2] - stats[0]).unwrap();
    assert_eq!(
        c.c.fixture_empty(root, &c.p, c.h, c.epoch, session, |_| {}),
        Err(Fault::Budget)
    );
    assert_eq!(
        root.fixture_state(),
        (Stage::FaultRetained, Some(Fault::Budget), 0, None)
    );
    let c = Case::new();
    let root = Registry::fixture_new();
    let session = c.session(100_000_000);
    crate::mem::fail_after(0);
    let result = c.c.fixture_empty(root, &c.p, c.h, c.epoch, session, |_| {});
    crate::mem::fail_after(-1);
    assert_eq!(result, Err(Fault::Allocation));
    assert_eq!(
        root.fixture_state(),
        (
            Stage::FaultRetained,
            Some(Fault::Allocation),
            ROOT_BYTES,
            None
        )
    );
    crate::println!(
        "sio-empty: actual account/pmm allocation failures retain consumed custody and reservations"
    );

    for at in 0..4 {
        let c = Case::new();
        let root = Registry::fixture_new();
        let session = c.session(2_000_000);
        let until = crate::time::now_ns() + 3_000_000;
        assert_eq!(
            c.c.fixture_empty(root, &c.p, c.h, c.epoch, session, |point| {
                if point == at {
                    while crate::time::now_ns() < until {
                        core::hint::spin_loop();
                    }
                }
            }),
            Err(Fault::Deadline)
        );
        let (stage, fault, bytes, p) = root.fixture_state();
        assert_eq!(stage, Stage::FaultRetained);
        assert_eq!(fault, Some(Fault::Deadline));
        assert_eq!(bytes, ROOT_BYTES);
        assert_eq!(p.is_some(), at >= 2);
    }
    for kind in 0..3 {
        let c = Case::new();
        let root = Registry::fixture_new();
        let now = crate::time::now_ns();
        let (floor, deadline, expected) = match kind {
            0 => (now + 1_000_000, now + 2_000_000, Fault::Clock),
            1 => (now - 1000, now - 1, Fault::Deadline),
            _ => (now, now + 100_000_001, Fault::Deadline),
        };
        let session =
            c.c.fixture_session(&c.p, c.h, c.epoch, c.route.clone(), floor, deadline)
                .unwrap();
        assert_eq!(
            c.c.fixture_empty(root, &c.p, c.h, c.epoch, session, |_| {}),
            Err(expected)
        );
        assert!(!root.fixture_reserved());
    }
    // A closed exact private channel is read from its real kernel object, not
    // represented by a public ready/closed Boolean.
    let c = Case::new();
    let root = Registry::fixture_new();
    let session = c.session(100_000_000);
    drop(c._peer.borrow_mut().take());
    assert_eq!(
        c.c.fixture_empty(root, &c.p, c.h, c.epoch, session, |_| {}),
        Err(Fault::Closed)
    );
    assert!(!root.fixture_reserved());
    crate::println!(
        "sio-empty: actual deadlines/channel closure retained; native correlation/fresh hardware boundary remains closed"
    );
}

impl super::fresh::ReadIo for Bus {
    fn now(&mut self) -> u64 {
        self.guard_clock.unwrap_or_else(crate::time::now_ns)
    }
    fn read(&mut self, r: super::fresh::Register, _floor:u64, _deadline:u64) -> Result<u32, Fault> {
        let r = match r {
            super::fresh::Register::Power(o) => Read::Power(o),
            super::fresh::Register::Shutdown => Read::Shutdown,
            super::fresh::Register::Dart(o) => Read::Dart(o),
        };
        self.calls += 1;
        let value = unsafe { (&self.words[index(r)] as *const u32).read_volatile() };
        if let Some(l) = self.trip.take() {
            l.record(super::core::IrqRecord {
                source: 769,
                ..Default::default()
            });
        }
        Ok(value)
    }
}
fn enrollment_cases() {
    use crate::{board::pmgr_owner::LEDGER, platform::owner};
    use bootinfo::apple_pmgr::{BASE, PAGE_BYTES};
    use dross_abi::sio_admac_guard as g;
    let c = Case::new();
    let ledger = &LEDGER;
    let issued = ledger.issue().unwrap();
    assert!(ledger.issue().is_none());
    let pmgr =
        c.p.handles
            .lock()
            .insert(Entry::with_rights(
                Object::Resource(issued.clone()),
                rights::READ | rights::WRITE | rights::TRANSFER,
            ))
            .unwrap();
    let entry = owner::derive_physical(&c.p, pmgr, BASE, PAGE_BYTES, true).unwrap().unwrap();
    assert_eq!(entry.check_transfer(), Err(dross_abi::Error::AccessDenied));
    assert_eq!(entry.rights, rights::READ | rights::WRITE | rights::MAP);
    let Object::Memory(memory) = &entry.object else {
        panic!("PMGR Memory")
    };
    owner::authorize_mapping(&c.p, memory, entry.rights).unwrap();
    let outsider = Process::new_in("pmgr-outsider", Account::new(1 << 20)).unwrap();
    assert_eq!(
        owner::authorize_mapping(&outsider, memory, entry.rights),
        Err(dross_abi::Error::AccessDenied)
    );
    owner::authorize_mapping(&outsider, memory, rights::READ | rights::MAP).unwrap();
    let ro = outsider
        .handles
        .lock()
        .insert(Entry::with_rights(
            Object::Resource(Arc::new(Resource {
                kind: Kind::Physical,
                base: BASE,
                size: PAGE_BYTES,
            })),
            rights::READ,
        ))
        .unwrap();
    assert!(
        ledger
            .map(&outsider, ro, BASE, PAGE_BYTES)
            .unwrap()
            .is_none()
    );
    assert!(crate::memory::Memory::sliced(memory.clone(), 0, PAGE_BYTES).is_err());
    // QEMU only admits its UART Device extent. Build page-table metadata but
    // never load/store that device; prepare_copy rejects every !is_ram mapping.
    let copy_device = Arc::new(crate::memory::Memory::device(0x09000000, 4096));
    c.p.aspace
        .map_restricted(
            copy_device,
            0,
            4096,
            0,
            dross_abi::vm::READ | dross_abi::vm::WRITE,
            dross_abi::vm::READ | dross_abi::vm::WRITE,
            entry.rights,
        )
        .unwrap();
    assert!(
        c.p.aspace
            .prepare_copy(outsider.account.clone(), outsider.account.clone(), false)
            .is_err()
    );
    assert!(
        c.p.aspace
            .prepare_copy(outsider.account.clone(), outsider.account.clone(), true)
            .is_err()
    );
    assert_eq!(
        c.p.handles.lock().get(pmgr).unwrap().rights,
        rights::READ | rights::WRITE
    );
    assert!(ledger.map(&c.p, pmgr, BASE, PAGE_BYTES).is_err());
    let fake =
        c.p.handles
            .lock()
            .insert(Entry::with_rights(
                Object::Resource(Arc::new(Resource {
                    kind: Kind::Physical,
                    base: BASE,
                    size: PAGE_BYTES,
                })),
                rights::READ | rights::WRITE,
            ))
            .unwrap();
    assert!(ledger.map(&c.p, fake, BASE, PAGE_BYTES).is_err());
    assert!(ledger.authenticate(&c.p, fake).is_err());
    assert!(ledger.map(&c.p, pmgr, BASE - 4096, PAGE_BYTES * 2).is_err());
    let route =
        c.p.handles
            .lock()
            .insert(Entry::new(Object::Channel(c.route.clone())))
            .unwrap();
    // This case runs only in the opted-in QEMU audit, so the production
    // registry can exercise the actual Channel close callback.
    let root = &super::empty::ROOT;
    let mut r = g::Request {
        op: g::ENROLL,
        deny: c.h,
        pmgr,
        route,
        deny_epoch: c.epoch,
        deadline: crate::time::now_ns() + 100_000_000,
        epoch: 0,
    };
    let enrolled = c.c.fixture_guard(root, ledger, &c.p, r).unwrap();
    assert_eq!(enrolled.phase, g::PHASE_ROOT_RETAINED);
    assert_eq!(enrolled.root_bytes, 16384);
    let physical = root.fixture_state().3;
    c.c.gate.lock().1.words[8] = 0x2ff;
    let calls = c.calls();
    r.op = g::CAPTURE;
    r.epoch = 1;
    let a = c.c.fixture_guard(root, ledger, &c.p, r).unwrap();
    assert_eq!(a.generation, 1);
    assert_eq!(a.loads, 944);
    assert!(a.started >= a.previous_end && a.finished >= a.started);
    let b = c.c.fixture_guard(root, ledger, &c.p, r).unwrap();
    assert_eq!(b.generation, 2);
    assert!(b.previous_end >= a.finished && b.started >= b.previous_end);
    assert_eq!(c.calls() - calls, 1888);
    assert_eq!(root.fixture_state().3, physical);
    assert!(c.c.fixture_guard(root, ledger, &c.p, r).is_err());
    assert_eq!(c.calls() - calls, 1888);
    let mut wrong = r;
    wrong.pmgr = fake;
    assert!(c.c.fixture_guard(root, ledger, &c.p, wrong).is_err());
    let writer = ledger.authenticate(&c.p, pmgr).unwrap();
    let held = c.c.empty_held(&c.p, c.h, c.epoch).unwrap();
    let session = root.session(&held, writer, &c.route).unwrap();
    let alias = c.p.handles.lock().insert(Entry::new(Object::Channel(c.route.clone()))).unwrap();
    crate::syscall::close_handle(&c.p, alias).unwrap();
    assert_eq!(session.live(), Ok(()));
    crate::syscall::close_handle(&c.p, route).unwrap();
    assert_eq!(session.live(), Err(Fault::Closed));
    assert_eq!(root.fixture_state().3, physical);
    crate::println!("sio-enroll: owner event closed the exact guard route and retained custody");
    let wrong_slot = c.p.handles.lock().insert(Entry::with_rights(
        Object::Resource(issued.clone()), rights::READ,
    )).unwrap();
    crate::syscall::close_handle(&c.p, wrong_slot).unwrap();
    assert!(ledger.authenticate(&c.p, pmgr).unwrap().live());
    assert_eq!(c.p.handles.lock().get(pmgr).unwrap().check_transfer(),
        Err(dross_abi::Error::AccessDenied));
    crate::syscall::close_handle(&c.p, pmgr).unwrap();
    assert_eq!(crate::syscall::close_handle(&c.p, pmgr), Err(dross_abi::Error::BadHandle));
    assert!(ledger.authenticate(&c.p, pmgr).is_err());
    assert_eq!(owner::authorize_mapping(&c.p, memory, entry.rights),
        Err(dross_abi::Error::AccessDenied));
    assert!(c.c.fixture_guard(root, ledger, &c.p, r).is_err());
    assert_eq!(root.fixture_state().3, physical);
    let successor = outsider.handles.lock().insert(Entry::with_rights(
        Object::Resource(issued), rights::READ | rights::WRITE,
    )).unwrap();
    owner::derive_physical(&outsider, successor, BASE, PAGE_BYTES, true).unwrap().unwrap();
    assert!(ledger.authenticate(&outsider, successor).unwrap().live());
    outsider.begin_dying();
    assert!(ledger.authenticate(&outsider, successor).is_err());
    assert_eq!(owner::authorize_mapping(&outsider, memory, entry.rights),
        Err(dross_abi::Error::AccessDenied));
    crate::println!("pmgr-owner: boundary derivation, destination rights, exact close, and dying writer passed");
    crate::println!(
        "sio-enroll: real PMGR provenance/nondelegable writer, native context, two fresh944-load frames, watermarks and no publication passed"
    );
}

fn native_case() -> (Case, &'static crate::board::pmgr_owner::Ledger, u32, u32) {
    use bootinfo::apple_pmgr::{BASE, PAGE_BYTES};
    let c = Case::new();
    let l = crate::board::pmgr_owner::Ledger::fixture();
    let h =
        c.p.handles
            .lock()
            .insert(Entry::with_rights(
                Object::Resource(l.issue().unwrap()),
                rights::READ | rights::WRITE | rights::TRANSFER,
            ))
            .unwrap();
    let _permanent = l.map(&c.p, h, BASE, PAGE_BYTES).unwrap().unwrap();
    let route =
        c.p.handles
            .lock()
            .insert(Entry::new(Object::Channel(c.route.clone())))
            .unwrap();
    (c, l, h, route)
}
fn enrollment_failures() {
    use dross_abi::sio_admac_guard as g;
    for mode in 0..9 {
        let (c, l, pmgr, route) = native_case();
        let root = Registry::fixture_new();
        let mut r = g::Request {
            op: g::ENROLL,
            deny: c.h,
            pmgr,
            route,
            deny_epoch: c.epoch,
            deadline: crate::time::now_ns() + 100_000_000,
            epoch: 0,
        };
        let enrolled = c.c.fixture_guard(root, l, &c.p, r).unwrap();
        let physical = root.fixture_state().3;
        c.c.gate.lock().1.words[8] = 0x2ff;
        r.op = g::CAPTURE;
        r.epoch = 1;
        match mode {
            0 => c.c.gate.lock().1.guard_clock = Some(r.deadline + 1),
            1 => c.c.gate.lock().1.guard_clock = Some(enrolled.floor - 1),
            2 => c.c.gate.lock().1.words[9] |= 1,
            3 => c.c.gate.lock().1.words[24] = 0x106,
            4 => c.c.gate.lock().1.trip = Some(c.c.latch),
            5 => {
                drop(c._peer.borrow_mut().take());
            }
            6 => {
                let e = c.p.handles.lock().remove(pmgr).unwrap();
                l.closed(&c.p, pmgr, &e);
            }
            7 => {
                let e = c.p.handles.lock().remove(route).unwrap();
                root.handle_closed(&c.p, route, &e);
            }
            _ => r.deadline += 1,
        }
        assert!(
            c.c.fixture_guard(root, l, &c.p, r).is_err(),
            "native guard failure {mode}"
        );
        let calls = c.calls();
        assert!(c.c.fixture_guard(root, l, &c.p, r).is_err());
        assert_eq!(c.calls(), calls, "no loads after observed closure/failure");
        assert_eq!(
            root.fixture_state().3,
            physical,
            "permanent root on failure {mode}"
        );
        assert!(root.report().unwrap().5.is_none(), "no successful frame");
    }
    for point in 0..4 {
        let (c, l, pmgr, route) = native_case();
        let root = Registry::fixture_new();
        let held = c.c.empty_held(&c.p, c.h, c.epoch).unwrap();
        let now = crate::time::now_ns();
        let session = Arc::new(
            super::empty::PmgrSession::native(
                &held,
                l.authenticate(&c.p, pmgr).unwrap(),
                c.route.clone(),
                route,
                now,
                now + 100_000_000,
            )
            .unwrap(),
        );
        let before = c.calls();
        assert_eq!(
            c.c.fixture_empty(root, &c.p, c.h, c.epoch, session, |at| {
                assert!(c.c.gate.try_lock().is_some());
                if at == point {
                    let e = c.p.handles.lock().remove(pmgr).unwrap();
                    l.closed(&c.p, pmgr, &e);
                }
            }),
            Err(Fault::Closed)
        );
        let state = root.fixture_state();
        assert_eq!(state.2, ROOT_BYTES);
        assert_eq!(state.3.is_some(), point >= 2);
        assert_eq!(c.calls(), before);
    }
    crate::println!(
        "sio-enroll: actual clock/fault/route/writer/epoch failures and allocation uncertainty retained; no publication/stores/retry passed"
    );
}
