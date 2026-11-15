extern crate std;
use super::*;
use std::vec::Vec;

struct Fake {
    values: [u32; NODES.len()],
    writes: Vec<(usize, u32)>,
    now: u64,
    stuck: Option<usize>,
    fail_write: Option<usize>,
    regress_parent: bool,
    reads: [usize; NODES.len()],
    regress_selected_at: Option<usize>,
}
impl Fake {
    fn off() -> Self {
        Self {
            values: [0; NODES.len()],
            writes: Vec::new(),
            now: 1,
            stuck: None,
            fail_write: None,
            regress_parent: false,
            reads: [0; NODES.len()],
            regress_selected_at: None,
        }
    }
}
impl Registers for Fake {
    fn now(&mut self) -> u64 {
        self.now += 1_000;
        self.now
    }
    fn read(&mut self, i: usize) -> Result<u32, Fault> {
        self.reads[i] += 1;
        if i == 2 && self.regress_selected_at == Some(self.reads[i]) {
            return Ok(0);
        }
        if self.regress_parent && self.writes.iter().any(|&(i, _)| i == 2) && i == 0 {
            return Ok(0);
        }
        Ok(self.values[i])
    }
    fn write(&mut self, i: usize, value: u32) -> Result<(), Fault> {
        self.writes.push((i, value));
        if self.fail_write == Some(i) {
            return Err(Fault::Hardware);
        }
        self.values[i] = (value & !(15 << 4)) | if self.stuck == Some(i) { 0 } else { 15 << 4 };
        Ok(())
    }
    fn wait(&mut self) {
        self.now += 100_000;
    }
}

#[test]
fn only_selected_dependency_closure_is_raised_in_parent_order() {
    for (domain, order) in [
        (Domain::I2c1, &[0, 1, 2][..]),
        (Domain::I2c3, &[0, 1, 3]),
        (Domain::PcieGp, &[4, 5, 6, 7]),
        (Domain::AudioDma, &[0, 1, 9, 10, 11]),
        (Domain::Mca1, &[0, 1, 9, 10, 11, 12]),
        (Domain::Mca2, &[0, 1, 9, 10, 11, 13]),
        (Domain::Mca0, &[0, 1, 9, 10, 11, 14]),
    ] {
        let mut engine = Engine::new(Fake::off());
        assert_eq!(engine.ensure_on(domain, 1_000_000_000).unwrap().raw, 255);
        assert_eq!(
            engine
                .registers()
                .writes
                .iter()
                .map(|&(i, _)| i)
                .collect::<Vec<_>>(),
            order
        );
        assert!(!engine.poisoned());
    }
}

#[test]
fn shared_parents_are_kept_on_and_already_stable_nodes_are_not_written() {
    let mut engine = Engine::new(Fake::off());
    engine.ensure_on(Domain::I2c1, 1_000_000_000).unwrap();
    engine.ensure_on(Domain::I2c3, 1_000_000_000).unwrap();
    engine.ensure_on(Domain::I2c1, 1_000_000_000).unwrap();
    assert_eq!(
        engine
            .registers()
            .writes
            .iter()
            .map(|&(i, _)| i)
            .collect::<Vec<_>>(),
        [0, 1, 2, 3]
    );
}

#[test]
fn auto_is_disabled_history_is_not_acknowledged_and_unrelated_controls_survive() {
    let mut fake = Fake::off();
    fake.values = [AUTO_ENABLE | FLAGS | (7 << 16) | (5 << 24) | 0xff; NODES.len()];
    let mut engine = Engine::new(fake);
    engine.ensure_on(Domain::I2c1, 1_000_000_000).unwrap();
    for &(_, written) in &engine.registers().writes {
        assert_eq!(written & (AUTO_ENABLE | FLAGS), 0);
        assert_eq!(written & ((15 << 16) | (15 << 24)), (7 << 16) | (5 << 24));
        assert_eq!(written & 15, 15);
        assert_eq!(written & RESET_OR_DISABLE, 0);
    }
}

