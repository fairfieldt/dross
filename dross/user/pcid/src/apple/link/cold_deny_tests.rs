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
    for value in [None, Some("cold-deny"), Some("force"), Some("retained-map")] {
        for dma in 0..3 {
            for deny in 0..3 {
                if (value, dma, deny) == (None, 1, 0)
                    || (value, dma, deny) == (Some("cold-deny"), 0, 1)
                {
                    continue;
                }
                assert_eq!(mode(value, dma, deny), None);
            }
        }
    }
}

#[test]
fn dormant_topology_caller_binds_epoch_and_clock_without_deadline_operand() {
    let (mut caller,log)=model(false);
    assert_eq!(caller.topology(10,1000),Err(Error::AccessDenied));
    caller.begin(1000,10).unwrap();
    assert_eq!(caller.topology(100,1000),Ok(100));
    assert_eq!(log.borrow().last(),Some(&[abi::TOPOLOGY,1,0,0,100]));
    assert!(caller.topology(101,1000).is_err());
    assert!(caller.topology(99,100).is_err());
}
