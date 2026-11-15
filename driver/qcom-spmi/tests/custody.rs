//! The kernel's custody rules for process-bound authority (dross/kernel/src/platform/aarch64/qcom_custody.rs), as the
//! PMIC key and slider sources use them: a source follows the grant to a restarted driver, never away from a live one.
#[path = "../../../dross/kernel/src/platform/aarch64/qcom_custody.rs"]
mod qcom_custody;
use qcom_custody::{Arm, Claim, Holder, Refusal, Sources, claim};
use std::{cell::Cell, rc::Rc};

/// A process: an identity and whether it is still running.
#[derive(Clone)]
struct Process {
    pid: u32,
    running: Rc<Cell<bool>>,
}
impl Process {
    fn new(pid: u32) -> Self {
        Self { pid, running: Rc::new(Cell::new(true)) }
    }
    fn exit(&self) {
        self.running.set(false);
    }
}
impl Holder for Process {
    fn same(&self, other: &Self) -> bool {
        self.pid == other.pid
    }
    fn gone(&self) -> bool {
        !self.running.get()
    }
}

/// The kernel's sequence for IRQ_ARM: the table's answer, then the hardware steps it asks for, recorded.
fn arm(table: &mut Sources<Process, 7>, i: usize, caller: &Process, steps: &mut Vec<&'static str>) -> Result<(), Refusal> {
    if table.arm(i, caller)? == Arm::Again {
        steps.push("disarm");
        table.disarmed(i);
    }
    steps.push("arm");
    table.armed(i, caller.clone());
    Ok(())
}

#[test]
fn claims() {
    let (a, b) = (Process::new(1), Process::new(2));
    assert_eq!(claim(None, &a), Claim::Free);
    assert_eq!(claim(Some(&a), &a), Claim::Own);
    assert_eq!(claim(Some(&a), &b), Claim::Held);
    a.exit();
    assert_eq!(claim(Some(&a), &b), Claim::TakeOver);
}

#[test]
fn a_clean_stop_leaves_nothing_to_take_over() {
    let mut table = Sources::<Process, 7>::new();
    let (first, second) = (Process::new(1), Process::new(2));
    let mut steps = Vec::new();
    for source in [3, 4, 6] {
        arm(&mut table, source, &first, &mut steps).unwrap();
    }
    for source in [3, 4, 6] {
        assert_eq!(table.disarm(source, &first), Ok(true));
        table.disarmed(source);
    }
    first.exit();
    steps.clear();
    for source in [3, 4, 6] {
        arm(&mut table, source, &second, &mut steps).unwrap();
    }
    assert_eq!(steps, ["arm", "arm", "arm"]);
}

#[test]
fn a_crashed_owner_hands_its_sources_to_the_next_run() {
    let mut table = Sources::<Process, 7>::new();
    let (first, second) = (Process::new(1), Process::new(2));
    let mut steps = Vec::new();
    for source in [3, 4, 6] {
        arm(&mut table, source, &first, &mut steps).unwrap();
    }
    // Before it stops, the second run is refused and nothing is touched.
    assert_eq!(table.arm(3, &second), Err(Refusal::Busy));
    assert_eq!(table.disarm(3, &second), Err(Refusal::NotOwner));
    first.exit();
    steps.clear();
    for source in [3, 4, 6] {
        arm(&mut table, source, &second, &mut steps).unwrap();
    }
    // Each pin is put back (interrupt off, status cleared) before it is armed again.
    assert_eq!(steps, ["disarm", "arm", "disarm", "arm", "disarm", "arm"]);
    assert!([3, 4, 6].into_iter().all(|source| table.is_armed(source)));
    // Now bound to the second run: arming again is a double arm, and the second run can disarm.
    assert_eq!(table.arm(3, &second), Err(Refusal::Busy));
    assert_eq!(table.disarm(3, &second), Ok(true));
}

#[test]
fn a_third_run_takes_over_from_the_second() {
    let mut table = Sources::<Process, 7>::new();
    let runs: Vec<Process> = (1..=3).map(Process::new).collect();
    let mut steps = Vec::new();
    arm(&mut table, 6, &runs[0], &mut steps).unwrap();
    runs[0].exit();
    arm(&mut table, 6, &runs[1], &mut steps).unwrap();
    assert_eq!(table.arm(6, &runs[2]), Err(Refusal::Busy));
    runs[1].exit();
    arm(&mut table, 6, &runs[2], &mut steps).unwrap();
    assert_eq!(steps, ["arm", "disarm", "arm", "disarm", "arm"]);
}

#[test]
fn a_stopped_owners_source_may_be_disarmed_by_the_next_holder() {
    let mut table = Sources::<Process, 7>::new();
    let (first, second) = (Process::new(1), Process::new(2));
    arm(&mut table, 0, &first, &mut Vec::new()).unwrap();
    first.exit();
    assert_eq!(table.disarm(0, &second), Ok(true));
    table.disarmed(0);
    assert_eq!(table.disarm(0, &second), Ok(false));
    assert!(!table.is_armed(0));
}

#[test]
fn a_failed_hardware_step_leaves_the_table_unchanged() {
    let mut table = Sources::<Process, 7>::new();
    let (first, second) = (Process::new(1), Process::new(2));
    arm(&mut table, 4, &first, &mut Vec::new()).unwrap();
    first.exit();
    // The take-over's disarm failed: the kernel returns before `disarmed`, so the source is still the first run's
    // and the next attempt asks for the same steps.
    assert_eq!(table.arm(4, &second), Ok(Arm::Again));
    assert_eq!(table.arm(4, &second), Ok(Arm::Again));
}

#[test]
fn sources_out_of_range_are_invalid() {
    let table = Sources::<Process, 7>::new();
    let caller = Process::new(1);
    assert_eq!(table.arm(7, &caller), Err(Refusal::Invalid));
    assert_eq!(table.disarm(7, &caller), Err(Refusal::Invalid));
    assert!(!table.is_armed(7));
}