#[test]
fn invalid_deadline_and_preexisting_reset_do_not_mutate_hardware() {
    for deadline in [0, 1, u64::MAX, MAX_DEADLINE_NS + 100_000] {
        let mut engine = Engine::new(Fake::off());
        assert_eq!(
            engine.ensure_on(Domain::I2c1, deadline),
            Err(Fault::Deadline)
        );
        assert!(engine.registers().writes.is_empty());
        assert!(!engine.poisoned());
    }
    for bit in [1 << 31, 1 << 10] {
        let mut fake = Fake::off();
        fake.values[0] = bit;
        let mut engine = Engine::new(fake);
        assert_eq!(
            engine.ensure_on(Domain::I2c1, 1_000_000_000),
            Err(Fault::ResetOrDisabled)
        );
        assert!(engine.registers().writes.is_empty());
    }
}

#[test]
fn failed_child_retains_raised_parents_and_poisons_all_further_writes() {
    let mut fake = Fake::off();
    fake.stuck = Some(2);
    let mut engine = Engine::new(fake);
    assert_eq!(
        engine.ensure_on(Domain::I2c1, 1_000_000_000),
        Err(Fault::Deadline)
    );
    assert!(engine.poisoned());
    assert_eq!(engine.registers().values[..2], [255, 255]);
    assert_eq!(engine.registers().writes.len(), 3);
    assert_eq!(
        engine.ensure_on(Domain::PcieGp, 1_000_000_000),
        Err(Fault::Poisoned)
    );
    assert_eq!(engine.registers().writes.len(), 3);
    assert!(engine.read(Domain::I2c1).unwrap().uncertain);
}

#[test]
fn uncertain_store_is_not_retried_or_rolled_back() {
    let mut fake = Fake::off();
    fake.fail_write = Some(1);
    let mut engine = Engine::new(fake);
    assert_eq!(
        engine.ensure_on(Domain::I2c1, 1_000_000_000),
        Err(Fault::Hardware)
    );
    assert!(engine.poisoned());
    assert_eq!(engine.registers().writes.len(), 2);
    assert_eq!(engine.registers().values[0], 255);
}

#[test]
fn final_child_state_cannot_substitute_for_still_active_parents() {
    let mut fake = Fake::off();
    fake.regress_parent = true;
    let mut engine = Engine::new(fake);
    assert_eq!(
        engine.ensure_on(Domain::I2c1, 1_000_000_000),
        Err(Fault::Hardware)
    );
    assert!(engine.poisoned());
    assert_eq!(engine.registers().writes.len(), 3);
}

#[test]
fn caller_deadline_bounds_the_whole_parent_sequence() {
    let mut fake = Fake::off();
    fake.stuck = Some(0);
    let mut engine = Engine::new(fake);
    assert_eq!(
        engine.ensure_on(Domain::I2c1, 500_000),
        Err(Fault::Deadline)
    );
    assert!(engine.registers().now < 1_000_000);
    assert_eq!(engine.registers().writes.len(), 1);
    assert!(engine.poisoned());
}

#[test]
fn gpio_state_is_observable_but_has_no_force_on_path() {
    let mut engine = Engine::new(Fake::off());
    assert_eq!(engine.read(Domain::Gpio).unwrap().raw, 0);
    assert_eq!(
        engine.ensure_on(Domain::Gpio, 1_000_000_000),
        Err(Fault::ReadOnly)
    );
    assert!(engine.registers().writes.is_empty());
}

#[test]
fn returned_observation_is_the_final_validated_sample() {
    let mut fake = Fake::off();
    fake.regress_selected_at = Some(4);
    let mut engine = Engine::new(fake);
    let result = engine.ensure_on(Domain::I2c1, 1_000_000_000).unwrap();
    assert_eq!(result.raw, 255);
    assert_eq!(engine.registers().reads[2], 3);
    assert!(!engine.poisoned());
    let mut fake = Fake::off();
    fake.regress_selected_at = Some(3);
    let mut engine = Engine::new(fake);
    assert_eq!(
        engine.ensure_on(Domain::I2c1, 1_000_000_000),
        Err(Fault::Hardware)
    );
    assert!(engine.poisoned());
}
