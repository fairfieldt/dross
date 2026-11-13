//! The contract a location owner implements, and the dispatch every owner shares.
use crate::{
    wire::{Reply, Request},
    *,
};

/// What an owner supplies. Every call returns at once; a session's progress
/// shows in `status`. `now` is monotonic ns.
pub trait Backend {
    fn description(&self) -> Description;
    fn status(&self, now: u64) -> Status;
    /// Begin a session, starting the modem first if it is not up. A session
    /// already running is not restarted.
    fn start(&mut self, now: u64) -> Result<()>;
    /// End the session. The receiver stops; whether the modem stays up is the owner's.
    fn stop(&mut self, now: u64) -> Result<()>;
}

pub struct Controller<B: Backend> {
    backend: B,
}

impl<B: Backend> Controller<B> {
    pub fn new(backend: B) -> Self {
        Self { backend }
    }
    pub fn backend(&mut self) -> &mut B {
        &mut self.backend
    }
    pub fn handle(&mut self, request: Request, now: u64) -> Result<Reply> {
        match request {
            Request::Describe => Ok(Reply::Describe(self.backend.description())),
            Request::Status => Ok(Reply::Status(self.backend.status(now))),
            Request::Start => {
                if self.backend.description().readiness != Readiness::Ready {
                    return Err(Error::Unavailable);
                }
                if !matches!(self.backend.status(now).state, State::Starting | State::Searching | State::Fix) {
                    self.backend.start(now)?;
                }
                Ok(Reply::Status(self.backend.status(now)))
            }
            Request::Stop => {
                if self.backend.status(now).state != State::Off {
                    self.backend.stop(now)?;
                }
                Ok(Reply::Status(self.backend.status(now)))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;

    const S: u64 = 1_000_000_000;

    fn status(c: &mut Controller<Fake>, now: u64) -> Status {
        match c.handle(Request::Status, now).unwrap() {
            Reply::Status(s) => s,
            r => panic!("{r:?}"),
        }
    }

    #[test]
    fn a_session_starts_searches_fixes_and_stops() {
        let mut c = Controller::new(Fake::new(10 * S, Some(40 * S)));
        assert_eq!(status(&mut c, 0).state, State::Off);
        let Reply::Status(s) = c.handle(Request::Start, S).unwrap() else { panic!() };
        assert_eq!(s.state, State::Starting);
        let s = status(&mut c, 20 * S);
        assert_eq!((s.state, s.since_start_ms), (State::Searching, 19_000));
        assert!(s.in_view > 0 && s.heard > 0 && s.best_cn0 > 0);
        let s = status(&mut c, 50 * S);
        assert!(s.fix());
        assert_eq!(s.first_fix_ms, Some(40_000));
        let Reply::Status(s) = c.handle(Request::Stop, 51 * S).unwrap() else { panic!() };
        assert_eq!(s, Status::default());
    }

    #[test]
    fn start_while_running_does_not_restart_and_stop_while_off_is_fine() {
        let mut c = Controller::new(Fake::new(10 * S, None));
        c.handle(Request::Start, S).unwrap();
        c.handle(Request::Start, 15 * S).unwrap();
        assert_eq!(status(&mut c, 20 * S).since_start_ms, 19_000);
        assert_eq!(c.backend().starts, 1);
        c.handle(Request::Stop, 21 * S).unwrap();
        c.handle(Request::Stop, 22 * S).unwrap();
        assert_eq!(c.backend().stops, 1);
    }

    #[test]
    fn an_owner_without_a_modem_refuses_start() {
        let mut fake = Fake::new(S, None);
        fake.ready = false;
        let mut c = Controller::new(fake);
        assert_eq!(c.handle(Request::Start, S), Err(Error::Unavailable));
    }
}
