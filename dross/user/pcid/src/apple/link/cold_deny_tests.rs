use super::*;
use alloc::{rc::Rc, vec::Vec};
use core::cell::RefCell;
struct Model {
    log: Rc<RefCell<Vec<[u64; 5]>>>,
    fail: bool,
    info: [u64; 6],
}
impl Calls for Model {
    type Factory = ();
    fn info(&mut self, _: &()) -> Result<[u64; 6], Error> {
        Ok(self.info)
    }
    fn call(
        &mut self,
        _: &(),
        op: u64,
        epoch: u64,
        arg: u64,
        index: u64,
        floor: u64,
    ) -> Result<u64, Error> {
        self.log.borrow_mut().push([op, epoch, arg, index, floor]);
        if self.fail {
            Err(Error::TimedOut)
        } else {
            Ok(100)
        }
    }
}
fn model(fail: bool) -> (Caller<Model>, Rc<RefCell<Vec<[u64; 5]>>>) {
    let log = Rc::new(RefCell::new(Vec::new()));
    let c = Caller::new(
        (),
        Model {
            log: log.clone(),
            fail,
            info: [8, 0x13, 1, 13, 0, abi::SCOPE],
        },
    )
    .unwrap();
    (c, log)
}
#[test]
fn exact_factory_and_abi122_never_accept_legacy_map_or_app_rights() {
    assert_eq!(dross_abi::sys::PCIE_COLD_DENY, 122);
    let good = [8, 0x13, 1, 13, 0, abi::SCOPE];
    assert!(authority(&good));
    for i in 0..6 {
        let mut bad = good;
        bad[i] ^= 1;
        assert!(!authority(&bad));
    }
    assert!(!authority(&[8, 0x13, 1, 7, 0, 0x81120001]));
    assert!(!authority(&[8, 0x93, 1, 13, 0, abi::SCOPE]));
}
#[test]
fn actual_caller_preserves_original_deadline_and_one_use_even_on_error() {
    for fail in [false, true] {
        let (mut c, log) = model(fail);
        assert_eq!(c.info(0), Err(Error::AccessDenied));
        let result = c.begin(1234567, 42);
        assert_eq!(result.is_err(), fail);
        assert_eq!(c.begin(9999999, 42), Err(Error::Busy));
        let _ = c.check();
        let _ = c.info(3);
        let _ = c.word(1, 7);
        assert_eq!(
            *log.borrow(),
            [
                [abi::BEGIN, 0, 1234567, 0, 42],
                [abi::CHECK, 1, 0, 0, 0],
                [abi::INFO, 1, 0, 3, 0],
                [abi::WORD, 1, 1, 7, 0]
            ]
        );
    }
}
struct HardwareModel {
    now: u64,
    step: u64,
    watermark: u64,
    fail: bool,
    calls: Vec<u64>,
}
impl Hardware for HardwareModel {
    fn cold_now(&mut self) -> u64 {
        let n = self.now;
        self.now += self.step;
        n
    }
    fn begin(&mut self, d: u64, _floor: u64) -> Result<u64, Error> {
        self.calls.push(d);
        if self.fail {
            Err(Error::TimedOut)
        } else {
            Ok(self.now)
        }
    }
    fn check(&mut self) -> Result<u64, Error> {
        Ok(self.watermark)
    }
}
#[test]
fn engine_from_preflight_passes_unchanged_deadline_and_never_restarts() {
    let mut e = Engine::new(HardwareModel {
        now: 10,
        step: 1,
        watermark: 12,
        fail: false,
        calls: Vec::new(),
    });
    assert_eq!(e.begin_cold_deny(1000), Ok(1));
    assert_eq!(e.deadline, Some(1000));
    assert_eq!(e.cold_custody().calls, [1000]);
    assert!(e.begin_cold_deny(2000).is_err());
    assert_eq!(e.deadline, Some(1000));
    assert_eq!(e.cold_custody().calls, [1000]);
    assert_eq!(e.phase(), Phase::ColdDenyRetained);
}
#[test]
fn engine_rejects_budget_failure_and_return_regression_above_input_floor() {
    for (now, step, watermark, deadline, fail, expected_calls) in [
        (10, 1, 12, 10, false, 0),
        (10, 1, 12, MAX_RUN_NS + 11, false, 0),
        (10, 1, 12, 1000, true, 1),
        (10, 1, 100, 1000, false, 1),
        (10, 1000, 12, 1000, false, 1),
    ] {
        let mut e = Engine::new(HardwareModel {
            now,
            step,
            watermark,
            fail,
            calls: Vec::new(),
        });
        assert!(e.begin_cold_deny(deadline).is_err());
        assert_eq!(e.cold_custody().calls.len(), expected_calls);
        assert!(e.begin_cold_deny(deadline + 1).is_err());
        assert_eq!(e.cold_custody().calls.len(), expected_calls);
    }
}

