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
pub(crate) fn pcie_cold_deny_progress(p:&Arc<crate::Process>,h:u32,op:u64,epoch:u64,index:u64,stage:u8,outcome:u16){
    ACTIVE.with(|c|c.get().unwrap().progress_boundary(p,h,op,epoch,index,stage,outcome))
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
        topology_args: Option<[u64;6]>,
        topology_watermark:u64,
        regress_topology_entry:bool,
        regress_topology_clock:bool,
        diagnostics:usize,
        passive_args:Option<[u64;6]>,passive_watermark:u64,
        regress_passive_entry:bool,regress_passive_clock:bool,foreign_passive:bool,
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
            if op==abi::INFO || op==abi::WORD || op==abi::FAULT || op==abi::TOPOLOGY_WORD || op==abi::PASSIVE_WORD{
                self.history.borrow_mut().diagnostics+=1;
            }
            if op==abi::PASSIVE1{
                self.history.borrow_mut().passive_args=Some(args);
                if self.history.borrow().regress_passive_entry{self.device.lock().unwrap().now=floor-2;}
            }
            if op==abi::TOPOLOGY{
                self.history.borrow_mut().topology_args=Some(args);
                if self.history.borrow().regress_topology_entry{self.device.lock().unwrap().now=floor-2;}
            }
            if op == abi::BEGIN {
                self.history.borrow_mut().begin_args = Some(args)
            }
            if op == abi::CHECK {
                // A fresh healthy kernel clock must NOT erase the earlier bad
                // user return sample. This reproduces the independent finding.
                self.history.borrow_mut().checks += 1;
                self.device.lock().unwrap().now = self.history.borrow().watermark + 1;
            }
            let result = if op==abi::PASSIVE1 && self.history.borrow().foreign_passive{
                let other=crate::Process::new(self.process.account.clone());
                current(&other,||syscall::call(&self.process,args))
            }else{current(&self.process, || syscall::call(&self.process, args))};
            if op==abi::PASSIVE1{if let Ok(watermark)=result{self.history.borrow_mut().passive_watermark=watermark;}}
            if op==abi::TOPOLOGY{if let Ok(watermark)=result{self.history.borrow_mut().topology_watermark=watermark;}}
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
            if history.regress_passive_clock && history.passive_watermark!=0{
                let floor=history.passive_args.unwrap()[5];history.rewind=floor+(history.passive_watermark-floor)/2;return history.rewind;
            }
            if history.regress_topology_clock && history.topology_watermark!=0{
                let floor=history.topology_args.unwrap()[5];
                history.rewind=floor+(history.topology_watermark-floor)/2;
                return history.rewind;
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
        fn topology(&mut self,deadline:u64,floor:u64)->Result<u64,Error>{
            self.caller.topology(floor,deadline)
        }
        fn passive1(&mut self,deadline:u64,floor:u64)->Result<u64,Error>{self.caller.passive1(floor,deadline)}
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
    #[test]
    fn coupled_typed_caller_topology_preserves_floor_and_refuses_hook_return_regression(){
        for mode in 0..3{
            let (_,bridge,p,d,_,h)=fixture();
            *bridge.signals.topology_words.lock().unwrap()=crate::cold_topology::fixture();
            let history=Rc::new(RefCell::new(History::default()));
            let mut caller=client::Caller::new(h,Transport{process:p,device:d.clone(),history}).unwrap();
            let floor=caller.begin(DEADLINE,0).unwrap();
            if mode==1{d.lock().unwrap().now=floor-2;}
            if mode==2{bridge.signals.return_regress.store(4,Ordering::Release);}
            let result=caller.topology(floor,DEADLINE);
            if mode==0{
                assert!(result.is_ok_and(|watermark|watermark>floor && watermark<DEADLINE));
            }else{
                assert!(result.is_err());
                assert!(bridge.controller.closed());
            }
            assert_eq!(io_counts(&d).1,49);
        }
    }

    #[test]
    fn coupled_engine_topology_marshalling_and_clock_history_precede_diagnostics_or_success(){
        for mode in 0..4{
            let (_,bridge,p,d,_,h)=fixture();
            *bridge.signals.topology_words.lock().unwrap()=crate::cold_topology::fixture();
            let history=Rc::new(RefCell::new(History{floor:1,..History::default()}));
            let caller=client::Caller::new(h,Transport{process:p,device:d.clone(),history:history.clone()}).unwrap();
            let mut e=user::Engine::new(Hardware{caller,device:d.clone(),history:history.clone(),regress_return:false});
            e.begin_cold_deny(DEADLINE).unwrap();
            history.borrow_mut().diagnostics=0;
            history.borrow_mut().regress_topology_entry=mode==1;
            history.borrow_mut().regress_topology_clock=mode==3;
            if mode==2{bridge.signals.return_regress.store(4,Ordering::Release);}
            let before=io_counts(&d);
            let result=e.qualify_cold_topology(DEADLINE);
            let hist=history.borrow();
            let args=hist.topology_args.unwrap();
            assert_eq!(&args[..5],&[h as u64,abi::TOPOLOGY,1,0,0]);
            assert!(args[5]>0 && args[5]<DEADLINE);
            assert_eq!(hist.checks,1);
            assert_eq!(hist.diagnostics,0);
            if mode==0{
                assert_eq!(result,Ok(1));assert_eq!(e.phase(),user::Phase::ColdTopologyQualified);
            }else{
                assert!(result.is_err());assert_eq!(e.phase(),user::Phase::ColdTopologyObserving);
                if mode==1{
                    assert_eq!(io_counts(&d),before);assert_eq!(bridge.signals.topology_ops.load(Ordering::Acquire),0);
                }
                if mode==2{
                    let returned=bridge.signals.returned.lock().unwrap().unwrap();
                    assert_eq!(io_counts(&d),(returned.reads,returned.stores));
                }
                if mode==3{
                    assert!(args[5]<hist.rewind && hist.rewind<hist.topology_watermark);
                    assert_eq!(result.unwrap_err().fault,user::Fault::Clock);
                }
            }
            assert_eq!(io_counts(&d).1,49);
            drop(hist);
            let after=io_counts(&d);assert!(e.qualify_cold_topology(DEADLINE).is_err());assert_eq!(io_counts(&d),after);
        }
    }

    #[test]
    fn coupled_engine_passive1_clocks_binding_and_failures_precede_diagnostics_or_success(){
        for mode in 0..8{
            let (_,bridge,p,d,_,h)=fixture();
            *bridge.signals.topology_words.lock().unwrap()=crate::cold_topology::fixture();
            let history=Rc::new(RefCell::new(History{floor:1,..History::default()}));
            let caller=client::Caller::new(h,Transport{process:p.clone(),device:d.clone(),history:history.clone()}).unwrap();
            let mut e=user::Engine::new(Hardware{caller,device:d.clone(),history:history.clone(),regress_return:false});
            e.begin_cold_deny(DEADLINE).unwrap();
            assert!(e.qualify_cold_passive1(DEADLINE).is_err());
            if mode==4{bridge.signals.topology_fail.store(8,Ordering::Release);}
            let topology=e.qualify_cold_topology(DEADLINE);
            history.borrow_mut().diagnostics=0;
            if mode==1{history.borrow_mut().regress_passive_entry=true;}
            if mode==2{bridge.signals.return_regress.store(5,Ordering::Release);}
            if mode==3{history.borrow_mut().regress_passive_clock=true;}
            if mode==5{syscall::close_handle(&p,h).unwrap();}
            if mode==6{history.borrow_mut().foreign_passive=true;}
            if mode==7{bridge.signals.passive_fail.store(0,Ordering::Release);}
            let before=io_counts(&d);let result=e.qualify_cold_passive1(DEADLINE);
            let hist=history.borrow();
            assert_eq!(hist.checks,1);assert_eq!(hist.diagnostics,0);assert_eq!(io_counts(&d).1,49);
            if mode==4{
                assert!(topology.is_err());assert!(hist.passive_args.is_none());assert_eq!(io_counts(&d),before);
            }else{
                topology.unwrap();let args=hist.passive_args.unwrap();assert_eq!(&args[..5],&[h as u64,abi::PASSIVE1,1,0,0]);
                assert!(args[5]>0 && args[5]<DEADLINE);
                if mode==0{assert_eq!(result,Ok(1));assert_eq!(e.phase(),user::Phase::ColdPassive1);}
                else{assert!(result.is_err());assert_eq!(e.phase(),user::Phase::ColdPassive1Observing);}
                if [1,5,6].contains(&mode){assert_eq!(io_counts(&d),before);assert!(passive_stores(bridge).is_empty());}
                if mode==2{let r=bridge.signals.returned.lock().unwrap().unwrap();assert_eq!(io_counts(&d),(r.reads,r.stores));}
                if mode==3{assert!(args[5]<hist.rewind && hist.rewind<hist.passive_watermark);assert_eq!(result.unwrap_err().fault,user::Fault::Clock);}
            }
            drop(hist);let after=io_counts(&d);let events=bridge.signals.passive_events.lock().unwrap().len();
            assert!(e.qualify_cold_passive1(DEADLINE).is_err());assert!(e.begin_cold_deny(DEADLINE+1).is_err());
            assert_eq!(io_counts(&d),after);assert_eq!(bridge.signals.passive_events.lock().unwrap().len(),events);
        }
    }

}

fn topology_call(p: &Arc<crate::Process>, h:u32, floor:u64)->Result<u64,Error>{
    current(p,||syscall::call(p,abi::arguments(h as u64,abi::TOPOLOGY,1,0,0,floor)))
}
fn topology_fixture()->(&'static Group<Controlled>,&'static Bridge,Arc<crate::Process>,Arc<Mutex<Device>>, &'static Control,u32,u64){
    let (g,b,p,d,c,h)=fixture();
    let floor=call(&p,h,abi::BEGIN,0,DEADLINE,0).unwrap();
    *b.signals.topology_words.lock().unwrap()=crate::cold_topology::fixture();
    (g,b,p,d,c,h,floor)
}
#[test]
fn topology_syscall_preserves_original_epoch_deadline_and_zero_enabling_stores(){
    let (g,b,p,d,_,h,floor)=topology_fixture();
    let before=io_counts(&d).1;
    let watermark=topology_call(&p,h,floor).unwrap();
    assert!(watermark>floor && watermark<DEADLINE);
    assert_eq!(call(&p,h,abi::INFO,1,0,4),Ok(abi::PHASE_TOPOLOGY_QUALIFIED));
    assert_eq!(call(&p,h,abi::INFO,1,0,3),Ok(DEADLINE));
    assert_eq!(io_counts(&d).1,before);
    assert!(b.signals.topology_ops.load(Ordering::Acquire)>300);
    assert_eq!(d.lock().unwrap().table_calls,0);
    assert!(d.lock().unwrap().ptes.is_empty());
    let counts=io_counts(&d);
    assert!(topology_call(&p,h,watermark).is_err());
    assert_eq!(io_counts(&d),counts);
    assert!(matches!(crate::owner::View::create(g,&p,SCOPE),Err(Error::Busy)));
}
#[test]
fn topology_syscall_forbidden_operands_aliases_principals_and_rights_never_access_transport(){
    let (_,b,p,d,c,h,floor)=topology_fixture();
    let before=io_counts(&d);
    for (epoch,arg,index) in [(0,0,0),(2,0,0),(1,1,0),(1,0,1)]{
        assert!(current(&p,||syscall::call(&p,abi::arguments(h as u64,abi::TOPOLOGY,epoch,arg,index,floor))).is_err());
    }
    let alias={let mut t=p.handles.lock();let e=t.get(h).unwrap().clone();t.insert(e).unwrap()};
    assert!(topology_call(&p,alias,floor).is_err());
    let other=crate::Process::new(p.account.clone());
    assert!(current(&other,||c.request(&p,h,abi::TOPOLOGY,1,0,0,floor)).is_err());
    p.handles.lock().get_mut(h).unwrap().rights=rights::READ;
    assert!(topology_call(&p,h,floor).is_err());
    assert_eq!(b.signals.topology_ops.load(Ordering::Acquire),0);
    assert_eq!(io_counts(&d),before);
}
#[test]
fn topology_slot_loss_fault_death_and_expiry_prevent_any_continuation_access(){
    for mode in 0..4{
        let (g,b,p,d,_,h,floor)=topology_fixture();
        match mode{
            0=>{syscall::close_handle(&p,h).unwrap();},
            1=>{g.fault_source(782);},
            2=>{p.dying.store(true,Ordering::Release);g.process_dying(&p);},
            _=>{d.lock().unwrap().now=DEADLINE;}
        }
        let before=io_counts(&d);
        assert!(topology_call(&p,h,floor).is_err());
        assert_eq!(io_counts(&d),before);
        assert_eq!(b.signals.topology_ops.load(Ordering::Acquire),0);
    }
}
#[test]
fn topology_clock_floor_crosses_syscall_before_device_access_and_return_watermark_is_merged(){
    for mode in 0..3{
        let (_,b,p,d,_,h,floor)=topology_fixture();
        let before=io_counts(&d);
        if mode==0{d.lock().unwrap().now=floor-2;}
        if mode==1{b.signals.regress.store(4,Ordering::Release);}
        if mode==2{b.signals.return_regress.store(4,Ordering::Release);}
        assert!(topology_call(&p,h,floor).is_err());
        assert!(b.controller.closed());
        assert_eq!(io_counts(&d).1,before.1);
        if mode==0 || mode==1{
            if mode==0 { assert_eq!(io_counts(&d),before); }
            assert_eq!(b.signals.topology_ops.load(Ordering::Acquire),0);
        }else{
            let returned=b.signals.returned.lock().unwrap().unwrap();
            assert!(returned.floor<returned.rewind && returned.rewind<returned.watermark);
            assert_eq!(io_counts(&d),(returned.reads,returned.stores));
        }
    }
}
#[test]
fn topology_operation_failures_expiry_and_reread_drift_seal_without_retry_or_teardown(){
    let (_,b,p,_,_,h,floor)=topology_fixture();
    topology_call(&p,h,floor).unwrap();
    let count=b.signals.topology_ops.load(Ordering::Acquire);
    for mode in 0..3{
        for at in 0..count{
            let (_,b,p,d,_,h,floor)=topology_fixture();
            match mode{
                0=>b.signals.topology_fail.store(at,Ordering::Release),
                1=>b.signals.topology_expire.store(at,Ordering::Release),
                _=>b.signals.topology_drift.store(at,Ordering::Release),
            }
            let retained_bytes=p.account.stats()[0];
            let result=topology_call(&p,h,floor);
            // Drift injection only applies to EROM words, not selectors/wrappers.
            if mode==2 && result.is_ok(){continue;}
            assert!(result.is_err(),"mode={mode} at={at}");
            assert!(b.controller.closed(),"mode={mode} at={at}");
            let before=io_counts(&d);
            assert_eq!(before.1,49);
            let ops=b.signals.topology_ops.load(Ordering::Acquire);
            assert!(topology_call(&p,h,floor).is_err());
            assert_eq!(b.signals.topology_ops.load(Ordering::Acquire),ops);
            assert_eq!(io_counts(&d),before);
            assert_eq!(p.account.stats()[0],retained_bytes);
        }
    }
}
#[test]
fn topology_complete_erom_is_required_and_historical_prefix_never_qualifies(){
    for mode in 0..4{
        let (_,b,p,d,_,h,floor)=topology_fixture();
        {
            let mut words=b.signals.topology_words.lock().unwrap();
            match mode{
                0=>words.truncate(153),
                1=>{words.pop();},
                2=>words[1]^=1<<24,
                _=>words[3]=u32::MAX,
            }
        }
        assert!(topology_call(&p,h,floor).is_err());
        assert!(b.controller.closed());
        assert_eq!(io_counts(&d).1,49);
    }
}

#[test]
fn topology_before_guard_rechecks_all_deny_streams_policy_routes_power_bars_and_commands(){
    for mode in 0..47{
        let (_,b,p,d,_,h,floor)=topology_fixture();
        {
            let mut state=d.lock().unwrap();
            match mode{
                0=>state.power=false,
                1=>state.config.get_mut(&0x100).unwrap()[1]|=4,
                2=>state.dart[0]^=1,
                3=>state.dart[0x104/4]=1,
                4=>state.dart[0x208/4]=1,
                5=>state.port[0x828/4]^=1,
                6=>state.dart[0x100/4]|=1<<31,
                7=>state.dart[0xc00/4]=0,
                8..=23=>state.dart[0x1000/4+mode-8]=1,
                24..=39=>state.dart[0x1400/4+mode-24]=1,
                40=>state.config.get_mut(&0x100).unwrap()[0x10/4]^=0x1000,
                41=>state.config.get_mut(&0x100).unwrap()[0x14/4]=1,
                42=>state.config.get_mut(&0x100).unwrap()[0x18/4]^=0x1000,
                43=>state.config.get_mut(&0x100).unwrap()[0x1c/4]=1,
                44=>state.port[0x124/4]=1,
                45=>state.port[0x128/4]=1,
                _=>state.port[0x168/4]=1,
            }
        }
        assert!(topology_call(&p,h,floor).is_err(),"mode={mode}");
        assert!(b.controller.closed(),"mode={mode}");
        assert_eq!(b.signals.topology_ops.load(Ordering::Acquire),0);
        assert_eq!(io_counts(&d).1,49);
    }
}

#[test]
fn topology_hook_invalid_return_watermarks_never_publish_qualified_phase(){
    for mode in 1..=2{
        let (_,b,p,d,_,h,floor)=topology_fixture();
        b.signals.topology_bad_watermark.store(mode,Ordering::Release);
        assert!(topology_call(&p,h,floor).is_err());
        assert!(b.controller.closed());
        assert_eq!(call(&p,h,abi::INFO,1,0,4),Ok(abi::PHASE_CLOSED));
        assert_eq!(io_counts(&d).1,49);
        let before=io_counts(&d);
        assert!(topology_call(&p,h,floor).is_err());
        assert_eq!(io_counts(&d),before);
    }
}

#[test]
fn topology_cannot_admit_fresh_or_failed_begin_phase(){
    let (_,b,p,d,_,h)=fixture();
    assert!(topology_call(&p,h,0).is_err());
    assert_eq!(io_counts(&d),(0,0));
    assert_eq!(b.signals.topology_ops.load(Ordering::Acquire),0);
    assert!(call(&p,h,abi::BEGIN,0,0,0).is_err());
    assert!(topology_call(&p,h,0).is_err());
    assert_eq!(io_counts(&d),(0,0));
    assert_eq!(b.signals.topology_ops.load(Ordering::Acquire),0);
}

// Review fixes: these injections happen inside the source-coupled native gate,
// after BEGIN and amid topology operations, rather than only at API entry.
fn review_inject(b:&Bridge,at:usize,moment:InjectionMoment,drift:TopologyDrift){
    *b.signals.topology_injection.lock().unwrap()=Some(TopologyInjection{at,moment,drift,skip:0});
}
fn review_failed_sample(p:&Arc<crate::Process>,h:u32,page:crate::cold_boundary::Page,offset:u16,raw:u32){
    for (index,value) in [(0x10000,page.address() as u64),(0x10001,offset as u64),
        (0x10002,1),(0x10003,raw as u64),(0x10004,2)]{
        assert_eq!(call(p,h,abi::TOPOLOGY_WORD,1,0,index),Ok(value));
    }
    assert!(call(p,h,abi::TOPOLOGY_WORD,1,0,0x10005).unwrap()!=0);
    assert_eq!(call(p,h,abi::TOPOLOGY_WORD,1,0,5),Ok(0));
    assert_eq!(call(p,h,abi::INFO,1,0,4),Ok(abi::PHASE_CLOSED));
}
#[test]
fn topology_review_midscan_and_midwrapper_postload_guards_retain_invalid_raw_and_stop(){
    use crate::cold_boundary::Page;
    let words=crate::cold_topology::fixture();
    for wrapper in [false,true]{
        let (at,page,offset,raw,loads)=if wrapper{
            (2*words.len()+5,Page::Cr4,0x408,0x21,2*words.len()+3)
        }else{(8,Page::Erom,16,words[4],7)};
        for drift in [TopologyDrift::Power,TopologyDrift::Link,TopologyDrift::Bar,
            TopologyDrift::Dart,TopologyDrift::Selector,TopologyDrift::Expiry,TopologyDrift::Closure]{
            let (_,b,p,d,_,h,floor)=topology_fixture();
            review_inject(b,at,InjectionMoment::Loaded,drift);
            assert!(topology_call(&p,h,floor).is_err(),"wrapper={wrapper} {drift:?}");
            assert!(b.signals.topology_injection.lock().unwrap().is_none());
            assert_eq!(b.signals.topology_ops.load(Ordering::Acquire),at+1);
            assert_eq!(b.signals.topology_loads.load(Ordering::Acquire),loads);
            assert!(b.controller.closed());
            review_failed_sample(&p,h,page,offset,raw);
            // The failed load never reaches parser inventory or wrapper validity.
            if wrapper{assert_eq!(call(&p,h,abi::TOPOLOGY_WORD,1,0,4),Ok(0));}
            else{assert_eq!(call(&p,h,abi::TOPOLOGY_WORD,1,0,2),Ok(4));}
            let before=io_counts(&d);
            assert!(topology_call(&p,h,floor).is_err());
            assert_eq!(io_counts(&d),before);
            assert_eq!(before.1,49);
        }
    }
}
#[test]
fn topology_review_each_upstream_guard_refuses_midscan_and_midwrapper_drift_before_next_bar(){
    let words=crate::cold_topology::fixture();
    for at in [8,2*words.len()+5]{
        for drift in [TopologyDrift::Power,TopologyDrift::Link,TopologyDrift::Bar,TopologyDrift::Dart]{
            let (_,b,p,d,_,h,floor)=topology_fixture();
            review_inject(b,at,InjectionMoment::Guard,drift);
            // Skip the preceding access's postguard; inject at this access's
            // preguard so removal of either guard is independently detected.
            b.signals.topology_injection.lock().unwrap().as_mut().unwrap().skip=1;
            assert!(topology_call(&p,h,floor).is_err(),"at={at} {drift:?}");
            assert!(b.signals.topology_injection.lock().unwrap().is_none());
            assert_eq!(b.signals.topology_ops.load(Ordering::Acquire),at);
            assert_eq!(b.signals.topology_loads.load(Ordering::Acquire),if at==8{6}else{2*words.len()+2});
            assert!(b.controller.closed());
            assert_eq!(io_counts(&d).1,49);
            assert_eq!(call(&p,h,abi::TOPOLOGY_WORD,1,0,5),Ok(0));
        }
    }
}
#[test]
fn topology_review_selector_postguards_refuse_drift_without_another_bar_load(){
    let words=crate::cold_topology::fixture();
    for at in [3,2*words.len()+7]{
        for drift in [TopologyDrift::Power,TopologyDrift::Link,TopologyDrift::Bar,
            TopologyDrift::Dart,TopologyDrift::Selector,TopologyDrift::Expiry,TopologyDrift::Closure]{
            let (_,b,p,d,_,h,floor)=topology_fixture();
            review_inject(b,at,InjectionMoment::Selected,drift);
            assert!(topology_call(&p,h,floor).is_err(),"at={at} {drift:?}");
            assert!(b.signals.topology_injection.lock().unwrap().is_none());
            assert_eq!(b.signals.topology_ops.load(Ordering::Acquire),at+1);
            assert_eq!(b.signals.topology_loads.load(Ordering::Acquire),if at==3{2}else{2*words.len()+4});
            assert!(b.controller.closed());
            assert_eq!(io_counts(&d).1,49);
            assert_eq!(call(&p,h,abi::TOPOLOGY_WORD,1,0,5),Ok(0));
        }
    }
}

#[test]
fn topology_review_evidence_uses_only_four_prereserved_fallible_allocations(){
    for fail_after_load in [false,true]{
        let (_,b,p,d,_,_,floor)=topology_fixture();
        let context=b.signals.context.lock().unwrap().as_ref().unwrap().clone();
        d.lock().unwrap().read_trace.reserve(500_000);
        // Exclude the host fixture mutex's first-lock allocation from the
        // production evidence-reservation count.
        drop(b.signals.wrappers.lock().unwrap());
        if fail_after_load{review_inject(b,8,InjectionMoment::Loaded,TopologyDrift::Expiry);}
        let mut result=None;
        let allocations=crate::allocation_count(||{
            result=Some(current(&p,||cold_native::topology(&b.controller,&context,floor)));
        });
        assert_eq!(allocations,4,"failed load={fail_after_load}");
        assert_eq!(result.unwrap().is_err(),fail_after_load);
        assert!(b.signals.topology_loads.load(Ordering::Acquire)>0);
    }
}

#[test]
fn topology_review_selector_preguards_refuse_drift_before_any_selector_or_bar(){
    let words=crate::cold_topology::fixture();
    for at in [3,2*words.len()+7]{
        for drift in [TopologyDrift::Power,TopologyDrift::Link,TopologyDrift::Bar,TopologyDrift::Dart]{
            let (_,b,p,d,_,h,floor)=topology_fixture();
            review_inject(b,at,InjectionMoment::Guard,drift);
            b.signals.topology_injection.lock().unwrap().as_mut().unwrap().skip=1;
            assert!(topology_call(&p,h,floor).is_err(),"at={at} {drift:?}");
            assert!(b.signals.topology_injection.lock().unwrap().is_none());
            assert_eq!(b.signals.topology_ops.load(Ordering::Acquire),at);
            assert_eq!(b.signals.topology_loads.load(Ordering::Acquire),if at==3{2}else{2*words.len()+4});
            assert!(b.controller.closed());
            assert_eq!(io_counts(&d).1,49);
        }
    }
}

#[test]
fn topology_review_pending_raw_sample_survives_cpu_guard_unwind_without_capture_completion(){
    let (g,b,p,_,_,_,floor)=topology_fixture();
    let context=b.signals.context.lock().unwrap().as_ref().unwrap().clone();
    // The fifth EROM load is operation8; operation count9 reaches its postguard
    // only after production code has cached the raw sample as Pending.
    b.signals.topology_panic_guard.store(9,Ordering::Release);
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(||{
        current(&p,||cold_native::topology(&b.controller,&context,floor))
    })).is_err());
    assert_eq!(b.controller.topology_word(0x10000),Ok(crate::cold_boundary::Page::Erom.address() as u64));
    assert_eq!(b.controller.topology_word(0x10001),Ok(16));
    assert_eq!(b.controller.topology_word(0x10002),Ok(1));
    assert_eq!(b.controller.topology_word(0x10003),Ok(crate::cold_topology::fixture()[4] as u64));
    assert_eq!(b.controller.topology_word(0x10004),Ok(0));
    assert_eq!(b.controller.topology_word(0x10005),Ok(0));
    assert_eq!(b.controller.topology_word(2),Err(Error::NotFound));
    assert_eq!(g.cached_info(&p,4),Ok(abi::PHASE_DENY_ONLY));
    // Host unwind is a diagnostic fixture, not a native fault recovery path.
    b.controller.close();
}

