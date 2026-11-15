//! Production policy/controller/native wrappers and AIC level reader over CPU
//! register/RAM models. No physical AIC or requester-path coverage is proved.
use super::*;
use crate::{
    board::{aic_bindings::Scope, irqsave::test_flags},
    cold_boundary::{Controller, Io},
    cold_native,
    owner::{Boundary, ColdDenyOnlyV1, Group},
};
use ::core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
const DEADLINE: u64 = 1_000_000_000;
#[derive(Clone, Copy, Debug)]
struct Returned {
    floor: u64,
    watermark: u64,
    rewind: u64,
    reads: usize,
    stores: usize,
}
#[derive(Clone, Copy, Debug)]
enum TopologyDrift { Power, Link, Bar, Dart, Selector, Expiry, Closure }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InjectionMoment { Guard, Loaded, Selected }
#[derive(Clone, Copy, Debug)]
struct TopologyInjection { at:usize, moment:InjectionMoment, drift:TopologyDrift, skip:usize }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PassiveEvent { Select(crate::cold_boundary::Page), Read(crate::cold_boundary::Page,u16,u32), Store(crate::cold_boundary::Page,u16,u32) }
struct Signals {
    progress_pause_read: AtomicBool,
    progress_read_seen: AtomicBool,
    progress_read_release: AtomicBool,
    pending: AtomicU32,
    reads: AtomicUsize,
    fail_read: AtomicUsize,
    pending_read: AtomicUsize,
    pending_store: AtomicUsize,
    expire_store: AtomicUsize,
    regress: AtomicUsize,
    context: Mutex<Option<ColdContext>>,
    return_regress: AtomicUsize,
    returned: Mutex<Option<Returned>>,
    topology_ops: AtomicUsize,
    topology_fail: AtomicUsize,
    topology_expire: AtomicUsize,
    topology_words: Mutex<Vec<u32>>,
    topology_drift: AtomicUsize,
    topology_bad_watermark: AtomicUsize,
    topology_injection: Mutex<Option<TopologyInjection>>,
    topology_loads: AtomicUsize,
    topology_panic_guard: AtomicUsize,
    wrappers:Mutex<[(u32,u32);4]>,
    passive_active:AtomicBool,
    passive_events:Mutex<Vec<PassiveEvent>>,
    passive_fail:AtomicUsize,
    passive_late:AtomicUsize,
    passive_clock_regress:AtomicUsize,
    passive_stuck:AtomicUsize,
    passive_now_without_read:AtomicUsize,
    passive_wait_seen:AtomicBool,
    passive_pause_wait:AtomicBool,
    passive_wait_failure:AtomicUsize,
    passive_guard_drift:AtomicUsize,

}
impl Signals {
    fn new() -> Self {
        Self {
            progress_pause_read: AtomicBool::new(false),
            progress_read_seen: AtomicBool::new(false),
            progress_read_release: AtomicBool::new(false),
            pending: AtomicU32::new(0),
            reads: AtomicUsize::new(0),
            fail_read: AtomicUsize::new(usize::MAX),
            pending_read: AtomicUsize::new(usize::MAX),
            pending_store: AtomicUsize::new(usize::MAX),
            expire_store: AtomicUsize::new(usize::MAX),
            regress: AtomicUsize::new(0),
            context: Mutex::new(None),
            return_regress: AtomicUsize::new(0),
            returned: Mutex::new(None),
            topology_ops: AtomicUsize::new(0),
            topology_fail: AtomicUsize::new(usize::MAX),
            topology_expire: AtomicUsize::new(usize::MAX),
            topology_words: Mutex::new(Vec::new()),
            topology_drift: AtomicUsize::new(usize::MAX),
            topology_bad_watermark: AtomicUsize::new(0),
            topology_injection: Mutex::new(None),
            topology_loads: AtomicUsize::new(0),
            topology_panic_guard: AtomicUsize::new(usize::MAX),
            wrappers:Mutex::new([(0x21,0),(0,1),(0,1),(0,1)]),
            passive_active:AtomicBool::new(false),passive_events:Mutex::new(Vec::new()),
            passive_fail:AtomicUsize::new(usize::MAX),passive_late:AtomicUsize::new(usize::MAX),
            passive_clock_regress:AtomicUsize::new(usize::MAX),passive_stuck:AtomicUsize::new(0),
            passive_now_without_read:AtomicUsize::new(0),passive_wait_seen:AtomicBool::new(false),
            passive_pause_wait:AtomicBool::new(false),passive_wait_failure:AtomicUsize::new(0),passive_guard_drift:AtomicUsize::new(usize::MAX),

        }
    }
}
struct CpuIo {
    cpu: Cpu,
    signals: Arc<Signals>,
    ram: Vec<u32>,
    source: crate::aic_pcie::PcieFaultSources,
}
impl CpuIo {
    fn wrapper_index(page:crate::cold_boundary::Page)->usize{
        use crate::cold_boundary::Page;
        match page{Page::Cr4=>0,Page::D11_0=>1,Page::D11_1=>2,Page::D11_2=>3,_=>panic!("nonwrapper page")}
    }
    fn passive_step(&mut self,event:PassiveEvent)->Result<usize,Error>{
        assert_eq!(test_flags()&0xc0,0xc0);
        self.signals.passive_now_without_read.store(0,Ordering::Release);
        let mut events=self.signals.passive_events.lock().unwrap();let at=events.len();events.push(event);drop(events);
        if at==self.signals.passive_fail.load(Ordering::Acquire){return Err(Error::TimedOut)}
        Ok(at)
    }
    fn passive_end(&mut self,at:usize){
        self.topology_inject(at,InjectionMoment::Loaded);
        if at==self.signals.passive_late.load(Ordering::Acquire){self.cpu.device.lock().unwrap().now=DEADLINE;}
        if at==self.signals.passive_clock_regress.load(Ordering::Acquire){self.cpu.device.lock().unwrap().now=0;}
        if at==self.signals.passive_guard_drift.load(Ordering::Acquire){self.cpu.device.lock().unwrap().dart[0x1000/4+7]=1;}
    }