#[test]
fn static_init_seed_requires_exactly_one_factory_without_duplicate_annotations_or_app_roles() {
    let good = b"@deny\nboot-epoch 1794450000\nprogram apple-pcie-deny\n";
    assert!(seed(good, 1));
    for count in [0, 2, 3] {
        assert!(!seed(good, count));
    }
    for text in [
        "@deny\nprogram apple-pcie-deny\n",
        "@deny\n@deny\nboot-epoch 1\nprogram apple-pcie-deny\n",
        "@deny\nboot-epoch 1\nboot-epoch 2\nprogram apple-pcie-deny\n",
        "@deny\nboot-epoch 1\nprogram application\n",
        "@deny\n@hardware\nboot-epoch 1\nprogram apple-pcie-deny\n",
    ] {
        assert!(!seed(text.as_bytes(), 1));
    }
}

#[test]
fn exact_prepared_mode_never_accepts_both_authorities_or_silently_falls_back() {
    assert_eq!(mode(None, 1, 0), Some(Mode::RetainedMap));
    assert_eq!(mode(Some("cold-deny"), 0, 1), Some(Mode::ColdDeny));
    assert_eq!(mode(Some("cold-deny-progress"), 0, 1), Some(Mode::ColdDenyProgress));
    assert_eq!(mode(Some("cold-passive1-progress"), 0, 1), Some(Mode::ColdPassive1Progress));
    assert_eq!(mode(Some("cold-topology"),0,1),Some(Mode::ColdTopology));
    assert_eq!(mode(Some("cold-topology-progress"),0,1),Some(Mode::ColdTopologyProgress));
    assert_eq!(mode(Some("cold-passive1"),0,1),Some(Mode::ColdPassive1));
    for value in [None, Some("cold-deny"), Some("cold-deny-progress"), Some("cold-topology"), Some("cold-topology-progress"), Some("cold-passive1"), Some("cold-passive1-progress"), Some("force"), Some("retained-map")] {
        for dma in 0..3 {
            for deny in 0..3 {
                if (value, dma, deny) == (None, 1, 0)
                    || (value, dma, deny) == (Some("cold-deny"), 0, 1)
                    || (value, dma, deny) == (Some("cold-deny-progress"), 0, 1)
                    || (value, dma, deny) == (Some("cold-passive1-progress"), 0, 1)
                    || (value, dma, deny) == (Some("cold-topology"), 0, 1)
                    || (value, dma, deny) == (Some("cold-topology-progress"), 0, 1)
                    || (value, dma, deny) == (Some("cold-passive1"), 0, 1)
                {
                    continue;
                }
                assert_eq!(mode(value, dma, deny), None);
            }
        }
    }
}

#[test]
fn topology_caller_binds_epoch_original_deadline_clock_and_single_attempt() {
    let (mut caller,log)=model(false);
    assert_eq!(caller.topology(10,1000),Err(Error::AccessDenied));
    caller.begin(1000,10).unwrap();
    assert_eq!(caller.topology(100,1000),Ok(100));
    assert_eq!(log.borrow().last(),Some(&[abi::TOPOLOGY,1,0,0,100]));
    assert!(caller.topology(101,1000).is_err());
    assert!(caller.topology(99,100).is_err());
}

