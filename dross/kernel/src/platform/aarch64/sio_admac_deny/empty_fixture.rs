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