    fn topology_inject(&mut self,at:usize,moment:InjectionMoment){
        let plan={let mut plan=self.signals.topology_injection.lock().unwrap();
            if plan.is_some_and(|p|p.at==at && p.moment==moment){
                if plan.as_ref().unwrap().skip!=0{plan.as_mut().unwrap().skip-=1;None}else{plan.take()}
            }else{None}};
        let Some(plan)=plan else{return};
        let mut device=self.cpu.device.lock().unwrap();
        match plan.drift{
            TopologyDrift::Power=>device.power=false,
            TopologyDrift::Link=>device.port[0x208/4]=0,
            TopologyDrift::Bar=>device.config.get_mut(&0x100).unwrap()[0x10/4]^=0x1000,
            TopologyDrift::Dart=>device.dart[0x1000/4+7]=1,
            TopologyDrift::Selector=>device.config.get_mut(&0x100).unwrap()[0x80/4]^=0x1000,
            TopologyDrift::Expiry=>device.now=DEADLINE,
            TopologyDrift::Closure=>self.signals.pending.store(782,Ordering::Release),
        }
    }

    fn topology_step(&mut self)->Result<usize,Error>{
        assert_eq!(test_flags() & 0xc0,0xc0);
        let n=self.signals.topology_ops.fetch_add(1,Ordering::AcqRel);
        if n==self.signals.topology_expire.load(Ordering::Acquire){self.cpu.device.lock().unwrap().now=DEADLINE;}
        if n==self.signals.topology_fail.load(Ordering::Acquire){return Err(Error::TimedOut)}
        Ok(n)
    }
}
impl Io for CpuIo {
    fn passive_store(&mut self,store:crate::cold_boundary::PassiveStore)->Result<(),Error>{
        let page=store.page();let offset=store.offset();let value=store.value();
        let at=self.passive_step(PassiveEvent::Store(page,offset,value))?;
        let index=Self::wrapper_index(page);
        let mut wrappers=self.signals.wrappers.lock().unwrap();
        let stuck=self.signals.passive_stuck.load(Ordering::Acquire);
        match offset{
            0x408=>wrappers[index].0=value,
            0x800=>{if !(stuck==1 && value==1) && !(stuck==2 && value==0){wrappers[index].1=value;}},
            _=>panic!("unexpected passive store offset"),
        }
        drop(wrappers);self.passive_end(at);Ok(())
    }