#[derive(Clone,Debug,PartialEq,Eq)]
enum TopologyEvent{Clock(u64),Begin(u64,u64),Check,Topology(u64,u64),Passive1(u64,u64)}
struct TopologyHardware{
    clocks:alloc::collections::VecDeque<u64>,
    events:Vec<TopologyEvent>,
    topology_result:Result<u64,Error>,
    passive_result:Result<u64,Error>,
}
impl Hardware for TopologyHardware{
    fn cold_now(&mut self)->u64{
        let now=self.clocks.pop_front().expect("unexpected user clock read");
        self.events.push(TopologyEvent::Clock(now));now
    }
    fn begin(&mut self,deadline:u64,floor:u64)->Result<u64,Error>{
        self.events.push(TopologyEvent::Begin(deadline,floor));Ok(20)
    }
    fn check(&mut self)->Result<u64,Error>{self.events.push(TopologyEvent::Check);Ok(30)}
    fn topology(&mut self,deadline:u64,floor:u64)->Result<u64,Error>{
        self.events.push(TopologyEvent::Topology(deadline,floor));self.topology_result
    }
    fn passive1(&mut self,deadline:u64,floor:u64)->Result<u64,Error>{
        self.events.push(TopologyEvent::Passive1(deadline,floor));self.passive_result
    }
}
fn topology_engine(clocks:&[u64],result:Result<u64,Error>)->Engine<TopologyHardware>{
    Engine::new(TopologyHardware{clocks:clocks.iter().copied().collect(),events:Vec::new(),topology_result:result,passive_result:Ok(200)})
}
#[test]
fn topology_engine_continues_begin_check_once_with_original_budget_before_diagnostics(){
    let mut e=topology_engine(&[10,21,31,40,101],Ok(100));
    e.begin_cold_deny(1000).unwrap();
    assert_eq!(e.qualify_cold_topology(1000),Ok(1));
    assert_eq!(e.phase(),Phase::ColdTopologyQualified);
    assert_eq!(e.clock.last,Some(101));
    assert_eq!(e.deadline,Some(1000));
    let expected=alloc::vec![TopologyEvent::Clock(10),TopologyEvent::Begin(1000,10),TopologyEvent::Clock(21),
        TopologyEvent::Check,TopologyEvent::Clock(31),TopologyEvent::Clock(40),TopologyEvent::Topology(1000,40),TopologyEvent::Clock(101)];
    assert_eq!(e.cold_custody().events,expected);
    assert!(e.qualify_cold_topology(1000).is_err());
    assert!(e.begin_cold_deny(2000).is_err());
    assert_eq!(e.cold_custody().events,expected);
}
#[test]
fn topology_engine_clock_and_transport_failures_remain_retained_without_retry_or_later_clock(){
    for (clocks,result,expected) in [
        (&[10,21,31,20][..],Ok(100),Fault::Clock),
        (&[10,21,31,40][..],Ok(39),Fault::Clock),
        (&[10,21,31,40][..],Ok(1000),Fault::Deadline),
        (&[10,21,31,40,99][..],Ok(100),Fault::Clock),
        (&[10,21,31,40,1000][..],Ok(100),Fault::Deadline),
        (&[10,21,31,40][..],Err(Error::TimedOut),Fault::Transport),
    ]{
        let mut e=topology_engine(clocks,result);e.begin_cold_deny(1000).unwrap();
        let failed=e.qualify_cold_topology(1000).unwrap_err();
        assert_eq!(failed.fault,expected);assert!(failed.retained);
        assert_eq!(e.phase(),Phase::ColdTopologyObserving);
        let events=e.cold_custody().events.clone();
        assert!(e.qualify_cold_topology(1000).is_err());
        assert_eq!(e.cold_custody().events,events);
        assert_eq!(e.deadline,Some(1000));
    }
}
#[test]
fn topology_engine_rejects_fresh_phase_and_budget_renewal_without_access(){
    let mut e=topology_engine(&[10,21,31],Ok(100));
    assert!(e.qualify_cold_topology(1000).is_err());assert!(e.cold_custody().events.is_empty());
    e.begin_cold_deny(1000).unwrap();
    let before=e.cold_custody().events.clone();
    assert_eq!(e.qualify_cold_topology(1001).unwrap_err().fault,Fault::Deadline);
    assert!(e.qualify_cold_topology(1000).is_err());
    assert_eq!(e.cold_custody().events,before);
}
#[test]
fn topology_caller_mismatched_deadline_never_reaches_syscall_and_failure_never_retries(){
    for fail in [false,true]{
        let (mut c,log)=model(fail);let _=c.begin(1000,10);
        assert!(c.topology(100,1001).is_err());assert_eq!(log.borrow().len(),1);
        let _=c.topology(100,1000);assert_eq!(log.borrow().len(),2);
        assert_eq!(c.topology(100,1000),Err(Error::Busy));assert_eq!(log.borrow().len(),2);
        let _=c.topology_word(0x10003);
        assert_eq!(log.borrow().last(),Some(&[abi::TOPOLOGY_WORD,1,0,0x10003,0]));
    }
}

