//! Host-only tests of the exact unwired kernel module; never maps hardware.
#![allow(dead_code)]
#[macro_export]
macro_rules! println {($($t:tt)*)=>{std::println!($($t)*)};}
mod mem {pub fn map_mmio(_:u64,_:u64)->u64{panic!("host source test cannot map watchdog hardware")}}
#[path = "../../../dross/kernel/src/platform/aarch64/qcom_watchdog.rs"]
mod wdt;
use std::cell::RefCell;
use std::rc::Rc;
use wdt::*;
#[derive(Default)]
struct Model {
    words: [u32; 6],
    writes: Vec<(usize, u32)>,
    unstable: bool,
    ignore_enable: bool,
    fail_after_reset: bool,
    reads: usize,
}
impl Registers for Rc<RefCell<Model>> {
    fn read32(&mut self, offset: usize) -> u32 {
        let mut m = self.borrow_mut();
        m.reads += 1;
        if offset == STATUS && m.unstable {
            m.words[3] = m.words[3].wrapping_add(2);
        }
        m.words[offset / 4]
    }
    fn write32(&mut self, offset: usize, value: u32) {
        let mut m = self.borrow_mut();
        m.writes.push((offset, value));
        if offset != ENABLE || !m.ignore_enable {
            m.words[offset / 4] = value;
        }
        if offset == RESET {
            m.words[3] = 0;
            if m.fail_after_reset {
                m.unstable = true;
            }
        }
    }
    fn barrier(&mut self) {}
}
fn fixture() -> (Owner<Rc<RefCell<Model>>>, Rc<RefCell<Model>>, RecoveryPermit) {
    let io = Rc::new(RefCell::new(Model::default()));
    (Owner::new(io.clone()), io, unsafe { RecoveryPermit::for_reviewed_qualification() })
}
#[test]
fn rejects_invalid_periods_and_mapping() {
    for (b, v) in [(0, 100), (10, 10), (20, 10), (1000, 40000)] {
        assert_eq!(Profile::source_millis(b, v), Err(Error::Range));
    }
    assert!(unsafe { Mmio::new(0x1001, BASE, BYTES) }.is_err());
    assert!(unsafe { Mmio::new(0x1000, BASE + 4, BYTES) }.is_err());
}
#[test]
fn exact_source_sequence_and_explicit_cleanup() {
    let (mut owner, io, permit) = fixture();
    let profile = Profile::source_millis(15000, 18000).unwrap();
    assert_eq!((profile.bark_ticks(), profile.bite_ticks()), (491475, 589770));
    owner.arm(profile, &permit).unwrap();
    assert_eq!(io.borrow().writes, [(ENABLE, 0), (RESET, 1), (BARK, 491475), (BITE, 589770), (ENABLE, 1)]);
    io.borrow_mut().words[3] = 400;
    assert!(owner.pet().unwrap().reset_observed());
    assert_eq!(owner.state(), State::Armed);
    owner.disarm_after_completed_operation().unwrap();
    assert_eq!(owner.state(), State::Disarmed);
    assert_eq!(owner.pet(), Err(Error::State));
}
#[test]
fn stable_read_is_finite_without_writes() {
    let (mut owner, io, _) = fixture();
    io.borrow_mut().unstable = true;
    assert_eq!(owner.snapshot(), Err(Error::Unstable));
    assert_eq!(io.borrow().reads, 19);
    assert!(io.borrow().writes.is_empty());
}
#[test]
fn failed_arm_retains_uncertainty_without_disabling_on_drop() {
    let (mut owner, io, permit) = fixture();
    io.borrow_mut().ignore_enable = true;
    assert_eq!(owner.arm(Profile::source_millis(15000, 18000).unwrap(), &permit), Err(Error::Readback));
    assert_eq!(owner.state(), State::Uncertain);
    let writes = io.borrow().writes.len();
    drop(owner);
    assert_eq!(io.borrow().writes.len(), writes);
}
#[test]
fn pet_read_failure_is_uncertain_and_cannot_disarm() {
    let (mut owner, io, permit) = fixture();
    owner.arm(Profile::source_millis(15000, 18000).unwrap(), &permit).unwrap();
    io.borrow_mut().fail_after_reset = true;
    assert_eq!(owner.pet(), Err(Error::Unstable));
    assert_eq!(owner.state(), State::Uncertain);
    assert_eq!(owner.disarm_after_completed_operation(), Err(Error::State));
}
#[test]
fn measured_clock_requires_progress_and_bounds() {
    let a = Snapshot { enable: 1, status: 100 << 1, bark: 491475, bite: 589770 };
    let b = Snapshot { status: (100 + 32765) << 1, ..a };
    assert_eq!(observe_rate(a, b, 1_000_000_000).unwrap().estimated_hz, 32765);
    assert_eq!(observe_rate(a, a, 1_000_000_000), Err(Error::CounterStopped));
    assert_eq!(observe_rate(a, b, 8_000_000_001), Err(Error::Range));
}