fn passive_call(p:&Arc<crate::Process>,h:u32,floor:u64)->Result<u64,Error>{
    current(p,||syscall::call(p,abi::arguments(h as u64,abi::PASSIVE1,1,0,0,floor)))
}
fn passive_fixture(alternate:bool)->(&'static Bridge,Arc<crate::Process>,Arc<Mutex<Device>>,u32,u64){
    let (_,b,p,d,_,h,floor)=topology_fixture();
    if alternate{*b.signals.wrappers.lock().unwrap()=[(1,0),(0,0),(0,0),(0,0)];}
    let floor=topology_call(&p,h,floor).unwrap();
    (b,p,d,h,floor)
}
fn passive_stores(b:&Bridge)->Vec<(crate::cold_boundary::Page,u16,u32)>{
    b.signals.passive_events.lock().unwrap().iter().filter_map(|e|match e{PassiveEvent::Store(page,offset,value)=>Some((*page,*offset,*value)),_=>None}).collect()
}
fn passive_word(p:&Arc<crate::Process>,h:u32,index:u64)->Result<u64,Error>{call(p,h,abi::PASSIVE_WORD,1,0,index)}
#[test]
fn passive1_actual_syscall_runs_full_cr4_reset_and_both_d11_source_branches_without_enabling(){
    use crate::cold_boundary::Page::*;
    for alternate in [false,true]{
        let (b,p,d,h,floor)=passive_fixture(alternate);
        let watermark=passive_call(&p,h,floor).unwrap();assert!(watermark>floor && watermark<DEADLINE);
        assert_eq!(call(&p,h,abi::INFO,1,0,4),Ok(abi::PHASE_PASSIVE1));
        assert_eq!(call(&p,h,abi::INFO,1,0,3),Ok(DEADLINE));
        assert_eq!(*b.signals.wrappers.lock().unwrap(),[(0x21,0),(7,1),(7,1),(7,1)]);
        let mut expected=vec![(Cr4,0x408,if alternate{3}else{0x23}),(Cr4,0x800,1),(Cr4,0x408,0x23),(Cr4,0x800,0),(Cr4,0x408,0x21)];
        for page in [D11_0,D11_1,D11_2]{
            if alternate{expected.extend([(page,0x408,0xf),(page,0x800,1)]);}
            expected.push((page,0x408,7));
        }
        assert_eq!(passive_stores(b),expected);
        assert_eq!(passive_word(&p,h,0),Ok(1));assert_eq!(passive_word(&p,h,3),Ok(expected.len() as u64));
        assert_eq!(io_counts(&d).1,49);assert!(d.lock().unwrap().ptes.is_empty());assert_eq!(d.lock().unwrap().table_calls,0);
        let before=io_counts(&d);let events=b.signals.passive_events.lock().unwrap().len();
        assert!(passive_call(&p,h,watermark).is_err());assert_eq!(io_counts(&d),before);assert_eq!(b.signals.passive_events.lock().unwrap().len(),events);
    }
}
#[test]
fn passive1_requires_topology_phase_exact_owner_slot_epoch_and_reserved_operands(){
    let (_,_,p,d,_,h,floor)=topology_fixture();
    let before=io_counts(&d);assert!(passive_call(&p,h,floor).is_err());assert_eq!(io_counts(&d),before);
    let (b,p,d,h,floor)=passive_fixture(false);let before=io_counts(&d);
    for (epoch,arg,index) in [(0,0,0),(2,0,0),(1,1,0),(1,0,1),(1,0x18130408,0x21),(1,0x18130800,0),(1,0,0x18130000)]{
        assert!(current(&p,||syscall::call(&p,abi::arguments(h as u64,abi::PASSIVE1,epoch,arg,index,floor))).is_err());
    }
    let alias={let mut t=p.handles.lock();let entry=t.get(h).unwrap().clone();t.insert(entry).unwrap()};
    assert!(passive_call(&p,alias,floor).is_err());
    let other=crate::Process::new(p.account.clone());
    assert!(current(&other,||syscall::call(&p,abi::arguments(h as u64,abi::PASSIVE1,1,0,0,floor))).is_err());
    p.handles.lock().get_mut(h).unwrap().rights=rights::READ;
    assert!(passive_call(&p,h,floor).is_err());assert_eq!(io_counts(&d),before);assert!(passive_stores(b).is_empty());
}
#[test]
fn passive1_clock_history_crosses_entry_and_return_hooks_without_late_access(){
    for mode in 0..3{
        let (b,p,d,h,floor)=passive_fixture(false);let before=io_counts(&d);
        if mode==0{d.lock().unwrap().now=floor-2;}
        if mode==1{b.signals.regress.store(5,Ordering::Release);}
        if mode==2{b.signals.return_regress.store(5,Ordering::Release);}
        assert!(passive_call(&p,h,floor).is_err());assert!(b.controller.closed());assert_eq!(io_counts(&d).1,before.1);
        if mode==0{assert_eq!(io_counts(&d),before);}
        if mode<2{assert!(passive_stores(b).is_empty());}
        else{let r=b.signals.returned.lock().unwrap().unwrap();assert_eq!(io_counts(&d),(r.reads,r.stores));}
    }
}
#[test]
fn passive1_every_transport_operation_failure_late_raw_or_regression_seals_without_retry(){
    let (b,p,_,h,floor)=passive_fixture(true);passive_call(&p,h,floor).unwrap();
    let events=b.signals.passive_events.lock().unwrap().clone();
    for mode in 0..3{
        for at in 0..events.len(){
            let (b,p,d,h,floor)=passive_fixture(true);
            match mode{0=>b.signals.passive_fail.store(at,Ordering::Release),1=>b.signals.passive_late.store(at,Ordering::Release),_=>b.signals.passive_clock_regress.store(at,Ordering::Release)}
            assert!(passive_call(&p,h,floor).is_err(),"mode={mode} at={at} {:?}",events[at]);
            assert!(b.controller.closed());assert_eq!(b.signals.passive_events.lock().unwrap().len(),at+1);
            assert_eq!(io_counts(&d).1,49);let before=io_counts(&d);let retained=p.account.stats()[0];
            assert!(passive_call(&p,h,floor).is_err());assert_eq!(io_counts(&d),before);assert_eq!(p.account.stats()[0],retained);
            assert_eq!(passive_word(&p,h,0),Ok(0));
            assert_eq!(passive_word(&p,h,3),Ok(passive_stores(b).len() as u64));
            let recorded=passive_word(&p,h,1).unwrap();
            if let PassiveEvent::Read(_,_,raw)=events[at]{
                if mode!=0{
                    if recorded==0{
                        assert_eq!(passive_word(&p,h,0x10002),Ok(1));
                        assert_eq!(passive_word(&p,h,0x10003),Ok(raw as u64));
                        assert_eq!(passive_word(&p,h,0x10004),Ok(2));
                    }else{
                        let packed=passive_word(&p,h,32+recorded-1).unwrap();
                        assert_eq!((packed>>48)&0xf,1);assert_ne!(packed&(1<<62),0);
                        assert_eq!(packed as u32,raw);assert!(((packed>>32)as i16)<0);
                    }
                }
            }
            if matches!(events[at],PassiveEvent::Store(..)){
                let packed=passive_word(&p,h,32+recorded-1).unwrap();
                assert_eq!((packed>>48)&0xf,2);assert_ne!(packed&(1<<63),0);
                assert!(((packed>>32)as i16)<0);
                assert!(passive_word(&p,h,0x2000+recorded-1).unwrap()<DEADLINE);
            }
        }
    }
}
#[test]
fn passive1_guard_drift_after_each_store_stops_before_any_next_core_access(){
    let (b,p,_,h,floor)=passive_fixture(true);passive_call(&p,h,floor).unwrap();
    let events=b.signals.passive_events.lock().unwrap().clone();
    for (at,event) in events.iter().enumerate(){
        if !matches!(event,PassiveEvent::Store(..)){continue;}
        let (b,p,d,h,floor)=passive_fixture(true);b.signals.passive_guard_drift.store(at,Ordering::Release);
        assert!(passive_call(&p,h,floor).is_err());assert!(b.controller.closed());
        assert_eq!(b.signals.passive_events.lock().unwrap().len(),at+1);assert_eq!(io_counts(&d).1,49);
    }
}
#[test]
fn passive1_slot_loss_and_observed_reserved_source_prevent_all_core_stores(){
    for mode in 0..3{
        let (b,p,d,h,floor)=passive_fixture(false);
        match mode{0=>{syscall::close_handle(&p,h).unwrap();},1=>{b.signals.pending.store(782,Ordering::Release);},_=>{p.dying.store(true,Ordering::Release);}}
        let before=io_counts(&d);assert!(passive_call(&p,h,floor).is_err());assert_eq!(io_counts(&d),before);assert!(passive_stores(b).is_empty());
    }
}
#[test]
fn passive1_wait_releases_controller_close_gate_and_original_deadline_is_not_renewed(){
    let (b,p,d,h,floor)=passive_fixture(false);
    b.signals.passive_pause_wait.store(true,Ordering::Release);
    let worker=std::thread::spawn(move||{
        let start=std::time::Instant::now();
        while !b.signals.passive_wait_seen.load(Ordering::Acquire) && start.elapsed()<std::time::Duration::from_secs(2){std::thread::yield_now();}
        let saw_wait=b.signals.passive_wait_seen.load(Ordering::Acquire);
        b.controller.close();saw_wait
    });
    assert_eq!(passive_call(&p,h,floor),Err(Error::AccessDenied));assert!(worker.join().unwrap());
    assert!(b.controller.closed());assert!(passive_stores(b).len()<8);assert_eq!(io_counts(&d).1,49);
}
#[test]
fn passive1_bounded_assertion_and_release_poll_exhaustion_never_report_success(){
    for stuck in [1,2]{
        let (b,p,d,h,floor)=passive_fixture(false);b.signals.passive_stuck.store(stuck,Ordering::Release);
        assert!(passive_call(&p,h,floor).is_err());assert!(b.controller.closed());
        let events=b.signals.passive_events.lock().unwrap();assert!(events.len()<512);
        assert_eq!(io_counts(&d).1,49);assert_eq!(passive_word(&p,h,0),Ok(0));
    }
}