#[test]
fn passive1_caller_requires_successful_topology_and_same_budget_and_never_retries(){
    let (mut c,log)=model(false);
    assert!(c.passive1(10,1000).is_err());c.begin(1000,10).unwrap();
    assert!(c.passive1(100,1000).is_err());assert_eq!(log.borrow().len(),1);
    c.topology(100,1000).unwrap();
    assert!(c.passive1(100,1001).is_err());assert_eq!(log.borrow().len(),2);
    assert_eq!(c.passive1(100,1000),Ok(100));
    assert_eq!(log.borrow().last(),Some(&[abi::PASSIVE1,1,0,0,100]));
    assert_eq!(c.passive1(100,1000),Err(Error::Busy));
    c.passive_word(0x2000).unwrap();assert_eq!(log.borrow().last(),Some(&[abi::PASSIVE_WORD,1,0,0x2000,0]));
    let (mut c,log)=model(false);c.begin(1000,10).unwrap();c.calls.fail=true;
    assert!(c.topology(100,1000).is_err());assert!(c.passive1(100,1000).is_err());assert_eq!(log.borrow().len(),2);
    let (mut c,log)=model(false);c.begin(1000,10).unwrap();c.topology(100,1000).unwrap();c.calls.fail=true;
    assert!(c.passive1(100,1000).is_err());assert_eq!(c.passive1(100,1000),Err(Error::Busy));assert_eq!(log.borrow().len(),3);
}
#[test]
fn passive1_engine_merges_watermark_before_return_clock_and_never_renews_or_retries(){
    for (tail,result,fault) in [
        (&[110,201][..],Ok(200),None),(&[99][..],Ok(200),Some(Fault::Clock)),
        (&[110][..],Ok(109),Some(Fault::Clock)),(&[110][..],Ok(1000),Some(Fault::Deadline)),
        (&[110,199][..],Ok(200),Some(Fault::Clock)),(&[110,1000][..],Ok(200),Some(Fault::Deadline)),
        (&[110][..],Err(Error::TimedOut),Some(Fault::Transport)),
    ]{
        let clocks:Vec<_>=[10,21,31,40,101].into_iter().chain(tail.iter().copied()).collect();
        let mut e=topology_engine(&clocks,Ok(100));
        e.begin_cold_deny(1000).unwrap();e.qualify_cold_topology(1000).unwrap();e.cold_custody().passive_result=result;
        let outcome=e.qualify_cold_passive1(1000);
        match fault{None=>{assert_eq!(outcome,Ok(1));assert_eq!(e.phase(),Phase::ColdPassive1);},Some(fault)=>{
            let failure=outcome.unwrap_err();assert_eq!(failure.fault,fault);assert!(failure.retained);assert_eq!(e.phase(),Phase::ColdPassive1Observing);
        }}
        let events=e.cold_custody().events.clone();assert!(e.qualify_cold_passive1(1000).is_err());
        assert!(e.begin_cold_deny(2000).is_err());assert_eq!(e.cold_custody().events,events);assert_eq!(e.deadline,Some(1000));
    }
}
#[test]
fn passive1_engine_rejects_wrong_phase_failed_topology_and_budget_before_access(){
    let mut e=topology_engine(&[10,21,31,40],Err(Error::TimedOut));
    assert!(e.qualify_cold_passive1(1000).is_err());assert!(e.cold_custody().events.is_empty());
    e.begin_cold_deny(1000).unwrap();assert!(e.qualify_cold_passive1(1000).is_err());
    assert!(e.qualify_cold_topology(1000).is_err());assert!(e.qualify_cold_passive1(1000).is_err());
    assert!(!e.cold_custody().events.iter().any(|e|matches!(e,TopologyEvent::Passive1(..))));
    let mut e=topology_engine(&[10,21,31,40,101],Ok(100));e.begin_cold_deny(1000).unwrap();e.qualify_cold_topology(1000).unwrap();
    let before=e.cold_custody().events.clone();assert_eq!(e.qualify_cold_passive1(1001).unwrap_err().fault,Fault::Deadline);
    assert_eq!(e.cold_custody().events,before);assert!(e.qualify_cold_passive1(1000).is_err());
}

