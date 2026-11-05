//! Private init-routed reset-HDA role; no public identity or sleep proof.
use deck_hdacheck::retained::wire::{
    Operation, Phase, RESTORE_PROOF, Reply, Request, State, Status,
};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    State,
    Sequence,
    Reply,
}
pub struct Session {
    epoch: u64,
    sequence: u64,
    pending: Option<Request>,
    cached: Option<Reply>,
    failed: bool,
}
impl Session {
    pub fn new(epoch: u64) -> Option<Self> {
        (epoch != 0).then_some(Self {
            epoch,
            sequence: 0,
            pending: None,
            cached: None,
            failed: false,
        })
    }
    pub fn fail(&mut self) {
        self.failed = true;
    }
    pub fn request(&mut self, operation: Operation) -> Result<Request, Error> {
        if self.failed || self.pending.is_some() {
            self.fail();
            return Err(Error::State);
        }
        let allowed = match operation {
            Operation::Seal => self.cached.is_none(),
            Operation::Restore => self
                .cached
                .is_some_and(|r| r.state == State::Sealed && r.phase == Phase::BeforeGpu),
            Operation::Query => self.cached.is_some(),
        };
        if !allowed {
            self.fail();
            return Err(Error::State);
        }
        self.sequence = self.sequence.checked_add(1).ok_or(Error::Sequence)?;
        let r = Request {
            operation,
            epoch: self.epoch,
            sequence: self.sequence,
            flags: if operation == Operation::Restore {
                RESTORE_PROOF
            } else {
                0
            },
        };
        self.pending = Some(r);
        Ok(r)
    }
    pub fn accept(&mut self, bytes: &[u8]) -> Result<(), Error> {
        let result = (|| {
            let request = self.pending.ok_or(Error::State)?;
            let reply = Reply::decode(bytes).ok_or(Error::Reply)?;
            if reply.operation != request.operation
                || reply.epoch != request.epoch
                || reply.sequence != request.sequence
                || reply.status != Status::Ok
                || reply.checked_ns == 0
            {
                return Err(Error::Reply);
            }
            let correct = match request.operation {
                Operation::Seal => {
                    reply.state == State::Sealed
                        && reply.phase == Phase::BeforeGpu
                        && reply.generation == 2
                }
                Operation::Restore => self.cached.is_some_and(|old| {
                    reply.state == State::ResetOwned
                        && reply.phase == Phase::NoWriteRestored
                        && reply.generation == old.generation + 1
                        && reply.checked_ns >= old.checked_ns
                }),
                Operation::Query => self.cached.is_some_and(|old| {
                    reply.state == old.state
                        && reply.phase == old.phase
                        && reply.generation == old.generation
                        && reply.checked_ns == old.checked_ns
                }),
            };
            if !correct {
                return Err(Error::Reply);
            }
            self.pending = None;
            self.cached = Some(reply);
            Ok(())
        })();
        if result.is_err() {
            self.fail();
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn good(request: Request) -> Reply {
        Reply {
            operation: request.operation,
            epoch: request.epoch,
            sequence: request.sequence,
            status: Status::Ok,
            state: State::Sealed,
            phase: Phase::BeforeGpu,
            generation: 2,
            checked_ns: 100,
        }
    }
    #[test]
    fn exact_seal_query_restore_queries_preserve_epoch_and_metadata() {
        let mut s = Session::new(123).unwrap();
        let a = s.request(Operation::Seal).unwrap();
        s.accept(&good(a).encode()).unwrap();
        let q = s.request(Operation::Query).unwrap();
        s.accept(&good(q).encode()).unwrap();
        let r = s.request(Operation::Restore).unwrap();
        assert_eq!(r.flags, RESTORE_PROOF);
        let reply = Reply {
            state: State::ResetOwned,
            phase: Phase::NoWriteRestored,
            generation: 3,
            checked_ns: 101,
            ..good(r)
        };
        s.accept(&reply.encode()).unwrap();
        let q = s.request(Operation::Query).unwrap();
        s.accept(
            &Reply {
                operation: q.operation,
                sequence: q.sequence,
                ..reply
            }
            .encode(),
        )
        .unwrap();
    }
    #[test]
    fn stale_wrong_state_epoch_sequence_and_uncached_query_never_progress() {
        for at in [0, 8, 16, 32, 36, 40, 56] {
            let mut s = Session::new(123).unwrap();
            let r = s.request(Operation::Seal).unwrap();
            let mut b = good(r).encode();
            b[at] ^= 0x40;
            assert!(s.accept(&b).is_err());
            assert!(s.request(Operation::Query).is_err());
        }
        let mut s = Session::new(1).unwrap();
        assert!(s.request(Operation::Restore).is_err());
        assert!(s.request(Operation::Seal).is_err());
    }
    #[test]
    fn cached_query_cannot_forge_fresh_reset_or_change_generation() {
        let mut s = Session::new(123).unwrap();
        let a = s.request(Operation::Seal).unwrap();
        s.accept(&good(a).encode()).unwrap();
        let q = s.request(Operation::Query).unwrap();
        assert!(
            s.accept(
                &Reply {
                    checked_ns: 101,
                    ..good(q)
                }
                .encode()
            )
            .is_err()
        );
    }
    #[test]
    fn timeout_or_eof_marks_session_failed_without_retry() {
        let mut s = Session::new(123).unwrap();
        s.request(Operation::Seal).unwrap();
        s.fail();
        assert!(s.request(Operation::Seal).is_err());
        assert!(s.request(Operation::Restore).is_err());
    }
}

/// Publication is a separate HDA liveness handoff after the observation dwell.
/// The native Held type is Infallible: every outcome keeps the coordinator and
/// private control endpoint alive until reset, rather than creating normal EOF.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PublicationStage {
    Observation,
    FinalQuery,
    Acknowledgement,
}
pub trait Publication {
    type Error;
    type Held;
    fn observation(&mut self, milliseconds: u64) -> Result<(), Self::Error>;
    fn final_query(&mut self) -> Result<(), Self::Error>;
    fn acknowledge(&mut self) -> Result<(), Self::Error>;
    fn retain(&mut self, result: Result<(), (PublicationStage, Self::Error)>) -> Self::Held;
}
pub fn finalize<P: Publication>(backend: &mut P) -> P::Held {
    let result = (|| {
        backend
            .observation(5000)
            .map_err(|e| (PublicationStage::Observation, e))?;
        backend
            .final_query()
            .map_err(|e| (PublicationStage::FinalQuery, e))?;
        backend
            .acknowledge()
            .map_err(|e| (PublicationStage::Acknowledgement, e))?;
        Ok(())
    })();
    backend.retain(result)
}
#[cfg(test)]
mod publication_tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Event {
        Observe5000,
        FinalQuery,
        Ack,
        Retain,
    }
    struct Fake {
        seen: Vec<Event>,
        fail: Option<PublicationStage>,
        published: bool,
        control_open: bool,
    }
    struct Held {
        published: bool,
        control_open: bool,
        failure: Option<PublicationStage>,
    }
    impl Fake {
        fn new(fail: Option<PublicationStage>) -> Self {
            Self {
                seen: Vec::new(),
                fail,
                published: false,
                control_open: true,
            }
        }
        fn step(&mut self, event: Event, stage: PublicationStage) -> Result<(), ()> {
            self.seen.push(event);
            if self.fail == Some(stage) {
                Err(())
            } else {
                Ok(())
            }
        }
    }
    impl Publication for Fake {
        type Error = ();
        type Held = Held;
        fn observation(&mut self, ms: u64) -> Result<(), ()> {
            assert_eq!(ms, 5000);
            self.step(Event::Observe5000, PublicationStage::Observation)
        }
        fn final_query(&mut self) -> Result<(), ()> {
            assert_eq!(self.seen.last(), Some(&Event::Observe5000));
            self.step(Event::FinalQuery, PublicationStage::FinalQuery)
        }
        fn acknowledge(&mut self) -> Result<(), ()> {
            assert_eq!(self.seen.last(), Some(&Event::FinalQuery));
            self.step(Event::Ack, PublicationStage::Acknowledgement)?;
            self.published = true;
            Ok(())
        }
        fn retain(&mut self, result: Result<(), (PublicationStage, ())>) -> Held {
            self.seen.push(Event::Retain);
            assert!(self.control_open);
            Held {
                published: self.published,
                control_open: self.control_open,
                failure: result.err().map(|(at, _)| at),
            }
        }
    }
    #[test]
    fn failed_final_query_after_observation_sends_no_ack_and_retains_control() {
        let mut f = Fake::new(Some(PublicationStage::FinalQuery));
        let held = finalize(&mut f);
        assert_eq!(
            f.seen,
            [Event::Observe5000, Event::FinalQuery, Event::Retain]
        );
        assert!(!held.published);
        assert!(held.control_open);
        assert_eq!(held.failure, Some(PublicationStage::FinalQuery));
    }
    #[test]
    fn successful_publication_keeps_control_alive_instead_of_normal_eof() {
        let mut f = Fake::new(None);
        let held = finalize(&mut f);
        assert_eq!(
            f.seen,
            [
                Event::Observe5000,
                Event::FinalQuery,
                Event::Ack,
                Event::Retain
            ]
        );
        assert!(held.published);
        assert!(held.control_open);
        assert_eq!(held.failure, None);
    }
    #[test]
    fn observation_error_retains_without_query_or_ack() {
        let mut f = Fake::new(Some(PublicationStage::Observation));
        let held = finalize(&mut f);
        assert_eq!(f.seen, [Event::Observe5000, Event::Retain]);
        assert!(!held.published);
        assert!(held.control_open);
        assert_eq!(held.failure, Some(PublicationStage::Observation));
    }
    #[test]
    fn publication_failure_retains_all_control_after_checked_query() {
        let mut f = Fake::new(Some(PublicationStage::Acknowledgement));
        let held = finalize(&mut f);
        assert_eq!(
            f.seen,
            [
                Event::Observe5000,
                Event::FinalQuery,
                Event::Ack,
                Event::Retain
            ]
        );
        assert!(!held.published);
        assert!(held.control_open);
        assert_eq!(held.failure, Some(PublicationStage::Acknowledgement));
    }
}