#[test]
fn passive1_original_deadline_and_clock_regression_inside_wait_stop_before_inreset_store(){
    for mode in [1,2]{
        let (b,p,d,h,floor)=passive_fixture(false);b.signals.passive_wait_failure.store(mode,Ordering::Release);
        assert!(passive_call(&p,h,floor).is_err());assert!(b.signals.passive_wait_seen.load(Ordering::Acquire));
        assert!(b.controller.closed());assert_eq!(passive_stores(b).len(),2);assert_eq!(io_counts(&d).1,49);
        assert_eq!(call(&p,h,abi::INFO,1,0,3),Ok(DEADLINE));assert_eq!(passive_word(&p,h,0),Ok(0));
    }
}

#[test]
fn passive1_fresh_complete_erom_audit_rejects_stale_topology_before_any_core_store(){
    for mode in 0..4{
        let (b,p,d,h,floor)=passive_fixture(false);
        {let mut words=b.signals.topology_words.lock().unwrap();match mode{
            0=>words[1]^=1<<24,
            1=>words[3]^=0x1000,
            2=>words.truncate(153),
            _=>{let last=words.len()-1;words[last]=0;},
        }}
        assert!(passive_call(&p,h,floor).is_err());assert!(b.controller.closed());assert!(passive_stores(b).is_empty());
        assert_eq!(io_counts(&d).1,49);assert_eq!(passive_word(&p,h,0),Ok(0));
    }
}

