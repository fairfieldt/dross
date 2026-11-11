// SPDX-License-Identifier: GPL-2.0-or-later
//! Fixed acceptance-only teardown order. Advancing means the caller checked the
//! actual reply/syscall result; this host cursor is never a GPU completion proof.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Queue(usize),
    Unmap(usize),
    Sync(usize),
    Vm(usize),
    Bo { side: usize, index: usize },
    CheckAliases,
    ReleaseAliases(usize),
}

const STEPS: [Step; 22] = [
    Step::Queue(0),
    Step::Queue(1),
    Step::Unmap(0),
    Step::Unmap(1),
    Step::Sync(0),
    Step::Sync(1),
    Step::Vm(0),
    Step::Vm(1),
    Step::Bo { side: 0, index: 0 },
    Step::Bo { side: 0, index: 1 },
    Step::Bo { side: 0, index: 2 },
    Step::Bo { side: 0, index: 3 },
    Step::Bo { side: 0, index: 4 },
    Step::Bo { side: 1, index: 0 },
    Step::Bo { side: 1, index: 1 },
    Step::Bo { side: 1, index: 2 },
    Step::Bo { side: 1, index: 3 },
    Step::Bo { side: 1, index: 4 },
    Step::Bo { side: 1, index: 5 },
    Step::CheckAliases,
    Step::ReleaseAliases(0),
    Step::ReleaseAliases(1),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Invalid;

pub struct Sequence {
    cursor: usize,
}
impl Sequence {
    pub fn after_compute(completed: u64, stage: u32) -> Result<Self, Invalid> {
        if completed != 5 || stage != 90 {
            return Err(Invalid);
        }
        Ok(Self { cursor: 0 })
    }
    pub fn next(&self) -> Option<Step> {
        STEPS.get(self.cursor).copied()
    }
    pub fn stage(&self) -> u32 {
        100 + self.cursor as u32 * 10
    }
    pub fn confirmed(&mut self, step: Step) -> Result<(), Invalid> {
        if self.next() != Some(step) {
            return Err(Invalid);
        }
        self.cursor += 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_compute_or_guard_path_cannot_enter_teardown() {
        for completed in [0, 1, 2, 3, 4, 6, u64::MAX] {
            assert!(Sequence::after_compute(completed, 90).is_err());
        }
        for stage in [0, 40, 80, 89, 91, 320, u32::MAX] {
            assert!(Sequence::after_compute(5, stage).is_err());
        }
    }

    #[test]
    fn all_wire_proofs_and_guards_precede_cpu_alias_release() {
        let release = STEPS
            .iter()
            .position(|step| matches!(step, Step::ReleaseAliases(_)))
            .unwrap();
        assert_eq!(release, 20);
        assert_eq!(STEPS[release - 1], Step::CheckAliases);
        for side in 0..2 {
            let at = |wanted| STEPS.iter().position(|step| *step == wanted).unwrap();
            assert!(at(Step::Queue(side)) < at(Step::Unmap(side)));
            assert!(at(Step::Unmap(side)) < at(Step::Vm(side)));
            assert!(at(Step::Sync(side)) < at(Step::Vm(side)));
            for index in 0..if side == 0 { 5 } else { 6 } {
                assert!(at(Step::Vm(side)) < at(Step::Bo { side, index }));
                assert!(at(Step::Bo { side, index }) < release);
            }
        }
    }

    #[test]
    fn incorrect_or_replayed_confirmation_cannot_skip_a_close_reply() {
        let mut sequence = Sequence::after_compute(5, 90).unwrap();
        for wrong in [Step::Vm(0), Step::CheckAliases, Step::ReleaseAliases(0)] {
            assert_eq!(sequence.confirmed(wrong), Err(Invalid));
            assert_eq!(sequence.next(), Some(Step::Queue(0)));
            assert_eq!(sequence.stage(), 100);
        }
        sequence.confirmed(Step::Queue(0)).unwrap();
        assert_eq!(sequence.confirmed(Step::Queue(0)), Err(Invalid));
        assert_eq!(sequence.next(), Some(Step::Queue(1)));
    }

    #[test]
    fn failure_at_any_close_prefix_keeps_that_step_unconfirmed() {
        for failed_at in 0..STEPS.len() {
            let mut sequence = Sequence::after_compute(5, 90).unwrap();
            for step in &STEPS[..failed_at] {
                sequence.confirmed(*step).unwrap();
            }
            // The native caller returns/parks on an error instead of confirming
            // this step. No subsequent alias or GPU operation can be selected.
            assert_eq!(sequence.next(), Some(STEPS[failed_at]));
            assert_eq!(sequence.next(), Some(STEPS[failed_at]));
            assert_eq!(sequence.stage(), 100 + failed_at as u32 * 10);
        }
    }

    #[test]
    fn only_complete_checked_sequence_reaches_distinct_success_stage() {
        let mut sequence = Sequence::after_compute(5, 90).unwrap();
        for step in STEPS {
            assert_eq!(sequence.next(), Some(step));
            sequence.confirmed(step).unwrap();
        }
        assert_eq!(sequence.next(), None);
        assert_eq!(sequence.stage(), 320);
        assert_eq!(sequence.confirmed(Step::ReleaseAliases(1)), Err(Invalid));
        assert_eq!(sequence.stage(), 320);
    }
}