#[test]
fn selected_mode_keeps_deny_progress_and_passive_progress_prefixes_distinct() {
    for (mode,cold,topology,passive,progress) in [
        (Mode::RetainedMap,false,false,false,false),
        (Mode::ColdDeny,true,false,false,false),
        (Mode::ColdDenyProgress,true,false,false,true),
        (Mode::ColdTopology,true,true,false,false),
        (Mode::ColdTopologyProgress,true,true,false,true),
        (Mode::ColdPassive1,true,true,true,false),
        (Mode::ColdPassive1Progress,true,true,true,true),
    ] {
        assert_eq!((mode.cold(),mode.topology(),mode.passive1(),mode.progress()),
            (cold,topology,passive,progress));
        assert_eq!(mode.diagnostic_name().is_some(),progress);
        let mut engine=topology_engine(&[10,21,31,40,101,110,201],Ok(100));
        engine.begin_cold_deny(1000).unwrap();
        let before=engine.cold_custody().events.clone();
        let (topology_result,passive_result)=engine.continue_cold_mode(mode,1000);
        assert_eq!(topology_result.is_some(),topology);
        assert_eq!(passive_result.is_some(),passive);
        if !topology {
            assert_eq!(engine.cold_custody().events,before);
            assert_eq!(engine.phase(),Phase::ColdDenyRetained);
            assert_eq!(engine.clock.last,Some(31));
        } else if passive {
            assert_eq!(passive_result,Some(Ok(1)));
            assert_eq!(engine.phase(),Phase::ColdPassive1);
        } else {
            assert_eq!(topology_result,Some(Ok(1)));
            assert_eq!(engine.phase(),Phase::ColdTopologyQualified);
        }
        assert_eq!(engine.deadline,Some(1000));
    }
    // Even an already-qualified phase cannot turn the deny diagnostic into a
    // continuation: its source-selected dispatch performs no call at all.
    let mut engine=topology_engine(&[],Ok(100));
    engine.phase=Phase::ColdTopologyQualified;
    assert_eq!(engine.continue_cold_mode(Mode::ColdDenyProgress,1000),(None,None));
    assert!(engine.cold_custody().events.is_empty());
}

#[test]
fn deny_diagnostic_actual_caller_remains_begin_check_then_cached_only() {
    let (mut caller,log)=model(false);
    assert_eq!(caller.begin(1000,10),Ok(100));
    assert_eq!(caller.check(),Ok(100));
    caller.info(4).unwrap();caller.word(0,0).unwrap();caller.fault(0).unwrap();
    assert_eq!(*log.borrow(),[
        [abi::BEGIN,0,1000,0,10],[abi::CHECK,1,0,0,0],
        [abi::INFO,1,0,4,0],[abi::WORD,1,0,0,0],[abi::FAULT,1,0,0,0],
    ]);
    assert_eq!(caller.begin(1001,10),Err(Error::Busy));
    assert_eq!(log.borrow().len(),5);
}

#[test]
fn bootstrap_and_finish_use_the_tested_mode_policy_and_terminal_before_cached_diagnostics() {
    let native=include_str!("native.rs");
    assert!(native.contains("\"mode\" => value == \"wifi\" || link::cold_deny::mode(Some(value.as_str()), 0, 1).is_some()"));
    assert!(native.contains("self.mode.topology()"));
    assert!(native.contains("self.mode.passive1()"));
    let observer=include_str!("native_progress.rs");
    assert!(observer.contains("if !self.mode.progress() { return Ok(true); }"));
    let main=include_str!("main.rs");
    assert!(main.contains("engine.continue_cold_mode(mode, deadline)"));
    let marker=main.find("Stage::DiagnosticTerminal").unwrap();
    let terminal=main.find("{name} terminal phase={:?}").unwrap();
    let diagnostics=main.find("engine.cold_custody().print_cold_passive_evidence()").unwrap();
    assert!(marker<terminal && terminal<diagnostics);
    assert_eq!(super::super::cold_progress::Stage::DiagnosticTerminal as u8,15);
    assert_eq!(abi::CHECK,1);
    assert_eq!(abi::TOPOLOGY,5);
}