#[test]
fn passive1_power_link_bar_selector_and_dart_drift_after_wrapper_load_and_store_stop(){
    let (b,p,_,h,floor)=passive_fixture(false);passive_call(&p,h,floor).unwrap();
    let events=b.signals.passive_events.lock().unwrap().clone();
    let read=events.iter().position(|e|matches!(e,PassiveEvent::Read(crate::cold_boundary::Page::Cr4,0x408,_))).unwrap();
    let store=events.iter().position(|e|matches!(e,PassiveEvent::Store(..))).unwrap();
    for at in [read,store]{
        for drift in [TopologyDrift::Power,TopologyDrift::Link,TopologyDrift::Bar,TopologyDrift::Dart,TopologyDrift::Selector]{
            let (b,p,d,h,floor)=passive_fixture(false);review_inject(b,at,InjectionMoment::Loaded,drift);
            assert!(passive_call(&p,h,floor).is_err(),"{at} {drift:?}");assert!(b.controller.closed());
            assert_eq!(b.signals.passive_events.lock().unwrap().len(),at+1);assert_eq!(io_counts(&d).1,49);
            assert_eq!(passive_word(&p,h,0),Ok(0));
        }
    }
}


fn progress(p:&Arc<crate::Process>,h:u32,epoch:u64)->Result<u64,Error>{call(p,h,abi::PROGRESS,epoch,0,0)}
fn progress_fields(word:u64)->(u8,u8,u16,u32){(word as u8,(word>>8)as u8,(word>>16)as u16,(word>>32)as u32)}