    fn topology_select(&mut self,page:crate::cold_boundary::Page)->Result<(),Error>{
        let passive=self.signals.passive_active.load(Ordering::Acquire);
        let at=if passive{self.passive_step(PassiveEvent::Select(page))?}else{self.topology_step()?};
        self.cpu.device.lock().unwrap().config.get_mut(&0x100).unwrap()[0x80/4]=page.address();
        if passive{self.passive_end(at)}else{self.topology_inject(at,InjectionMoment::Selected);}
        Ok(())
    }
    fn topology_read(&mut self,read:crate::cold_boundary::TopologyRead)->Result<u32,Error>{
        use crate::cold_boundary::Page;
        let passive=self.signals.passive_active.load(Ordering::Acquire);
        let n=if passive{0}else{self.topology_step()?};
        let value=match (read.page(),read.offset()){
            (Page::Chip,0)=>0x10074387,
            (Page::Chip,0xfc)=>Page::Erom.address(),
            (Page::Erom,offset)=>{
                let raw=self.signals.topology_words.lock().unwrap().get(offset as usize/4).copied().ok_or(Error::OutOfRange)?;
                if n==self.signals.topology_drift.load(Ordering::Acquire){raw^1}else{raw}
            },
            (Page::Cr4|Page::D11_0|Page::D11_1|Page::D11_2,offset @ (0x408|0x800))=>{
                let pair=self.signals.wrappers.lock().unwrap()[Self::wrapper_index(read.page())];
                if offset==0x408{pair.0}else{pair.1}
            },
            _=>panic!("unexpected typed topology read {read:?}"),
        };
        if passive{let at=self.passive_step(PassiveEvent::Read(read.page(),read.offset(),value))?;self.passive_end(at);}
        else{self.signals.topology_loads.fetch_add(1,Ordering::AcqRel);self.topology_inject(n,InjectionMoment::Loaded);}
        Ok(value)
    }