#[test]
fn topology_progress_dispatch_stops_before_passive1_on_success_or_any_failure() {
    for (tail,result,fault,topology_calls) in [
        (&[40,101][..],Ok(100),None,1),
        (&[20][..],Ok(100),Some(Fault::Clock),0),
        (&[40][..],Ok(39),Some(Fault::Clock),1),
        (&[40][..],Ok(1000),Some(Fault::Deadline),1),
        (&[40,99][..],Ok(100),Some(Fault::Clock),1),
        (&[40,1000][..],Ok(100),Some(Fault::Deadline),1),
        (&[40][..],Err(Error::TimedOut),Some(Fault::Transport),1),
    ] {
        let clocks:Vec<_>=[10,21,31].into_iter().chain(tail.iter().copied()).collect();
        let mut engine=topology_engine(&clocks,result);
        engine.begin_cold_deny(1000).unwrap();
        let (topology,passive)=engine.continue_cold_mode(Mode::ColdTopologyProgress,1000);
        assert_eq!(passive,None);
        match fault {
            None=>{assert_eq!(topology,Some(Ok(1)));assert_eq!(engine.phase(),Phase::ColdTopologyQualified);},
            Some(fault)=>{let failed=topology.unwrap().unwrap_err();assert_eq!(failed.fault,fault);assert!(failed.retained);},
        }
        let events=engine.cold_custody().events.clone();
        assert_eq!(events.iter().filter(|e|matches!(e,TopologyEvent::Topology(..))).count(),topology_calls);
        assert!(!events.iter().any(|e|matches!(e,TopologyEvent::Passive1(..))));
        let (again,passive)=engine.continue_cold_mode(Mode::ColdTopologyProgress,1000);
        assert_eq!(again.unwrap().unwrap_err().fault,Fault::Reused);assert_eq!(passive,None);
        assert_eq!(engine.cold_custody().events,events);
        assert_eq!(engine.deadline,Some(1000));
    }
    for phase in [Phase::ColdTopologyQualified,Phase::ColdPassive1,Phase::ColdBeginning] {
        let mut engine=topology_engine(&[],Ok(100));engine.phase=phase;
        let (topology,passive)=engine.continue_cold_mode(Mode::ColdTopologyProgress,1000);
        assert_eq!(topology.unwrap().unwrap_err().fault,Fault::Reused);assert_eq!(passive,None);
        assert!(engine.cold_custody().events.is_empty());
    }
}

#[test]
fn topology_progress_caller_preserves_floor_one_attempt_and_cached_only_tail() {
    for (floor,fail) in [(100,false),(101,false),(100,true)] {
        let (mut caller,log)=model(false);
        caller.begin(1000,10).unwrap();caller.check().unwrap();
        caller.calls.fail=fail;
        assert_eq!(caller.topology(floor,1000).is_ok(),floor==100 && !fail);
        assert_eq!(log.borrow().as_slice(),[
            [abi::BEGIN,0,1000,0,10],[abi::CHECK,1,0,0,0],[abi::TOPOLOGY,1,0,0,floor],
        ]);
        assert_eq!(caller.topology(floor,1000),Err(Error::Busy));
        if floor>100 || fail {
            // Failed or regressing topology never authorizes the next prefix.
            assert_eq!(caller.passive1(floor,1000),Err(Error::AccessDenied));
        }
        caller.calls.fail=false;
        caller.topology_word(0).unwrap();caller.info(4).unwrap();caller.fault(0).unwrap();
        assert!(log.borrow().iter().all(|call|call[0]!=abi::PASSIVE1));
        assert_eq!(log.borrow().len(),6);
    }
}