#[test]
fn cold_progress_pristine_exact_auth_reserved_fields_and_handle_contention_are_bounded(){
    let (_,_,p,d,c,h)=fixture();
    assert_eq!(progress(&p,h,0),Ok(0));assert_eq!(progress(&p,h,1),Ok(0));
    assert_eq!(call(&p,h,abi::PROGRESS_LOG,1,u64::MAX,0),Ok(0));
    assert_eq!(call(&p,h,abi::PROGRESS_LOG,0,0,0),Err(Error::AccessDenied));
    for (kind,base,size,access,error) in [
        (Kind::SocDma,abi::SCOPE,1,rights::READ,Error::WrongType),
        (Kind::PcieColdDeny,abi::SCOPE+1,1,rights::READ,Error::AccessDenied),
        (Kind::PcieColdDeny,abi::SCOPE,2,rights::READ,Error::AccessDenied),
        (Kind::PcieColdDeny,abi::SCOPE,1,rights::WRITE,Error::AccessDenied),
    ]{let bad=grant(&p,kind,base,size,access);assert_eq!(progress(&p,bad,0),Err(error));}
    let other=crate::Process::new(p.account.clone());
    assert_eq!(current(&other,||c.request(&p,h,abi::PROGRESS,0,0,0,0)),Err(Error::AccessDenied));
    for (epoch,arg,index,floor,error) in [(2,0,0,0,Error::AccessDenied),(0,1,0,0,Error::InvalidArgs),(0,0,1,0,Error::InvalidArgs),(0,0,0,1,Error::InvalidArgs)]{
        assert_eq!(current(&p,||syscall::call(&p,abi::arguments(h as u64,abi::PROGRESS,epoch,arg,index,floor))),Err(error));
    }
    let handles=p.handles.lock();let start=std::time::Instant::now();
    assert_eq!(progress(&p,h,0),Err(Error::Busy));
    assert!(start.elapsed()<std::time::Duration::from_millis(500));drop(handles);
    assert_eq!(progress(&p,h,0),Ok(0));assert_eq!(io_counts(&d),(0,0));
}