    fn now(&mut self) -> u64 {
        if self.signals.passive_active.load(Ordering::Acquire){
            let n=self.signals.passive_now_without_read.fetch_add(1,Ordering::AcqRel);
            if n>=20{
                self.signals.passive_wait_seen.store(true,Ordering::Release);
                if self.signals.passive_pause_wait.load(Ordering::Acquire){self.cpu.device.lock().unwrap().clock_step=0;}
                match self.signals.passive_wait_failure.load(Ordering::Acquire){
                    1=>self.cpu.device.lock().unwrap().now=DEADLINE,
                    2=>self.cpu.device.lock().unwrap().now=0,
                    _=>{},
                }
            }
        }
        Backend::now(&mut self.cpu)
    }
    fn pending(&mut self) -> Option<u32> {
        assert_eq!(test_flags() & 0xc0, 0xc0);
        let word = (0x2000 + 4 * 1024 + 4 * (1024 / 8)) / 4;
        self.ram[word + 24] = 0;
        self.ram[word + 25] = 0;
        let pending = self.signals.pending.load(Ordering::Acquire);
        if pending != 0 {
            self.ram[word + pending as usize / 32] |= 1 << (pending % 32);
        }
        self.source.asserted()
    }
    fn read(&mut self, r: Register) -> Result<u32, Error> {
        assert_eq!(test_flags() & 0xc0, 0xc0);
        self.signals.passive_now_without_read.store(0,Ordering::Release);
        if self.signals.progress_pause_read.swap(false,Ordering::AcqRel) {
            self.signals.progress_read_seen.store(true,Ordering::Release);
            let start=std::time::Instant::now();
            while !self.signals.progress_read_release.load(Ordering::Acquire)
                && start.elapsed()<std::time::Duration::from_secs(3) {
                std::thread::yield_now();
            }
        }
        if r==Register::Power(0x198){
            assert_ne!(self.signals.topology_ops.load(Ordering::Acquire),self.signals.topology_panic_guard.load(Ordering::Acquire),"injected post-load guard unwind");
            self.topology_inject(self.signals.topology_ops.load(Ordering::Acquire),InjectionMoment::Guard);
        }
        let n = self.signals.reads.fetch_add(1, Ordering::AcqRel);
        if n == self.signals.fail_read.load(Ordering::Acquire) {
            return Err(Error::TimedOut);
        }
        let result = Backend::read(&mut self.cpu, r);
        if n == self.signals.pending_read.load(Ordering::Acquire) {
            self.signals.pending.store(782, Ordering::Release)
        }
        result
    }
    fn store(&mut self, o: u16, v: u32) -> Result<(), Error> {
        assert_eq!(test_flags() & 0xc0, 0xc0);
        let n = self.cpu.device.lock().unwrap().writes.len();
        let result = Backend::store(&mut self.cpu, Register::Dart(o), v);
        if n == self.signals.pending_store.load(Ordering::Acquire) {
            self.signals.pending.store(782, Ordering::Release)
        }
        if n == self.signals.expire_store.load(Ordering::Acquire) {
            self.cpu.device.lock().unwrap().now = DEADLINE;
        }
        result
    }
}
struct Bridge {
    controller: Controller<CpuIo>,
    signals: Arc<Signals>,
}
impl Boundary for Bridge {
    fn cold_supported(&self) -> bool {
        true
    } // Source-coupled fixture; physical requester/AIC coverage is unproven.
    fn available(&self) -> bool {
        !self.controller.closed()
    }
    fn closed(&self) {
        panic!("legacy closure in cold path")
    }
    fn faulted(&self, _: u32) {
        panic!("legacy SID0 fault in cold path")
    }
    fn qualified(&self) -> Result<(), Error> {
        panic!("no AIC arm in cold bridge")
    }
    fn cold_evidence(&self, index: u64) -> Result<u64, Error> {
        self.controller.cached_fault_word(index)
    }
    fn cold_topology_word(&self,index:u64)->Result<u64,Error>{
        self.controller.topology_word(index)
    }
    fn cold_passive_word(&self,index:u64)->Result<u64,Error>{self.controller.passive_word(index)}
    fn cold_closed(&self) {
        self.controller.close()
    }
    fn cold_faulted(&self, s: u32) {
        self.controller.event(s, 17)
    }
}
struct Controlled {
    cpu: Cpu,
    bridge: &'static Bridge,
}
impl Controlled {
    fn returning(
        &mut self,
        hook: usize,
        floor: u64,
        result: Result<u64, Error>,
    ) -> Result<u64, Error> {
        let watermark = result?;
        if self.bridge.signals.return_regress.load(Ordering::Acquire) == hook {
            assert!(
                watermark > floor + 4,
                "hook must actually advance checked time"
            );
            let rewind = floor + (watermark - floor) / 2;
            let mut device = self.cpu.device.lock().unwrap();
            *self.bridge.signals.returned.lock().unwrap() = Some(Returned {
                floor,
                watermark,
                rewind,
                reads: device.reads,
                stores: device.writes.len(),
            });
            // A return-side regression that stays ABOVE the pre-hook policy
            // sample. Checking only the incoming floor cannot detect this.
            device.now = rewind;
        }
        Ok(watermark)
    }
}
impl Backend for Controlled {
    type Memory = Arc<Memory>;
    type Table = Table;
    type Charge = account::Charge;
    fn now(&mut self) -> u64 {
        Backend::now(&mut self.cpu)
    }
    fn read(&mut self, r: Register) -> Result<u32, Error> {
        Backend::read(&mut self.cpu, r)
    }
    fn store(&mut self, _: Register, _: u32) -> Result<(), Error> {
        panic!("legacy store route")
    }
    fn metadata(&mut self, n: u64) -> Result<Self::Charge, Error> {
        Backend::metadata(&mut self.cpu, n)
    }
    fn table(&mut self, _: usize, _: u64) -> Result<Table, Error> {
        panic!("no root/table allocation")
    }
    fn table_index(t: &Table) -> usize {
        <Cpu as Backend>::table_index(t)
    }
    fn table_physical(t: &Table) -> u64 {
        <Cpu as Backend>::table_physical(t)
    }
    fn pte(&mut self, _: &Table, _: usize, _: u64) {
        panic!("no PTE")
    }
    fn barrier(&mut self) {
        Backend::barrier(&mut self.cpu)
    }
    fn contiguous(m: &Arc<Memory>, o: u64, l: u64) -> Option<u64> {
        <Cpu as Backend>::contiguous(m, o, l)
    }
    fn cold_prepare(&mut self, c: &ColdContext, not_before: u64) -> Result<u64, Error> {
        *self.bridge.signals.context.lock().unwrap() = Some(c.clone());
        if self.bridge.signals.regress.load(Ordering::Acquire) == 1 {
            self.cpu.device.lock().unwrap().now = not_before - 2;
        }
        let result = cold_native::prepare(&self.bridge.controller, c, not_before);
        self.returning(1, not_before, result)
    }
    fn cold_store(
        &mut self,
        c: &ColdContext,
        r: Register,
        v: u32,
        not_before: u64,
    ) -> Result<u64, Error> {
        if self.bridge.signals.regress.load(Ordering::Acquire) == 2 {
            self.cpu.device.lock().unwrap().now = not_before - 2;
        }
        let result = cold_native::commit(&self.bridge.controller, c, r, v, not_before);
        self.returning(2, not_before, result)
    }
    fn cold_finish(&mut self, c: &ColdContext, not_before: u64) -> Result<u64, Error> {
        let result = cold_native::finish(&self.bridge.controller, c, not_before);
        self.returning(3, not_before, result)
    }
    fn cold_topology(&mut self,c:&ColdContext,not_before:u64)->Result<(crate::cold_boundary::TopologyEvidence,u64),Error>{
        if self.bridge.signals.regress.load(Ordering::Acquire)==4{
            self.cpu.device.lock().unwrap().now=not_before-2;
        }
        let (evidence,watermark)=cold_native::topology(&self.bridge.controller,c,not_before)?;
        let watermark=self.returning(4,not_before,Ok(watermark))?;
        let bad=self.bridge.signals.topology_bad_watermark.load(Ordering::Acquire);
        let watermark=match bad {1=>not_before-1,2=>DEADLINE,_=>watermark};
        Ok((evidence,watermark))
    }
    fn cold_passive1(&mut self,c:&ColdContext,not_before:u64)->Result<(crate::cold_boundary::PassiveEvidence,u64),Error>{
        self.bridge.signals.passive_active.store(true,Ordering::Release);
        if self.bridge.signals.regress.load(Ordering::Acquire)==5{self.cpu.device.lock().unwrap().now=not_before-2;}
        let (evidence,watermark)=cold_native::passive1(&self.bridge.controller,c,not_before)?;
        let watermark=self.returning(5,not_before,Ok(watermark))?;
        Ok((evidence,watermark))
    }
    fn cold_blocked(&self) -> bool {
        self.bridge.controller.blocked()
    }
    fn externally_blocked(&self) -> bool {
        false // This models Native's still-open legacy SID0 controller.
    }
}
fn setup() -> (
    &'static Group<Controlled>,
    &'static Bridge,
    Arc<crate::Process>,
    Arc<Mutex<Device>>,
) {
    assert!(crate::iommu::reserve_pcie(&crate::tests::j413_geometry()));
    let (_, device, account, _) = make();
    let signals = Arc::new(Signals::new());
    let scope = Box::leak(Box::new(Scope::new(SCOPE, 1)));
    let ram = vec![0u32; 0x10000 / 4];
    let source =
        crate::aic_pcie::PcieFaultSources::new(ram.as_ptr() as u64, 0x10000, 1024, 1024, crate::tests::j413_geometry().sources()).unwrap();
    let io = CpuIo {
        cpu: cpu_for(device.clone(), account.clone()),
        signals: signals.clone(),
        ram,
        source,
    };
    let bridge = Box::leak(Box::new(Bridge {
        controller: Controller::new(io, scope),
        signals,
    }));
    let group = Box::leak(Box::new(Group::with_boundary(
        Engine::new(
            Controlled {
                cpu: cpu_for(device.clone(), account.clone()),
                bridge,
            },
            J413,
        ),
        bridge,
    )));
    (group, bridge, crate::Process::new(account), device)
}
fn current<T>(p: &Arc<crate::Process>, call: impl FnOnce() -> T) -> T {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            crate::CURRENT.with(|p| *p.borrow_mut() = None)
        }
    }
    crate::CURRENT.with(|slot| *slot.borrow_mut() = Some(p.clone()));
    let _reset = Reset;
    call()
}
#[test]
fn coupled_native_hooks_keep_all_contexts_blocked_and_no_map_or_legacy_closure() {
    let (g, b, p, d) = setup();
    let v = current(&p, || ColdDenyOnlyV1::consume(g, &p, SCOPE, DEADLINE, 0)).unwrap();
    let h = d.lock().unwrap();
    assert_eq!(h.writes.len(), 49);
    assert_eq!(h.dart[0xc00 / 4], 0xffff);
    assert!(h.dart[0x1000 / 4..0x1040 / 4].iter().all(|v| *v == 0));
    assert!(h.dart[0x1400 / 4..0x1440 / 4].iter().all(|v| *v == 0));
    assert!(h.ptes.is_empty());
    assert_eq!(h.table_calls, 0);
    drop(h);
    let before = io_counts(&d);
    g.fault_source(782);
    assert!(b.controller.closed());
    assert_eq!(v.check(&p), Err(Error::AccessDenied));
    drop(v);
    assert_eq!(io_counts(&d), before);
    assert_eq!(p.account.stats()[0], METADATA_BYTES);
    assert_eq!(b.controller.evidence().unwrap().valid, (1u64 << 40) - 1);
    assert!(matches!(
        crate::owner::View::create(g, &p, SCOPE),
        Err(Error::Busy)
    ));
}
#[test]
fn masked_source_levels_close_before_any_dart_read_including_early_events() {
    for source in [781, 782].into_iter().chain(793..825) {
        let (g, b, p, d) = setup();
        b.signals.pending.store(source, Ordering::Release);
        assert!(current(&p, || ColdDenyOnlyV1::consume(g, &p, SCOPE, DEADLINE, 0)).is_err());
        assert_eq!(io_counts(&d), (0, 0));
        let e = b.controller.evidence().unwrap();
        assert_eq!(e.source, source);
        assert_eq!(e.valid, 0);
        assert!(b.controller.closed());
    }
    let (g, b, p, d) = setup();
    b.controller.event(782, 17);
    assert!(current(&p, || ColdDenyOnlyV1::consume(g, &p, SCOPE, DEADLINE, 0)).is_err());
    assert_eq!(io_counts(&d), (0, 0));
    assert!(b.controller.closed());
}
#[test]
fn after_each_stronger_deny_store_observed_fault_or_deadline_stops_without_replay() {
    for mode in 0..2 {
        for at in 0..49 {
            let (g, b, p, d) = setup();
            if mode == 0 {
                b.signals.pending_store.store(at, Ordering::Release)
            } else {
                b.signals.expire_store.store(at, Ordering::Release)
            }
            assert!(current(&p, || ColdDenyOnlyV1::consume(g, &p, SCOPE, DEADLINE, 0)).is_err());
            assert_eq!(io_counts(&d).1, at + 1);
            let before = io_counts(&d);
            g.fault_source(782);
            g.process_dying(&p);
            assert_eq!(io_counts(&d), before);
            assert!(b.controller.closed());
            assert!(
                d.lock()
                    .unwrap()
                    .writes
                    .iter()
                    .all(|(r, _)| !matches!(r, Register::Dart(0xc20 | 0x1400)))
            );
            assert_eq!(p.account.stats()[0], METADATA_BYTES);
        }
    }
}
#[test]
fn original_deadline_wrong_caller_epoch_and_stale_context_are_not_refreshed() {
    for deadline in [0, 1, u64::MAX] {
        let (g, _, p, d) = setup();
        assert!(current(&p, || ColdDenyOnlyV1::consume(g, &p, SCOPE, deadline, 0)).is_err());
        assert_eq!(io_counts(&d), (0, 0));
    }
    let (g, b, p, d) = setup();
    let v = current(&p, || ColdDenyOnlyV1::consume(g, &p, SCOPE, DEADLINE, 0)).unwrap();
    let c = b.signals.context.lock().unwrap().as_ref().unwrap().clone();
    assert_eq!(c.owner(), Arc::as_ptr(&p) as u64);
    assert_eq!(c.epoch(), 1);
    assert_eq!(c.deadline(), DEADLINE);
    let other = crate::Process::new(p.account.clone());
    let before = io_counts(&d);
    assert_eq!(
        current(&other, || cold_native::finish(&b.controller, &c, 0)),
        Err(Error::AccessDenied)
    );
    assert_eq!(io_counts(&d), before);
    assert_eq!(
        current(&p, || cold_native::prepare(&b.controller, &c, 0)),
        Err(Error::AccessDenied)
    );
    assert_eq!(io_counts(&d), before);
    d.lock().unwrap().now = DEADLINE;
    assert!(current(&p, || cold_native::finish(&b.controller, &c, 0)).is_err());
    assert!(b.controller.closed());
    assert_eq!(io_counts(&d), before);
    drop(v);
    let (mut e, d, _, _) = make();
    assert_eq!(
        e.claim_cold_deny_only_v1(&Lease::new(7, 2), DEADLINE, 0),
        Err(Error::AccessDenied)
    );
    assert_eq!(io_counts(&d), (0, 0));
}
#[test]
fn first_guard_read_failures_and_final_guard_fault_prevent_success() {
    let (g, b, p, _) = setup();
    let _v = current(&p, || ColdDenyOnlyV1::consume(g, &p, SCOPE, DEADLINE, 0)).unwrap();
    let count = b.signals.reads.load(Ordering::Acquire);
    for mode in 0..2 {
        for at in (0..134).chain([count - 1]) {
            let (g, b, p, d) = setup();
            if mode == 0 {
                b.signals.fail_read.store(at, Ordering::Release)
            } else {
                b.signals.pending_read.store(at, Ordering::Release)
            }
            assert!(
                current(&p, || ColdDenyOnlyV1::consume(g, &p, SCOPE, DEADLINE, 0)).is_err(),
                "{mode} {at}"
            );
            assert!(b.controller.closed());
            let before = io_counts(&d);
            g.fault_source(782);
            assert_eq!(io_counts(&d), before);
        }
    }
}
#[test]
fn policy_clock_floor_reaches_native_boundary_without_rebasing_the_budget() {
    for mode in 1..=2 {
        let (g, b, p, d) = setup();
        b.signals.regress.store(mode, Ordering::Release);
        assert!(current(&p, || ColdDenyOnlyV1::consume(g, &p, SCOPE, DEADLINE, 0)).is_err());
        assert_eq!(io_counts(&d).1, 0);
        assert!(b.controller.closed());
    }
}
#[test]
fn native_finish_rechecks_power_config_geometry_masks_and_every_stream() {
    for mode in 0..40 {
        let (g, b, p, d) = setup();
        let _v = current(&p, || ColdDenyOnlyV1::consume(g, &p, SCOPE, DEADLINE, 0)).unwrap();
        let c = b.signals.context.lock().unwrap().as_ref().unwrap().clone();
        {
            let mut h = d.lock().unwrap();
            match mode {
                0 => h.power = false,
                1 => h.config.get_mut(&0x100).unwrap()[1] |= 4,
                2 => h.dart[0] ^= 1,
                3 => h.dart[0x104 / 4] = 1,
                4 => h.dart[0x208 / 4] = 1,
                5 => h.port[0x828 / 4] ^= 1,
                6 => h.dart[0x100 / 4] |= 1 << 31,
                7 => h.dart[0xc00 / 4] = 0,
                8..=23 => h.dart[0x1000 / 4 + (mode - 8)] = 2,
                _ => h.dart[0x1400 / 4 + (mode - 24)] = 1,
            }
        }
        let stores = io_counts(&d).1;
        assert!(
            current(&p, || cold_native::finish(&b.controller, &c, 0)).is_err(),
            "{mode}"
        );
        assert!(b.controller.closed());
        assert_eq!(io_counts(&d).1, stores);
    }
}
#[test]
fn aic_source_view_refuses_geometry_overflow_and_out_of_scope_bits() {
    use crate::aic_pcie::PcieFaultSources as V;
    let g = crate::tests::j413_geometry();
    for (maximum, sources) in [
        (0, 1024),
        (1023, 1023),
        (8192, 1024),
        (1024, 1025),
        (1024, 824),
    ] {
        assert!(V::new(0, 0x10000, maximum, sources, g.sources()).is_none());
    }
    assert!(V::new(u64::MAX - 3, 0x10000, 1024, 1024, g.sources()).is_none());
    assert!(V::new(1, 0x10000, 1024, 1024, g.sources()).is_none());
    assert!(V::new(0, 8, 1024, 1024, g.sources()).is_none());
    let mut ram = vec![u32::MAX; 0x10000 / 4];
    let view = V::new(ram.as_ptr() as u64, 0x10000, 1024, 1024, g.sources()).unwrap();
    let word = (0x2000 + 4 * 1024 + 4 * (1024 / 8)) / 4;
    ram[word + 24] = 1 << 12;
    ram[word + 25] = 1 << 25;
    assert_eq!(view.asserted(), None);
    ram[word + 24] = 1 << 13;
    assert_eq!(view.asserted(), Some(781));
    ram[word + 24] = 0;
    ram[word + 25] = 1 << 24;
    assert_eq!(view.asserted(), Some(824));
}

