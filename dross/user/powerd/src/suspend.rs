// SPDX-License-Identifier: GPL-2.0-or-later
//! Suspend-to-idle on lid close: every participant (see `participant`) is
//! quiesced in order; the CPUs already sit in deep WFI while idle. Opening the
//! lid or pressing the power button resumes them in reverse order. A refusal
//! or a missed deadline aborts: the participants already quiesced are resumed.
use crate::participant::{Kind, Reply, Request, Status};
use crate::platform::Event;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Awake,
    Suspended,
}
/// What to do about a platform event, given the state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Suspend,
    Resume,
    /// Not a suspend matter; the ordinary policy applies (the button ends the session).
    Ordinary,
    /// Swallowed: the release after a resuming press, or a repeat.
    Ignore,
}
pub fn decide(state: State, event: Event) -> Decision {
    match (state, event) {
        (State::Awake, Event::Lid { closed: true }) => Decision::Suspend,
        (State::Suspended, Event::Lid { closed: false } | Event::PowerButton { pressed: true }) => Decision::Resume,
        (State::Suspended, _) => Decision::Ignore,
        (State::Awake, _) => Decision::Ordinary,
    }
}

pub trait Participants {
    fn count(&self) -> usize;
    fn now(&mut self) -> u64;
    /// Sends `request` to participant `index` and waits for its reply until the deadline.
    fn call(&mut self, index: usize, request: Request) -> Option<Reply>;
}
pub struct Coordinator {
    state: State,
    epoch: u64,
    /// Participants quiesced so far, in order.
    quiesced: usize,
}
impl Default for Coordinator {
    fn default() -> Self {
        Self::new()
    }
}
impl Coordinator {
    pub const fn new() -> Self {
        Self { state: State::Awake, epoch: 0, quiesced: 0 }
    }
    pub const fn state(&self) -> State {
        self.state
    }
    fn request(&mut self, p: &mut impl Participants, kind: Kind, budget_ns: u64) -> Request {
        Request { kind, epoch: self.epoch, deadline: p.now().saturating_add(budget_ns) }
    }
    /// Quiesces every participant; on the first failure, resumes those done and stays awake.
    pub fn suspend(&mut self, p: &mut impl Participants, budget_ns: u64) -> Result<(), usize> {
        if self.state != State::Awake {
            return Ok(());
        }
        self.epoch += 1;
        for index in 0..p.count() {
            let request = self.request(p, Kind::Quiesce, budget_ns);
            match p.call(index, request) {
                Some(Reply { status: Status::Done, .. }) => self.quiesced = index + 1,
                _ => {
                    self.resume_quiesced(p, budget_ns);
                    return Err(index);
                }
            }
        }
        self.state = State::Suspended;
        Ok(())
    }
    pub fn resume(&mut self, p: &mut impl Participants, budget_ns: u64) {
        if self.state == State::Suspended {
            self.resume_quiesced(p, budget_ns);
            self.state = State::Awake;
        }
    }
    fn resume_quiesced(&mut self, p: &mut impl Participants, budget_ns: u64) {
        for index in (0..self.quiesced).rev() {
            let request = self.request(p, Kind::Resume, budget_ns);
            let _ = p.call(index, request);
        }
        self.quiesced = 0;
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;
    struct Model {
        now: u64,
        refuse: Option<usize>,
        calls: Vec<(usize, Kind)>,
    }
    impl Participants for Model {
        fn count(&self) -> usize {
            3
        }
        fn now(&mut self) -> u64 {
            self.now += 1;
            self.now
        }
        fn call(&mut self, index: usize, r: Request) -> Option<Reply> {
            self.calls.push((index, r.kind));
            let status = if self.refuse == Some(index) && r.kind == Kind::Quiesce { Status::Refused } else { Status::Done };
            Some(Reply { status, epoch: r.epoch })
        }
    }
    fn model(refuse: Option<usize>) -> Model {
        Model { now: 0, refuse, calls: Vec::new() }
    }
    #[test]
    fn quiesce_in_order_resume_in_reverse() {
        let (mut m, mut c) = (model(None), Coordinator::new());
        assert_eq!(c.suspend(&mut m, 100), Ok(()));
        assert_eq!(c.state(), State::Suspended);
        c.resume(&mut m, 100);
        assert_eq!(c.state(), State::Awake);
        use Kind::*;
        assert_eq!(m.calls, [(0, Quiesce), (1, Quiesce), (2, Quiesce), (2, Resume), (1, Resume), (0, Resume)]);
    }
    #[test]
    fn a_refusal_resumes_those_already_quiesced() {
        let (mut m, mut c) = (model(Some(2)), Coordinator::new());
        assert_eq!(c.suspend(&mut m, 100), Err(2));
        assert_eq!(c.state(), State::Awake);
        use Kind::*;
        assert_eq!(m.calls, [(0, Quiesce), (1, Quiesce), (2, Quiesce), (1, Resume), (0, Resume)]);
    }
    #[test]
    fn lid_and_button_decisions() {
        use Event::*;
        assert_eq!(decide(State::Awake, Lid { closed: true }), Decision::Suspend);
        assert_eq!(decide(State::Awake, Lid { closed: false }), Decision::Ordinary);
        assert_eq!(decide(State::Awake, PowerButton { pressed: false }), Decision::Ordinary);
        assert_eq!(decide(State::Suspended, Lid { closed: false }), Decision::Resume);
        assert_eq!(decide(State::Suspended, PowerButton { pressed: true }), Decision::Resume);
        assert_eq!(decide(State::Suspended, PowerButton { pressed: false }), Decision::Ignore);
        assert_eq!(decide(State::Suspended, Lid { closed: true }), Decision::Ignore);
    }
}