#[test]
fn cold_progress_actual_controller_stalls_keep_one_coherent_word_without_io_or_clock_advance(){
    // BEGIN holds the engine and native boundary; TOPOLOGY additionally holds
    // the actual admission controller's view lock. Io::read sees masked IRQs.
    for topology in [false,true]{
        let (g,b,p,d,c,h)=fixture();
        let floor=if topology{call(&p,h,abi::BEGIN,0,DEADLINE,0).unwrap()}else{0};
        if topology{*b.signals.topology_words.lock().unwrap()=crate::cold_topology::fixture();}
        b.signals.progress_pause_read.store(true,Ordering::Release);
        let owner=p.clone();let worker=std::thread::spawn(move||{
            activate(c);
            current(&owner,||syscall::call(&owner,abi::arguments(h as u64,if topology{abi::TOPOLOGY}else{abi::BEGIN},if topology{1}else{0},if topology{0}else{DEADLINE},0,floor)))
        });
        let start=std::time::Instant::now();
        while !b.signals.progress_read_seen.load(Ordering::Acquire) && start.elapsed()<std::time::Duration::from_secs(2){std::thread::yield_now();}
        assert!(b.signals.progress_read_seen.load(Ordering::Acquire));
        assert_eq!(g.cached_info(&p,4),Err(Error::Busy));
        let before=io_counts(&d);let now=d.lock().unwrap().now;
        let sample=progress(&p,h,1).unwrap();
        let expected_stage=if topology{abi::PROGRESS_CONTROLLER_ENTRY}else{abi::PROGRESS_CLAIM_ENTRY};
        let expected_op=if topology{abi::TOPOLOGY}else{abi::BEGIN};
        let fields=progress_fields(sample);assert_eq!((fields.0,fields.1,fields.2),(expected_stage,expected_op as u8,abi::PROGRESS_PENDING));
        let start=std::time::Instant::now();let mut count=0;
        let allocations=crate::allocation_count(||{for _ in 0..1000{assert_eq!(progress(&p,h,1),Ok(sample));count+=1;}});
        assert_eq!(count,1000);assert_eq!(allocations,0);
        assert!(start.elapsed()<std::time::Duration::from_millis(500));
        assert_eq!(io_counts(&d),before);assert_eq!(d.lock().unwrap().now,now);
        let foreign=crate::Process::new(p.account.clone());let foreign_h=grant(&foreign,Kind::PcieColdDeny,abi::SCOPE,1,0x13);
        assert_eq!(progress(&foreign,foreign_h,1),Err(Error::AccessDenied));
        assert_eq!(call(&foreign,foreign_h,abi::BEGIN,0,DEADLINE,0),Err(Error::Busy));
        assert_eq!(current(&foreign,||c.request(&p,h,abi::PROGRESS,1,0,0,0)),Err(Error::AccessDenied));
        let alias={let mut t=p.handles.lock();let e=t.get(h).unwrap().clone();t.insert(e).unwrap()};
        assert_eq!(progress(&p,alias,1),Err(Error::AccessDenied));
        let other_resource=grant(&p,Kind::PcieColdDeny,abi::SCOPE,1,0x13);
        assert_eq!(progress(&p,other_resource,1),Err(Error::AccessDenied));
        assert_eq!(progress(&p,h,0),Err(Error::AccessDenied));
        assert_eq!(progress(&p,h,1),Ok(sample));
        b.signals.progress_read_release.store(true,Ordering::Release);
        assert!(worker.join().unwrap().is_ok());
        let result=progress_fields(progress(&p,h,1).unwrap());
        assert_eq!((result.0,result.1,result.2),(abi::PROGRESS_SYSCALL_RETURN,expected_op as u8,abi::PROGRESS_SUCCESS));
        assert!(result.3>fields.3);
    }
}