#[test]
fn permanent_registry_witness_does_not_wait_for_the_legacy_isr_lock() {
    assert!(crate::iommu::reserve_pcie(&crate::tests::j413_geometry()));
    let held = crate::dart_groups::GROUPS.lock();
    let (send, receive) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        send.send(crate::iommu::pcie_reserved_exclusive()).unwrap();
    });
    let result = receive.recv_timeout(std::time::Duration::from_millis(500));
    drop(held);
    worker.join().unwrap();
    assert_eq!(result, Ok(true));
}

fn hook_return_regression(hook: usize, expected_stores: usize) {
    let (group, bridge, process, device) = setup();
    bridge.signals.return_regress.store(hook, Ordering::Release);
    assert!(
        current(&process, || ColdDenyOnlyV1::consume(
            group, &process, SCOPE, DEADLINE, 0
        ))
        .is_err()
    );
    let returned = bridge.signals.returned.lock().unwrap().unwrap();
    assert!(returned.floor < returned.rewind && returned.rewind + 1 < returned.watermark);
    assert_eq!(returned.stores, expected_stores);
    // No outer config/DART read or store may happen after the hook returned.
    assert_eq!(io_counts(&device), (returned.reads, returned.stores));
    assert!(bridge.controller.closed());
    let before = io_counts(&device);
    group.process_dying(&process);
    assert_eq!(io_counts(&device), before);
    assert!(matches!(
        crate::owner::View::create(group, &process, SCOPE),
        Err(Error::Busy)
    ));
}
#[test]
fn prepare_hook_return_regression_above_policy_floor_stops_before_outer_reads() {
    hook_return_regression(1, 0);
}
#[test]
fn store_hook_return_regression_above_policy_floor_stops_before_outer_reads() {
    hook_return_regression(2, 1);
}
#[test]
fn finish_hook_return_regression_above_policy_floor_never_publishes_deny_only() {
    hook_return_regression(3, 49);
}
#[test]
fn cold_validity_uses_controller_closure_when_legacy_controller_is_open() {
    let (group, bridge, process, device) = setup();
    let view = current(&process, || {
        ColdDenyOnlyV1::consume(group, &process, SCOPE, DEADLINE, 0)
    })
    .unwrap();
    let before = io_counts(&device);
    // Close only the cold controller; the lease and modeled legacy fault
    // controller remain open until the validity check observes this closure.
    bridge.controller.close();
    assert!(view.check(&process).is_err());
    assert_eq!(io_counts(&device), before);
}

#[path = "cold_control_tests.rs"]
pub(crate) mod control_tests;
