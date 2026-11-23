// SPDX-License-Identifier: GPL-2.0-or-later
//! Portable sequencing foundation, derived from system-pmcheck's checked phase
//! boundaries. Firmware and privileged entry values stay in the backend.
use core::mem::ManuallyDrop;

pub const MAX_PARTICIPANTS: usize = 16;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Participant {
    pub id: u8,
    /// IDs which must have acknowledged Quiescent/Running before this one.
    pub quiesce_after: u16,
    pub resume_after: u16,
    /// Trusted inventory fact, not a client-provided waiver. Every hardware
    /// owner in the graph must be represented, including retained DMA owners.
    pub supported: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanError {
    Limit,
    Identifier,
    Duplicate,
    Dependency,
    Cycle,
}
pub struct Plan {
    participants: [Option<Participant>; MAX_PARTICIPANTS],
    quiesce: [u8; MAX_PARTICIPANTS],
    resume: [u8; MAX_PARTICIPANTS],
    count: usize,
}
impl Plan {
    pub fn new(participants: &[Participant]) -> Result<Self, PlanError> {
        if participants.len() > MAX_PARTICIPANTS {
            return Err(PlanError::Limit);
        }
        let mut result = Self {
            participants: [None; MAX_PARTICIPANTS],
            quiesce: [0; MAX_PARTICIPANTS],
            resume: [0; MAX_PARTICIPANTS],
            count: participants.len(),
        };
        let mut mask = 0u16;
        for &p in participants {
            if p.id as usize >= MAX_PARTICIPANTS {
                return Err(PlanError::Identifier);
            }
            let bit = 1 << p.id;
            if mask & bit != 0 {
                return Err(PlanError::Duplicate);
            }
            mask |= bit;
            result.participants[p.id as usize] = Some(p);
        }
        for p in participants {
            if (p.quiesce_after | p.resume_after) & !mask != 0
                || (p.quiesce_after | p.resume_after) & (1 << p.id) != 0
            {
                return Err(PlanError::Dependency);
            }
        }
        for resume in [false, true] {
            let mut done = 0u16;
            for index in 0..participants.len() {
                let p = result
                    .participants
                    .iter()
                    .flatten()
                    .find(|p| {
                        let after = if resume {
                            p.resume_after
                        } else {
                            p.quiesce_after
                        };
                        done & (1 << p.id) == 0 && after & !done == 0
                    })
                    .ok_or(PlanError::Cycle)?;
                let id = p.id;
                if resume {
                    result.resume[index] = id;
                } else {
                    result.quiesce[index] = id;
                }
                done |= 1 << id;
            }
        }
        Ok(result)
    }
    pub fn quiesce_order(&self) -> &[u8] {
        &self.quiesce[..self.count]
    }
    pub fn resume_order(&self) -> &[u8] {
        &self.resume[..self.count]
    }
    pub fn unsupported(&self) -> Option<u8> {
        self.participants
            .iter()
            .flatten()
            .find(|p| !p.supported)
            .map(|p| p.id)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blocker {
    PlatformEntryWake,
    OwnerQuiescence,
}
/// Admission is read-only, before any participant pause or platform prepare.
/// An Apple implementation can expose state/admission without implementing the
/// privileged entry trait below; unsupported entry has no success stub.
pub trait Admission {
    fn admit(&self) -> Result<(), Blocker>;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnterOutcome {
    Resumed,
    NoSleep,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Resumed,
    NoSleepRestored,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParticipantState {
    Quiescent,
    Running,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Proof {
    pub id: u8,
    pub epoch: u64,
    pub state: ParticipantState,
}
/// A suspend request created by the supervisor. Times are monotonic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Intent {
    pub epoch: u64,
    pub deadline: u64,
}

/// Refused means the owner did not transition, or explicitly permits a
/// checked pre-entry cancel. A lost, late or invalid reply is uncertain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepError<E> {
    Refused(E),
    Uncertain(E),
    Cancelled,
}

/// An owner may clamp the supplied deadline to its own limit. It must return
/// Uncertain if a submitted request can still execute or has no checked reply.
pub trait Backend: Admission {
    type Error;
    fn now(&self) -> u64;
    fn cancel_requested(&mut self, epoch: u64) -> bool;
    fn quiesce(&mut self, id: u8, intent: Intent) -> Result<Proof, StepError<Self::Error>>;
    fn prepare(&mut self, intent: Intent) -> Result<(), StepError<Self::Error>>;
    /// Only an actual checked kernel return grants restore authority. Refused
    /// means entry did not happen and the privileged boundary is safe to cancel.
    fn enter(&mut self, intent: Intent) -> Result<EnterOutcome, StepError<Self::Error>>;
    fn cancel_prepare(&mut self, intent: Intent) -> Result<(), Self::Error>;
    /// Restore platform isolation and firmware before any driver DMA resumes.
    fn restore(&mut self, intent: Intent, outcome: EnterOutcome) -> Result<(), Self::Error>;
    fn resume(&mut self, id: u8, intent: Intent) -> Result<Proof, Self::Error>;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Quiesce(u8),
    Prepare,
    Enter,
    Cancel,
    Restore,
    Resume(u8),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Running,
    Retained { epoch: u64, stage: Stage },
}
#[derive(Debug, PartialEq, Eq)]
pub enum Error<E> {
    Unsupported(Blocker),
    UnsupportedOwner(u8),
    Stale,
    Busy,
    Deadline,
    Proof,
    Cancelled,
    Refused(E),
    Backend(E),
}
enum EntryFailure<E> {
    Cancel(Error<E>),
    Retain(Error<E>),
}

/// Owns the backend and its capabilities. Drop never releases an uncertain
/// owner. `into_backend` succeeds only in Running; reset/recovery of retained
/// state needs a separately proved platform mechanism, absent from this cohort.
pub struct Coordinator<B: Backend> {
    backend: ManuallyDrop<B>,
    state: State,
    last_epoch: u64,
    extracted: bool,
}
impl<B: Backend> Drop for Coordinator<B> {
    fn drop(&mut self) {
        if self.state == State::Running && !self.extracted {
            // SAFETY: a checked running backend is still uniquely owned and
            // has not been extracted. Retained backends are intentionally kept.
            unsafe {
                ManuallyDrop::drop(&mut self.backend);
            }
        }
    }
}
impl<B: Backend> Coordinator<B> {
    pub fn new(backend: B) -> Self {
        Self {
            backend: ManuallyDrop::new(backend),
            state: State::Running,
            last_epoch: 0,
            extracted: false,
        }
    }
    pub fn state(&self) -> State {
        self.state
    }
    pub fn into_backend(mut self) -> Result<B, Self> {
        if self.state != State::Running {
            return Err(self);
        }
        self.extracted = true;
        // SAFETY: sole extraction, recorded so Drop cannot access it again.
        Ok(unsafe { ManuallyDrop::take(&mut self.backend) })
    }
    fn mark(&mut self, intent: Intent, stage: Stage) {
        self.state = State::Retained {
            epoch: intent.epoch,
            stage,
        };
    }

    fn live(&self, intent: Intent) -> Result<(), Error<B::Error>> {
        if self.backend.now() >= intent.deadline || intent.deadline == u64::MAX {
            Err(Error::Deadline)
        } else {
            Ok(())
        }
    }

    fn may_enter(&mut self, intent: Intent) -> Result<(), Error<B::Error>> {
        self.live(intent)?;
        if self.backend.cancel_requested(intent.epoch) {
            return Err(Error::Cancelled);
        }
        Ok(())
    }

    fn step<T>(result: Result<T, StepError<B::Error>>) -> Result<T, EntryFailure<B::Error>> {
        result.map_err(|error| match error {
            StepError::Refused(error) => EntryFailure::Cancel(Error::Refused(error)),
            StepError::Uncertain(error) => EntryFailure::Retain(Error::Backend(error)),
            StepError::Cancelled => EntryFailure::Cancel(Error::Cancelled),
        })
    }

    fn check_proof(
        &self,
        proof: Proof,
        id: u8,
        intent: Intent,
        state: ParticipantState,
    ) -> Result<(), Error<B::Error>> {
        if proof
            != (Proof {
                id,
                epoch: intent.epoch,
                state,
            })
        {
            return Err(Error::Proof);
        }
        self.live(intent)
    }

    fn resume(
        &mut self,
        plan: &Plan,
        intent: Intent,
        completed: u16,
    ) -> Result<(), Error<B::Error>> {
        for &id in plan.resume_order() {
            if completed & (1 << id) == 0 {
                continue;
            }
            self.mark(intent, Stage::Resume(id));
            self.live(intent)?;
            let proof = self.backend.resume(id, intent).map_err(Error::Backend)?;
            self.check_proof(proof, id, intent, ParticipantState::Running)?;
        }
        self.live(intent)?;
        self.state = State::Running;
        Ok(())
    }

    pub fn suspend(
        &mut self,
        plan: &Plan,
        intent: Intent,
        recovery_budget_ns: u64,
    ) -> Result<Outcome, Error<B::Error>> {
        if self.state != State::Running {
            return Err(Error::Busy);
        }
        if intent.epoch == 0 || intent.epoch <= self.last_epoch {
            return Err(Error::Stale);
        }
        self.live(intent)?;
        if let Some(id) = plan.unsupported() {
            return Err(Error::UnsupportedOwner(id));
        }
        self.backend.admit().map_err(Error::Unsupported)?;
        self.last_epoch = intent.epoch;

        let mut completed = 0;
        let mut preparing = false;
        let entry = (|| {
            for &id in plan.quiesce_order() {
                self.may_enter(intent).map_err(EntryFailure::Cancel)?;
                self.mark(intent, Stage::Quiesce(id));
                let proof = Self::step(self.backend.quiesce(id, intent))?;
                // A late proof is uncertain, just like an expired read.
                self.check_proof(proof, id, intent, ParticipantState::Quiescent)
                    .map_err(EntryFailure::Retain)?;
                completed |= 1 << id;
            }
            self.may_enter(intent).map_err(EntryFailure::Cancel)?;
            self.mark(intent, Stage::Prepare);
            preparing = true;
            Self::step(self.backend.prepare(intent))?;
            self.may_enter(intent).map_err(EntryFailure::Cancel)?;
            self.mark(intent, Stage::Enter);
            Self::step(self.backend.enter(intent))
        })();

        let outcome = match entry {
            Ok(outcome) => outcome,
            Err(EntryFailure::Cancel(error)) => {
                if preparing || completed != 0 {
                    let recovery = Intent {
                        deadline: self.backend.now().saturating_add(recovery_budget_ns),
                        ..intent
                    };
                    if preparing {
                        self.mark(recovery, Stage::Cancel);
                        self.live(recovery)?;
                        self.backend
                            .cancel_prepare(recovery)
                            .map_err(Error::Backend)?;
                    }
                    self.resume(plan, recovery, completed)?;
                } else {
                    self.state = State::Running;
                }
                return Err(error);
            }
            Err(EntryFailure::Retain(error)) => return Err(error),
        };

        self.mark(intent, Stage::Restore);
        self.live(intent)?;
        let recovery = Intent {
            deadline: self.backend.now().saturating_add(recovery_budget_ns),
            ..intent
        };
        self.live(recovery)?;
        self.backend
            .restore(recovery, outcome)
            .map_err(Error::Backend)?;
        self.resume(plan, recovery, completed)?;
        Ok(match outcome {
            EnterOutcome::Resumed => Outcome::Resumed,
            EnterOutcome::NoSleep => Outcome::NoSleepRestored,
        })
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::{cell::Cell, rc::Rc, vec::Vec};
    struct TestBackend {
        seen: Vec<Stage>,
        fail: Option<usize>,
        wrong: bool,
        outcome: EnterOutcome,
        drop_count: Rc<Cell<usize>>,
        admitted: bool,
        expire_after: Option<usize>,
        refuse: Option<Stage>,
        cancel_at: Option<usize>,
    }
    impl Drop for TestBackend {
        fn drop(&mut self) {
            self.drop_count.set(self.drop_count.get() + 1);
        }
    }
    impl Admission for TestBackend {
        fn admit(&self) -> Result<(), Blocker> {
            if self.admitted {
                Ok(())
            } else {
                Err(Blocker::PlatformEntryWake)
            }
        }
    }
    impl TestBackend {
        fn step(&mut self, s: Stage) -> Result<(), ()> {
            self.seen.push(s);
            if self.fail == Some(self.seen.len() - 1) {
                Err(())
            } else {
                Ok(())
            }
        }
        fn forward(&mut self, stage: Stage) -> Result<(), StepError<()>> {
            self.step(stage).map_err(StepError::Uncertain)?;
            if self.refuse == Some(stage) {
                return Err(StepError::Refused(()));
            }
            Ok(())
        }
        fn new() -> Self {
            Self {
                seen: Vec::new(),
                fail: None,
                wrong: false,
                outcome: EnterOutcome::Resumed,
                drop_count: Rc::new(Cell::new(0)),
                admitted: true,
                expire_after: None,
                refuse: None,
                cancel_at: None,
            }
        }
    }
    impl Backend for TestBackend {
        type Error = ();
        fn now(&self) -> u64 {
            if self.expire_after.is_some_and(|n| self.seen.len() >= n) {
                20
            } else {
                1
            }
        }
        fn cancel_requested(&mut self, _: u64) -> bool {
            self.cancel_at == Some(self.seen.len())
        }
        fn quiesce(&mut self, id: u8, intent: Intent) -> Result<Proof, StepError<()>> {
            self.forward(Stage::Quiesce(id))?;
            Ok(Proof {
                id,
                epoch: intent.epoch + u64::from(self.wrong),
                state: ParticipantState::Quiescent,
            })
        }
        fn prepare(&mut self, _: Intent) -> Result<(), StepError<()>> {
            self.forward(Stage::Prepare)
        }
        fn enter(&mut self, _: Intent) -> Result<EnterOutcome, StepError<()>> {
            self.forward(Stage::Enter)?;
            Ok(self.outcome)
        }
        fn cancel_prepare(&mut self, _: Intent) -> Result<(), ()> {
            self.step(Stage::Cancel)
        }
        fn restore(&mut self, _: Intent, _: EnterOutcome) -> Result<(), ()> {
            self.step(Stage::Restore)
        }
        fn resume(&mut self, id: u8, intent: Intent) -> Result<Proof, ()> {
            self.step(Stage::Resume(id))?;
            Ok(Proof {
                id,
                epoch: intent.epoch,
                state: ParticipantState::Running,
            })
        }
    }
    const INTENT: Intent = Intent {
        epoch: 1,
        deadline: 20,
    };

    fn plan() -> Plan {
        Plan::new(&[
            Participant {
                id: 0,
                quiesce_after: 0,
                resume_after: 1 << 1,
                supported: true,
            },
            Participant {
                id: 1,
                quiesce_after: 1 << 0,
                resume_after: 0,
                supported: true,
            },
        ])
        .unwrap()
    }
    #[test]
    fn drivers_stop_before_prepare_and_restore_finishes_before_any_dma_or_clients() {
        let mut c = Coordinator::new(TestBackend::new());
        assert_eq!(c.suspend(&plan(), INTENT, 19), Ok(Outcome::Resumed));
        assert_eq!(
            c.backend.seen,
            [
                Stage::Quiesce(0),
                Stage::Quiesce(1),
                Stage::Prepare,
                Stage::Enter,
                Stage::Restore,
                Stage::Resume(1),
                Stage::Resume(0)
            ]
        );
        assert_eq!(c.suspend(&plan(), INTENT, 19), Err(Error::Stale));
        drop(c.into_backend().ok().unwrap());
    }
    #[test]
    fn every_failed_phase_retains_backend_and_forbids_later_actions_or_retry() {
        let mut good = Coordinator::new(TestBackend::new());
        good.suspend(&plan(), INTENT, 19).unwrap();
        let expected = good.backend.seen.clone();
        for failed in 0..expected.len() {
            let mut b = TestBackend::new();
            b.fail = Some(failed);
            let dropped = b.drop_count.clone();
            let mut c = Coordinator::new(b);
            assert_eq!(c.suspend(&plan(), INTENT, 19), Err(Error::Backend(())));
            assert_eq!(c.backend.seen, expected[..=failed]);
            assert_eq!(
                c.suspend(&plan(), Intent { epoch: 2, ..INTENT }, 19),
                Err(Error::Busy)
            );
            assert!(c.into_backend().is_err());
            assert_eq!(dropped.get(), 0);
        }
        drop(good.into_backend().ok().unwrap());
    }
    #[test]
    fn unsupported_platform_or_any_unproved_owner_precedes_all_mutation() {
        let mut b = TestBackend::new();
        b.admitted = false;
        let mut c = Coordinator::new(b);
        assert_eq!(
            c.suspend(&plan(), INTENT, 19),
            Err(Error::Unsupported(Blocker::PlatformEntryWake))
        );
        let p = Plan::new(&[Participant {
            id: 5,
            supported: false,
            quiesce_after: 0,
            resume_after: 0,
        }])
        .unwrap();
        assert_eq!(c.suspend(&p, INTENT, 19), Err(Error::UnsupportedOwner(5)));
        assert!(c.backend.seen.is_empty());
        assert_eq!(c.state(), State::Running);
        drop(c.into_backend().ok().unwrap());
    }
    #[test]
    fn stale_proof_stops_before_the_next_owner_and_no_sleep_is_distinct() {
        let mut b = TestBackend::new();
        b.wrong = true;
        let mut c = Coordinator::new(b);
        assert_eq!(c.suspend(&plan(), INTENT, 19), Err(Error::Proof));
        assert_eq!(c.backend.seen.len(), 1);
        let mut b = TestBackend::new();
        b.outcome = EnterOutcome::NoSleep;
        let mut c = Coordinator::new(b);
        assert_eq!(c.suspend(&plan(), INTENT, 19), Ok(Outcome::NoSleepRestored));
        drop(c.into_backend().ok().unwrap());
    }
    #[test]
    fn refusal_reverses_only_completed_owners_in_resume_order() {
        use Stage::*;
        let cases: &[(Stage, &[Stage])] = &[
            (Quiesce(0), &[Quiesce(0)]),
            (Quiesce(1), &[Quiesce(0), Quiesce(1), Resume(0)]),
            (
                Prepare,
                &[
                    Quiesce(0),
                    Quiesce(1),
                    Prepare,
                    Cancel,
                    Resume(1),
                    Resume(0),
                ],
            ),
            (
                Enter,
                &[
                    Quiesce(0),
                    Quiesce(1),
                    Prepare,
                    Enter,
                    Cancel,
                    Resume(1),
                    Resume(0),
                ],
            ),
        ];
        for &(refused, expected) in cases {
            let mut backend = TestBackend::new();
            backend.refuse = Some(refused);
            let mut coordinator = Coordinator::new(backend);
            assert_eq!(
                coordinator.suspend(&plan(), INTENT, 19),
                Err(Error::Refused(()))
            );
            assert_eq!(coordinator.backend.seen, expected);
            assert_eq!(coordinator.state(), State::Running);
        }
    }

    #[test]
    fn cancelled_intent_stops_at_a_checkpoint_and_deadline_allows_fresh_recovery() {
        use Stage::*;
        let mut backend = TestBackend::new();
        backend.cancel_at = Some(1);
        let mut coordinator = Coordinator::new(backend);
        assert_eq!(
            coordinator.suspend(&plan(), INTENT, 19),
            Err(Error::Cancelled)
        );
        assert_eq!(coordinator.backend.seen, [Quiesce(0), Resume(0)]);
        assert_eq!(coordinator.state(), State::Running);

        let mut backend = TestBackend::new();
        backend.expire_after = Some(3);
        let mut coordinator = Coordinator::new(backend);
        assert_eq!(
            coordinator.suspend(&plan(), INTENT, 19),
            Err(Error::Deadline)
        );
        assert_eq!(
            coordinator.backend.seen,
            [
                Quiesce(0),
                Quiesce(1),
                Prepare,
                Cancel,
                Resume(1),
                Resume(0)
            ]
        );
        assert_eq!(coordinator.state(), State::Running);
    }

    #[test]
    fn uncertain_rollback_keeps_all_remaining_owners_quiesced() {
        use Stage::*;
        let mut backend = TestBackend::new();
        backend.refuse = Some(Enter);
        backend.fail = Some(4);
        let mut coordinator = Coordinator::new(backend);
        assert_eq!(
            coordinator.suspend(&plan(), INTENT, 19),
            Err(Error::Backend(()))
        );
        assert_eq!(
            coordinator.backend.seen,
            [Quiesce(0), Quiesce(1), Prepare, Enter, Cancel]
        );
        assert_eq!(
            coordinator.state(),
            State::Retained {
                epoch: INTENT.epoch,
                stage: Cancel
            }
        );
    }

    #[test]
    fn malformed_inventory_cannot_skip_missing_dependencies_or_cycle() {
        let p = Participant {
            id: 0,
            quiesce_after: 2,
            resume_after: 0,
            supported: true,
        };
        assert!(matches!(Plan::new(&[p]), Err(PlanError::Dependency)));
        assert!(matches!(Plan::new(&[p, p]), Err(PlanError::Duplicate)));
        assert!(matches!(
            Plan::new(&[
                p,
                Participant {
                    id: 1,
                    quiesce_after: 1,
                    ..p
                }
            ]),
            Err(PlanError::Cycle)
        ));
    }
    #[test]
    fn late_checked_reply_or_entry_does_not_grant_later_mutation_authority() {
        for count in [1, 2, 4] {
            let mut b = TestBackend::new();
            b.expire_after = Some(count);
            let mut c = Coordinator::new(b);
            assert_eq!(c.suspend(&plan(), INTENT, 19), Err(Error::Deadline));
            assert_eq!(c.backend.seen.len(), count);
            assert!(matches!(c.state(), State::Retained { .. }));
        }
    }
    #[test]
    fn running_drop_and_explicit_extraction_each_release_exactly_once() {
        let b = TestBackend::new();
        let dropped = b.drop_count.clone();
        drop(Coordinator::new(b));
        assert_eq!(dropped.get(), 1);
        let b = TestBackend::new();
        let dropped = b.drop_count.clone();
        drop(Coordinator::new(b).into_backend().ok().unwrap());
        assert_eq!(dropped.get(), 1);
    }
}