#[test]
fn cold_progress_diagnostics_do_not_publish_and_return_boundaries_keep_error_outcomes(){
    let (_,_,p,d,c,h)=fixture();
    current(&p,||c.request(&p,h,abi::BEGIN,0,DEADLINE,0,0)).unwrap();
    let sample=progress(&p,h,1).unwrap();
    let fields=progress_fields(sample);
    assert_eq!((fields.0,fields.1,fields.2),(abi::PROGRESS_CONTROLLER_RETURN,abi::BEGIN as u8,abi::PROGRESS_SUCCESS));
    let before=io_counts(&d);let now=d.lock().unwrap().now;
    for op in [abi::INFO,abi::WORD,abi::FAULT,abi::TOPOLOGY_WORD,abi::PASSIVE_WORD,abi::PROGRESS_LOG]{let _=call(&p,h,op,1,0,0);assert_eq!(progress(&p,h,1),Ok(sample));}
    assert_eq!(io_counts(&d),before);assert_eq!(d.lock().unwrap().now,now);
    assert_eq!(call(&p,h,abi::TOPOLOGY,1,1,0),Err(Error::InvalidArgs));
    let fields=progress_fields(progress(&p,h,1).unwrap());
    assert_eq!((fields.0,fields.1,fields.2),(abi::PROGRESS_SYSCALL_RETURN,abi::TOPOLOGY as u8,Error::InvalidArgs as i64 as u16));
}

