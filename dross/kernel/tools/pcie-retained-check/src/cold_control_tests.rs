//! Actual Resource/HandleTable, syscall and factory/Group/native hooks over CPU
//! register models. IRQ hardware routing and physical stop remain unproved.
use super::*;
use crate::{
    cold_control,
    object::{Entry, Object},
    resource::{Kind, Resource},
};
use dross_abi::{pcie_cold_deny as abi, rights};
type Control = cold_control::Controller<Controlled>;
std::thread_local! {static ACTIVE:std::cell::Cell<Option<&'static Control>>=const{std::cell::Cell::new(None)};}
pub(crate) fn pcie_cold_deny_request(
    p: &Arc<crate::Process>,
    h: u32,
    o: u64,
    e: u64,
    a: u64,
    i: u64,
    floor: u64,
) -> Result<u64, Error> {
    ACTIVE.with(|c| c.get().unwrap().request(p, h, o, e, a, i, floor))
}
pub(crate) fn pcie_cold_deny_handle_closed(p: &crate::Process, h: u32, e: &Entry) {
    ACTIVE.with(|c| c.get().unwrap().handle_closed(p, h, e))
}
mod syscall {
    use super::*;
    use crate::Process;
    type R = Result<u64, Error>;
    include!(concat!(env!("OUT_DIR"), "/cold-syscall.rs"));
    pub fn call(p: &Arc<crate::Process>, a: [u64; 6]) -> R {
        pcie_cold_deny(p, a)
    }
}
fn grant(p: &Arc<crate::Process>, kind: Kind, base: u64, size: u64, access: u32) -> u32 {
    p.handles
        .lock()
        .insert(Entry::with_rights(
            Object::Resource(Arc::new(Resource { kind, base, size })),
            access,
        ))
        .unwrap()
}
fn activate(c: &'static Control) {
    ACTIVE.with(|v| v.set(Some(c)))
}
fn call(
    p: &Arc<crate::Process>,
    h: u32,
    op: u64,
    epoch: u64,
    arg: u64,
    index: u64,
) -> Result<u64, Error> {
    current(p, || syscall::call(p, [h as u64, op, epoch, arg, index, 0]))
}
fn fixture() -> (
    &'static Group<Controlled>,
    &'static Bridge,
    Arc<crate::Process>,
    Arc<Mutex<Device>>,
    &'static Control,
    u32,
) {
    let (g, b, p, d) = setup();
    let c = Box::leak(Box::new(Control::new(g)));
    activate(c);
    let h = grant(&p, Kind::PcieColdDeny, abi::SCOPE, 1, 0x13);
    (g, b, p, d, c, h)
}
#[test]
fn syscall122_actual_factory_creates_only_deny_and_returns_unchanged_deadline_full_cached_snapshots()
 {
    assert_eq!(dross_abi::sys::PCIE_COLD_DENY, 122);
    let (g, b, p, d, _, h) = fixture();
    // Invalid stale error/TLB opcode bits are preserved as raw evidence,
    // rather than reporting the masked expected value as if it were read.
    d.lock().unwrap().dart[0x100 / 4] = 0x1234;
    d.lock().unwrap().dart[0x80 / 4] = 0x5678;
    assert_eq!(p.handles.lock().get(h).unwrap().rights, 0x13);
    assert!(
        call(&p, h, abi::BEGIN, 0, DEADLINE, 0)
            .is_ok_and(|watermark| watermark > 0 && watermark < DEADLINE)
    );
    assert_eq!(
        b.signals
            .context
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .deadline(),
        DEADLINE
    );
    assert_eq!(
        p.handles.lock().get(h).unwrap().rights,
        rights::READ | rights::WRITE
    );
    assert_eq!(call(&p, h, abi::INFO, 1, 0, 3), Ok(DEADLINE));
    assert_eq!(call(&p, h, abi::INFO, 1, 0, 4), Ok(abi::PHASE_DENY_ONLY));
    assert_eq!(call(&p, h, abi::INFO, 1, 0, 5), Ok(49));
    let watermark = call(&p, h, abi::CHECK, 1, 0, 0).unwrap();
    assert!(watermark > 0 && watermark < DEADLINE);
    let before = io_counts(&d);
    for which in 0..2 {
        let count = call(&p, h, abi::INFO, 1, 0, 6 + which).unwrap();
        assert!(count > 64 + 33 && count <= 4096 + 12 + 64 + 33);
        let mut tcr = 0;
        let mut ttbr = 0;
        let mut enable = 0;
        let mut config = 0;
        let mut routes = 0;
        for i in 0..count {
            let word = call(&p, h, abi::WORD, 1, which, i).unwrap();
            let key = (word >> 32) as u32;
            let v = word as u32;
            match key >> 28 {
                1 => {
                    config += 1;
                }
                3 => {
                    if key & 0xffff >= 0x828 {
                        routes += 1;
                        assert_eq!(v & 0x80000000, 0);
                    } else {
                        assert!([0x124, 0x128, 0x168].contains(&(key & 0xffff)));
                        assert_eq!(v, 0);
                    }
                }
                2 => match key & 0xffff {
                    0xc00 => {
                        enable += 1;
                        assert_eq!(v, if which == 0 { 0 } else { 0xffff });
                    }
                    o if (0x1000..0x1040).contains(&o) => {
                        tcr += 1;
                        assert_eq!(v, if which == 0 { 1 } else { 0 });
                    }
                    o if (0x1400..0x1440).contains(&o) => {
                        ttbr += 1;
                        assert_eq!(v, 0);
                    }
                    o if [0, 4, 8, 12].contains(&o) => assert_eq!(v, J413.params[o as usize / 4]),
                    0x200 | 0x208 | 0x104 => assert_eq!(v, 0),
                    0x100 => assert_eq!(v, 0x1234),
                    0x80 => assert_eq!(v, if which == 0 { 0x5678 } else { 0x10f }),
                    _ => panic!("unknown DART register"),
                },
                _ => panic!("unknown key"),
            }
        }
        assert_eq!((tcr, ttbr, enable, routes), (16, 16, 1, 64));
        assert!(config >= 48);
        assert_eq!(
            call(&p, h, abi::WORD, 1, which, count),
            Err(Error::OutOfRange)
        );
    }
    assert_eq!(io_counts(&d), before);
    assert_eq!(d.lock().unwrap().table_calls, 0);
    assert!(d.lock().unwrap().ptes.is_empty());
    assert!(matches!(
        crate::owner::View::create(g, &p, SCOPE),
        Err(Error::Busy)
    ));
    assert_eq!(call(&p, h, abi::BEGIN, 0, DEADLINE, 0), Err(Error::Busy));
    assert_eq!(io_counts(&d), before);
    syscall::close_handle(&p, h).unwrap();
    assert!(b.controller.closed());
    assert_eq!(io_counts(&d), before);
}
#[test]
fn exact_type_rights_scope_cardinality_and_syscall_reserved_fields_reject_before_io_or_consumption()
{
    let (_, _, p, d, _, h) = fixture();
    for (kind, base, size, access, expected) in [
        (Kind::SocDma, abi::SCOPE, 1, 0x13, Error::WrongType),
        (Kind::Physical, abi::SCOPE, 1, 0x13, Error::WrongType),
        (
            Kind::PcieColdDeny,
            abi::SCOPE + 1,
            1,
            0x13,
            Error::AccessDenied,
        ),
        (Kind::PcieColdDeny, abi::SCOPE, 2, 0x13, Error::AccessDenied),
        (
            Kind::PcieColdDeny,
            abi::SCOPE,
            1,
            rights::READ,
            Error::AccessDenied,
        ),
    ] {
        let bad = grant(&p, kind, base, size, access);
        assert_eq!(call(&p, bad, abi::BEGIN, 0, DEADLINE, 0), Err(expected));
    }
    assert_eq!(
        current(&p, || syscall::call(&p, [h as u64, abi::CHECK, 1, 0, 0, 1])),
        Err(Error::InvalidArgs)
    );
    assert_eq!(
        current(&p, || syscall::call(
            &p,
            [u32::MAX as u64 + 1, 0, 0, DEADLINE, 0, 0]
        )),
        Err(Error::BadHandle)
    );
    assert_eq!(
        call(&p, h, abi::BEGIN, 1, DEADLINE, 0),
        Err(Error::InvalidArgs)
    );
    assert_eq!(
        call(&p, h, abi::BEGIN, 0, DEADLINE, 1),
        Err(Error::InvalidArgs)
    );
    assert_eq!(io_counts(&d), (0, 0));
    assert!(
        call(&p, h, abi::BEGIN, 0, DEADLINE, 0)
            .is_ok_and(|watermark| watermark > 0 && watermark < DEADLINE)
    );
}
#[test]
fn exact_process_slot_resource_epoch_and_current_principal_are_required_without_late_access() {
    let (_, _, p, d, c, h) = fixture();
    assert!(
        call(&p, h, abi::BEGIN, 0, DEADLINE, 0)
            .is_ok_and(|watermark| watermark > 0 && watermark < DEADLINE)
    );
    let before = io_counts(&d);
    let other = crate::Process::new(p.account.clone());
    let foreign = grant(&other, Kind::PcieColdDeny, abi::SCOPE, 1, 0x13);
    assert_eq!(
        call(&other, foreign, abi::CHECK, 1, 0, 0),
        Err(Error::AccessDenied)
    );
    assert_eq!(
        current(&other, || c.request(&p, h, abi::CHECK, 1, 0, 0, 0)),
        Err(Error::AccessDenied)
    );
    for epoch in [0, 2, u64::MAX] {
        assert_eq!(
            call(&p, h, abi::CHECK, epoch, 0, 0),
            Err(Error::AccessDenied)
        );
    }
    // Kernel-only duplicate injection: numeric aliases cannot gain control.
    let alias = {
        let mut t = p.handles.lock();
        let e = t.get(h).unwrap().clone();
        t.insert(e).unwrap()
    };
    assert_eq!(
        call(&p, alias, abi::CHECK, 1, 0, 0),
        Err(Error::AccessDenied)
    );
    let other_resource = grant(&p, Kind::PcieColdDeny, abi::SCOPE, 1, 0x13);
    assert_eq!(
        call(&p, other_resource, abi::CHECK, 1, 0, 0),
        Err(Error::AccessDenied)
    );
    assert_eq!(io_counts(&d), before);
}
#[test]
fn invalid_original_budget_consumes_one_use_before_any_mmio_and_never_renews() {
    for deadline in [0, 1, abi::MAX_RUN_NS + 100, u64::MAX] {
        let (g, _, p, d, _, h) = fixture();
        assert!(call(&p, h, abi::BEGIN, 0, deadline, 0).is_err());
        assert_eq!(io_counts(&d), (0, 0));
        assert_eq!(call(&p, h, abi::INFO, 1, 0, 3), Ok(deadline));
        assert_eq!(call(&p, h, abi::BEGIN, 0, DEADLINE, 0), Err(Error::Busy));
        assert!(matches!(
            crate::owner::View::create(g, &p, SCOPE),
            Err(Error::Busy)
        ));
        assert_eq!(io_counts(&d), (0, 0));
    }
}
#[test]
fn fault_death_expiry_and_slot_close_preserve_cached_evidence_without_later_device_access() {
    for mode in 0..4 {
        let (g, b, p, d, _, h) = fixture();
        assert!(
            call(&p, h, abi::BEGIN, 0, DEADLINE, 0)
                .is_ok_and(|watermark| watermark > 0 && watermark < DEADLINE)
        );
        match mode {
            0 => {
                b.signals.pending.store(824, Ordering::Release);
            }
            1 => {
                p.dying.store(true, Ordering::Release);
                g.process_dying(&p);
            }
            2 => {
                d.lock().unwrap().now = DEADLINE;
            }
            _ => {
                syscall::close_handle(&p, h).unwrap();
            }
        }
        let before = io_counts(&d);
        assert!(call(&p, h, abi::CHECK, 1, 0, 0).is_err());
        assert_eq!(io_counts(&d), before);
        if mode != 3 {
            assert_eq!(call(&p, h, abi::INFO, 1, 0, 3), Ok(DEADLINE));
            assert!(call(&p, h, abi::WORD, 1, 1, 0).is_ok());
        }
        assert_eq!(io_counts(&d), before);
        assert!(b.controller.closed());
        assert!(call(&p, h, abi::BEGIN, 0, DEADLINE, 0).is_err());
    }
}
#[test]
fn early_and_late_native_hook_faults_never_return_epoch_and_failed_factory_cannot_retry() {
    for store in [None, Some(0), Some(15), Some(48)] {
        let (_, b, p, d, _, h) = fixture();
        if let Some(n) = store {
            b.signals.pending_store.store(n, Ordering::Release)
        } else {
            b.signals.pending.store(781, Ordering::Release)
        };
        assert!(call(&p, h, abi::BEGIN, 0, DEADLINE, 0).is_err());
        let before = io_counts(&d);
        assert_eq!(before.1, store.map_or(0, |n| n + 1));
        assert_eq!(call(&p, h, abi::BEGIN, 0, DEADLINE, 0), Err(Error::Busy));
        assert!(call(&p, h, abi::CHECK, 1, 0, 0).is_err());
        assert_eq!(call(&p, h, abi::INFO, 1, 0, 3), Ok(DEADLINE));
        assert_eq!(
            call(&p, h, abi::FAULT, 1, 0, 0),
            Ok(if store.is_some() { 782 } else { 781 })
        );
        assert_eq!(call(&p, h, abi::FAULT, 1, 0, 4), Ok(before.1 as u64));
        for index in 0..45 {
            assert!(call(&p, h, abi::FAULT, 1, 0, index).is_ok());
        }
        assert_eq!(io_counts(&d), before);
        assert!(b.controller.closed());
    }
}
#[test]
fn close_unconsumed_factory_and_prepublication_cancellation_never_write_or_convert_legacy() {
    let (g, _, p, d, c, h) = fixture();
    syscall::close_handle(&p, h).unwrap();
    assert_eq!(io_counts(&d), (0, 0));
    assert_eq!(
        call(&p, h, abi::BEGIN, 0, DEADLINE, 0),
        Err(Error::BadHandle)
    );
    // The unconsumed authority held no hardware; old CREATE still owns its
    // existing one-use behavior. No generated Domain is returned by this API.
    let cancelled = ::core::sync::atomic::AtomicBool::new(true);
    assert!(ColdDenyOnlyV1::consume_cancellable(g, &p, SCOPE, DEADLINE, &cancelled, 0).is_err());
    assert_eq!(io_counts(&d), (0, 0));
    assert!(c.request(&p, h, abi::BEGIN, 0, DEADLINE, 0, 0).is_err());
}

#[test]
fn refused_competing_factory_cannot_read_another_group_owner_cached_evidence_or_close_it() {
    let (g, b, owner, d) = setup();
    let live = current(&owner, || {
        ColdDenyOnlyV1::consume(g, &owner, SCOPE, DEADLINE, 0)
    })
    .unwrap();
    let other = crate::Process::new(owner.account.clone());
    let control = Box::leak(Box::new(Control::new(g)));
    activate(control);
    let h = grant(&other, Kind::PcieColdDeny, abi::SCOPE, 1, 0x13);
    let before = io_counts(&d);
    assert_eq!(
        call(&other, h, abi::BEGIN, 0, DEADLINE - 1, 0),
        Err(Error::Busy)
    );
    assert_eq!(call(&other, h, abi::INFO, 1, 0, 3), Ok(DEADLINE - 1));
    assert_eq!(
        call(&other, h, abi::INFO, 1, 0, 4),
        Err(Error::AccessDenied)
    );
    assert_eq!(
        call(&other, h, abi::WORD, 1, 0, 0),
        Err(Error::AccessDenied)
    );
    assert_eq!(
        call(&other, h, abi::FAULT, 1, 0, 0),
        Err(Error::AccessDenied)
    );
    syscall::close_handle(&other, h).unwrap();
    assert!(!b.controller.closed());
    assert!(live.check(&owner).is_ok());
    assert_eq!(io_counts(&d), before);
}

mod begin_clock {
    use super::*;
    use pcid::apple::link::{self as user, cold_deny as client};
    use std::{cell::RefCell, rc::Rc};
    #[derive(Default)]
    struct History {
        floor: u64,
        watermark: u64,
        rewind: u64,
        clock_reads: usize,
        checks: usize,
        begin_args: Option<[u64; 6]>,
    }
    struct Transport {
        process: Arc<crate::Process>,
        device: Arc<Mutex<Device>>,
        history: Rc<RefCell<History>>,
    }
    impl client::Calls for Transport {
        type Factory = u32;
        fn info(&mut self, h: &u32) -> Result<[u64; 6], Error> {
            let t = self.process.handles.lock();
            let e = t.get(*h)?;
            let Object::Resource(r) = &e.object else {
                return Err(Error::WrongType);
            };
            assert_eq!(r.kind, Kind::PcieColdDeny);
            Ok([8, e.rights as u64, r.size, 13, 0, r.base])
        }
        fn call(
            &mut self,
            h: &u32,
            op: u64,
            epoch: u64,
            arg: u64,
            index: u64,
            floor: u64,
        ) -> Result<u64, Error> {
            let args = abi::arguments(*h as u64, op, epoch, arg, index, floor);
            if op == abi::BEGIN {
                self.history.borrow_mut().begin_args = Some(args)
            }
            if op == abi::CHECK {
                // A fresh healthy kernel clock must NOT erase the earlier bad
                // user return sample. This reproduces the independent finding.
                self.history.borrow_mut().checks += 1;
                self.device.lock().unwrap().now = self.history.borrow().watermark + 1;
            }
            let result = current(&self.process, || syscall::call(&self.process, args));
            if op == abi::BEGIN && result.is_ok() {
                let cached = current(&self.process, || {
                    syscall::call(
                        &self.process,
                        abi::arguments(*h as u64, abi::INFO, 1, 0, 8, 0),
                    )
                })
                .unwrap();
                self.history.borrow_mut().watermark = cached;
            }
            result
        }
    }
    struct Hardware {
        caller: client::Caller<Transport>,
        device: Arc<Mutex<Device>>,
        history: Rc<RefCell<History>>,
        regress_return: bool,
    }
    impl client::Hardware for Hardware {
        fn cold_now(&mut self) -> u64 {
            let mut history = self.history.borrow_mut();
            let n = history.clock_reads;
            history.clock_reads += 1;
            if n == 0 {
                return history.floor;
            }
            if self.regress_return && n == 1 {
                history.rewind = history.floor + (history.watermark - history.floor) / 2;
                return history.rewind;
            }
            self.device.lock().unwrap().now + 1
        }
        fn begin(&mut self, d: u64, f: u64) -> Result<u64, Error> {
            self.caller.begin(d, f)
        }
        fn check(&mut self) -> Result<u64, Error> {
            self.caller.check()
        }
    }
    fn engine(
        regress_entry: bool,
        regress_return: bool,
    ) -> (
        user::Engine<Hardware>,
        Rc<RefCell<History>>,
        Arc<Mutex<Device>>,
    ) {
        let (_, _, p, d, _, h) = fixture();
        d.lock().unwrap().now = 500;
        let history = Rc::new(RefCell::new(History {
            floor: if regress_entry { 1000 } else { 100 },
            ..History::default()
        }));
        let caller = client::Caller::new(
            h,
            Transport {
                process: p,
                device: d.clone(),
                history: history.clone(),
            },
        )
        .unwrap();
        (
            user::Engine::new(Hardware {
                caller,
                device: d.clone(),
                history: history.clone(),
                regress_return,
            }),
            history,
            d,
        )
    }
    #[test]
    fn coupled_begin_entry_floor_rejects_regression_before_any_device_read_store_or_user_publication()
     {
        let (mut e, h, d) = engine(true, false);
        assert!(e.begin_cold_deny(DEADLINE).is_err());
        let history = h.borrow();
        assert_eq!(history.begin_args.unwrap()[3], DEADLINE);
        assert_eq!(history.begin_args.unwrap()[5], 1000);
        assert_eq!(io_counts(&d), (0, 0));
        assert_eq!(history.clock_reads, 1);
        assert_eq!(history.checks, 0);
        assert_eq!(e.phase(), user::Phase::ColdBeginning);
    }
    #[test]
    fn coupled_begin_return_watermark_rejects_regression_above_old_floor_before_check_or_publication()
     {
        let (mut e, h, d) = engine(false, true);
        assert!(e.begin_cold_deny(DEADLINE).is_err());
        let history = h.borrow();
        assert!(history.floor < history.rewind && history.rewind < history.watermark);
        assert_eq!(history.begin_args.unwrap()[5], history.floor);
        assert_eq!(history.clock_reads, 2);
        assert_eq!(history.checks, 0);
        assert_eq!(io_counts(&d).1, 49);
        assert_eq!(e.phase(), user::Phase::ColdBeginning);
    }
    #[test]
    fn coupled_monotonic_begin_preserves_original_deadline_and_retains_fixed_epoch_after_watermark()
    {
        let (mut e, h, d) = engine(false, false);
        assert_eq!(e.begin_cold_deny(DEADLINE), Ok(1));
        assert_eq!(e.phase(), user::Phase::ColdDenyRetained);
        let history = h.borrow();
        assert_eq!(history.begin_args.unwrap()[3], DEADLINE);
        assert!(history.watermark > history.floor);
        assert_eq!(history.checks, 1);
        assert_eq!(io_counts(&d).1, 49);
    }
}