#[test]
fn passive1_progress_actual_dispatch_preserves_full_prefix_and_passive_failures_are_one_attempt() {
    for (tail,result,fault,passive_calls) in [
        (&[110,201][..],Ok(200),None,1),
        (&[99][..],Ok(200),Some(Fault::Clock),0),
        (&[110][..],Ok(109),Some(Fault::Clock),1),
        (&[110][..],Ok(1000),Some(Fault::Deadline),1),
        (&[110,199][..],Ok(200),Some(Fault::Clock),1),
        (&[110,1000][..],Ok(200),Some(Fault::Deadline),1),
        (&[110][..],Err(Error::TimedOut),Some(Fault::Transport),1),
    ] {
        let clocks:Vec<_>=[10,21,31,40,101].into_iter().chain(tail.iter().copied()).collect();
        let mut engine=topology_engine(&clocks,Ok(100));
        engine.begin_cold_deny(1000).unwrap();engine.cold_custody().passive_result=result;
        let (topology,passive)=engine.continue_cold_mode(Mode::ColdPassive1Progress,1000);
        assert_eq!(topology,Some(Ok(1)));
        match fault {
            None=>{
                assert_eq!(passive,Some(Ok(1)));assert_eq!(engine.phase(),Phase::ColdPassive1);
                assert_eq!(engine.clock.last,Some(201));
                assert_eq!(engine.cold_custody().events,alloc::vec![
                    TopologyEvent::Clock(10),TopologyEvent::Begin(1000,10),TopologyEvent::Clock(21),
                    TopologyEvent::Check,TopologyEvent::Clock(31),TopologyEvent::Clock(40),
                    TopologyEvent::Topology(1000,40),TopologyEvent::Clock(101),TopologyEvent::Clock(110),
                    TopologyEvent::Passive1(1000,110),TopologyEvent::Clock(201),
                ]);
            },
            Some(fault)=>{
                let failed=passive.unwrap().unwrap_err();assert_eq!(failed.fault,fault);assert!(failed.retained);
                assert_eq!(engine.phase(),Phase::ColdPassive1Observing);
            },
        }
        let events=engine.cold_custody().events.clone();
        assert_eq!(events.iter().filter(|e|matches!(e,TopologyEvent::Topology(..))).count(),1);
        assert_eq!(events.iter().filter(|e|matches!(e,TopologyEvent::Passive1(..))).count(),passive_calls);
        let (topology,passive)=engine.continue_cold_mode(Mode::ColdPassive1Progress,1000);
        assert_eq!(topology.unwrap().unwrap_err().fault,Fault::Reused);assert_eq!(passive,None);
        assert_eq!(engine.qualify_cold_passive1(1000).unwrap_err().fault,Fault::Reused);
        assert!(engine.begin_cold_deny(2000).is_err());
        assert_eq!(engine.cold_custody().events,events);assert_eq!(engine.deadline,Some(1000));
    }
}

#[test]
fn passive1_progress_dispatch_never_continues_failed_topology_or_stale_phase() {
    for (tail,result,fault,topology_calls) in [
        (&[20][..],Ok(100),Fault::Clock,0),
        (&[40][..],Ok(39),Fault::Clock,1),
        (&[40][..],Ok(1000),Fault::Deadline,1),
        (&[40,99][..],Ok(100),Fault::Clock,1),
        (&[40][..],Err(Error::TimedOut),Fault::Transport,1),
    ] {
        let clocks:Vec<_>=[10,21,31].into_iter().chain(tail.iter().copied()).collect();
        let mut engine=topology_engine(&clocks,result);engine.begin_cold_deny(1000).unwrap();
        let (topology,passive)=engine.continue_cold_mode(Mode::ColdPassive1Progress,1000);
        let failed=topology.unwrap().unwrap_err();assert_eq!(failed.fault,fault);assert!(failed.retained);
        assert_eq!(passive,None);
        let events=engine.cold_custody().events.clone();
        assert_eq!(events.iter().filter(|e|matches!(e,TopologyEvent::Topology(..))).count(),topology_calls);
        assert!(!events.iter().any(|e|matches!(e,TopologyEvent::Passive1(..))));
        let (topology,passive)=engine.continue_cold_mode(Mode::ColdPassive1Progress,1000);
        assert_eq!(topology.unwrap().unwrap_err().fault,Fault::Reused);assert_eq!(passive,None);
        assert_eq!(engine.cold_custody().events,events);assert_eq!(engine.deadline,Some(1000));
    }
    for phase in [Phase::Preflight,Phase::ColdTopologyQualified,Phase::ColdPassive1Observing,Phase::ColdPassive1] {
        let mut engine=topology_engine(&[],Ok(100));engine.phase=phase;
        let (topology,passive)=engine.continue_cold_mode(Mode::ColdPassive1Progress,1000);
        assert_eq!(topology.unwrap().unwrap_err().fault,Fault::Reused);assert_eq!(passive,None);
        assert!(engine.cold_custody().events.is_empty());
    }
}