#[test]
fn cold_progress_concurrent_publication_never_tears_stage_opcode_outcome_revision(){
    let (_,_,p,_,c,h)=fixture();call(&p,h,abi::BEGIN,0,DEADLINE,0).unwrap();
    let owner=p.clone();let worker=std::thread::spawn(move||{
        current(&owner,||{for _ in 0..20_000{
            c.progress_boundary(&owner,h,abi::TOPOLOGY,1,0,abi::PROGRESS_CONTROLLER_ENTRY,abi::PROGRESS_PENDING);
            c.progress_boundary(&owner,h,abi::PASSIVE1,1,0,abi::PROGRESS_SYSCALL_RETURN,Error::TimedOut as i64 as u16);
        }});
    });
    for _ in 0..20_000{
        let word=match progress(&p,h,1){Ok(word)=>word,Err(Error::Busy)=>continue,other=>panic!("unexpected progress {other:?}")};
        let (stage,op,outcome,revision)=progress_fields(word);assert!(revision>0);
        assert!([(abi::PROGRESS_SYSCALL_RETURN,abi::BEGIN as u8,abi::PROGRESS_SUCCESS),
            (abi::PROGRESS_CONTROLLER_ENTRY,abi::TOPOLOGY as u8,abi::PROGRESS_PENDING),
            (abi::PROGRESS_SYSCALL_RETURN,abi::PASSIVE1 as u8,Error::TimedOut as i64 as u16)].contains(&(stage,op,outcome)));
    }
    worker.join().unwrap();
}


#[test]
fn cold_progress_prebinding_entry_is_private_to_exact_process_resource_and_slot(){
    let (_,_,p,d,c,h)=fixture();
    current(&p,||c.progress_boundary(&p,h,abi::BEGIN,1,0,abi::PROGRESS_SYSCALL_ENTRY,abi::PROGRESS_PENDING));
    current(&p,||c.progress_boundary(&p,h,abi::BEGIN,0,1,abi::PROGRESS_SYSCALL_ENTRY,abi::PROGRESS_PENDING));
    assert_eq!(progress(&p,h,0),Ok(0));
    let readonly=grant(&p,Kind::PcieColdDeny,abi::SCOPE,1,rights::READ);
    current(&p,||c.progress_boundary(&p,readonly,abi::BEGIN,0,0,abi::PROGRESS_SYSCALL_ENTRY,abi::PROGRESS_PENDING));
    assert_eq!(progress(&p,h,0),Ok(0));
    current(&p,||c.progress_boundary(&p,h,abi::BEGIN,0,0,abi::PROGRESS_SYSCALL_ENTRY,abi::PROGRESS_PENDING));
    let sample=progress(&p,h,0).unwrap();let fields=progress_fields(sample);
    assert_eq!((fields.0,fields.1,fields.2),(abi::PROGRESS_SYSCALL_ENTRY,abi::BEGIN as u8,abi::PROGRESS_PENDING));
    let alias={let mut t=p.handles.lock();let e=t.get(h).unwrap().clone();t.insert(e).unwrap()};
    let resource=grant(&p,Kind::PcieColdDeny,abi::SCOPE,1,0x13);
    let other=crate::Process::new(p.account.clone());
    let foreign=grant(&other,Kind::PcieColdDeny,abi::SCOPE,1,0x13);
    for bad in [alias,resource,readonly]{
        assert_eq!(progress(&p,bad,0),Err(Error::AccessDenied));
        current(&p,||c.progress_boundary(&p,bad,abi::BEGIN,0,0,abi::PROGRESS_CONTROLLER_RETURN,abi::PROGRESS_SUCCESS));
    }
    assert_eq!(progress(&other,foreign,0),Err(Error::AccessDenied));
    current(&other,||c.progress_boundary(&other,foreign,abi::BEGIN,0,0,abi::PROGRESS_CONTROLLER_RETURN,abi::PROGRESS_SUCCESS));
    assert_eq!(progress(&p,h,0),Ok(sample));assert_eq!(io_counts(&d),(0,0));
}


#[test]
fn cold_progress_refused_begin_return_is_visible_to_exact_diagnostic_owner_without_primary_binding(){
    let (_,_,p,d,c,h)=fixture();p.dying.store(true,Ordering::Release);
    assert_eq!(current(&p,||c.request(&p,h,abi::BEGIN,0,DEADLINE,0,0)),Err(Error::PeerClosed));
    let fields=progress_fields(progress(&p,h,0).unwrap());
    assert_eq!((fields.0,fields.1,fields.2),(abi::PROGRESS_CONTROLLER_RETURN,abi::BEGIN as u8,Error::PeerClosed as i64 as u16));
    assert_eq!(call(&p,h,abi::BEGIN,0,DEADLINE,0),Err(Error::PeerClosed));
    let sample=progress(&p,h,1).unwrap();let fields=progress_fields(sample);
    assert_eq!((fields.0,fields.1,fields.2),(abi::PROGRESS_SYSCALL_RETURN,abi::BEGIN as u8,Error::PeerClosed as i64 as u16));
    let other=grant(&p,Kind::PcieColdDeny,abi::SCOPE,1,0x13);
    assert_eq!(progress(&p,other,0),Err(Error::AccessDenied));
    assert_eq!(call(&p,h,abi::PROGRESS_LOG,1,123,0),Ok(sample));
    assert_eq!(progress(&p,h,0),Ok(sample));assert_eq!(io_counts(&d),(0,0));
}
