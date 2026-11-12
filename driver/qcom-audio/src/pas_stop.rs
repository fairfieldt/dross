// SPDX-License-Identifier: GPL-2.0-only
//! Fixed PAS1 convention/shutdown state. No SMC, power or stopped capability.
//! Original R11 command/transport audit: ADSP-SHUTDOWN.json and
//! results/oneplus-6/port-20261111/audio/adsp-stop-original-c-audit-final.json.
//! Native ownership must independently retain the real process/power/guard/lane.
pub const CALL_BUDGET_NS: u64 = 2_000_000_000;
const BACKOFF_NS: u64 = 30_000_000;
const BUSY_RETRIES: u32 = 20;
const INTERRUPT_RESUMES: u32 = 64;
const POLLS: u32 = 10_000_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Deadline,
    State,
    Uncertain,
    Unsupported,
    Transport(i64),
    Secure(u64),
}
pub type Result<T> = core::result::Result<T, Error>;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Request {
    Probe64,
    Shutdown,
}
impl Request {
    pub const fn registers(self) -> [u64; 8] {
        match self {
            Self::Probe64 => [0xc2000601, 1, 0x82000601, 0, 0, 0, 0, 0],
            Self::Shutdown => [0x42000206, 1, 1, 0, 0, 0, 0, 0],
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Response {
    pub a0: u64,
    pub a1: u64,
    pub a2: u64,
    pub a3: u64,
    pub a6: u64,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Ready,
    Issued,
    Interrupted,
    BusyUntil(u64),
    Complete,
    Rejected(i64),
    NeverIssuedDeadline,
    Quarantined,
}
pub struct Call {
    request: Request,
    frame: [u64; 8],
    state: State,
    deadline: u64,
    last_now: u64,
    issued: u32,
    busy: u32,
    interrupts: u32,
    polls: u32,
    response: Option<Response>,
}
impl Call {
    pub fn new(request: Request, now: u64, deadline: u64) -> Result<Self> {
        if now >= deadline {
            return Err(Error::Deadline);
        }
        Ok(Self {
            request,
            frame: request.registers(),
            state: State::Ready,
            deadline,
            last_now: now,
            issued: 0,
            busy: 0,
            interrupts: 0,
            polls: 0,
            response: None,
        })
    }
    pub fn request(&self) -> Request {
        self.request
    }
    pub fn state(&self) -> State {
        self.state
    }
    pub fn issued(&self) -> u32 {
        self.issued
    }
    pub fn deadline(&self) -> u64 {
        self.deadline
    }
    pub fn response(&self) -> Option<Response> {
        self.response
    }
    /// A definitive error releases only transport serialization; it never
    /// establishes stopped execution or authorizes a fresh lifecycle attempt.
    pub fn definitive(&self) -> bool {
        matches!(self.state, State::Complete | State::Rejected(_) | State::NeverIssuedDeadline)
    }
    pub fn next(&mut self, now: u64) -> Result<Option<[u64; 8]>> {
        if now < self.last_now {
            self.state = State::Quarantined;
            return Err(Error::Uncertain);
        }
        self.last_now = now;
        if self.definitive() {
            return Ok(None);
        }
        if self.state == State::Quarantined {
            return Err(Error::Uncertain);
        }
        if self.state == State::Issued {
            return Err(Error::State);
        }
        self.polls += 1;
        if now >= self.deadline || self.polls >= POLLS {
            self.state = if self.issued == 0 { State::NeverIssuedDeadline } else { State::Quarantined };
            return Err(if self.issued == 0 { Error::Deadline } else { Error::Uncertain });
        }
        if let State::BusyUntil(until) = self.state {
            if now < until {
                return Ok(None);
            }
            self.frame = self.request.registers();
        }
        self.state = State::Issued;
        self.issued += 1;
        Ok(Some(self.frame))
    }
    /// Caller must supply registers captured by its own actual issued SMC.
    /// This pure method is not a native proof/capability constructor.
    pub fn returned(&mut self, r: Response, now: u64) -> Result<()> {
        if self.state != State::Issued {
            return Err(Error::State);
        }
        self.response = Some(r);
        if now < self.last_now {
            self.state = State::Quarantined;
            return Err(Error::Uncertain);
        }
        self.last_now = now;
        match r.a0 as i64 {
            0 => self.state = State::Complete,
            1 => {
                self.interrupts += 1;
                if now >= self.deadline || self.interrupts > INTERRUPT_RESUMES {
                    self.state = State::Quarantined;
                    return Err(Error::Uncertain);
                }
                self.frame = self.request.registers();
                self.frame[0] = 1;
                self.frame[6] = r.a6;
                self.state = State::Interrupted;
            }
            -12 => {
                if now >= self.deadline || self.busy >= BUSY_RETRIES {
                    self.state = State::Rejected(-12);
                } else {
                    self.busy += 1;
                    self.state = State::BusyUntil(now.saturating_add(BACKOFF_NS));
                }
            }
            code @ (-5..=-1) => self.state = State::Rejected(code),
            _ => {
                self.state = State::Quarantined;
                return Err(Error::Uncertain);
            }
        }
        Ok(())
    }
    fn accepted(&self) -> Result<()> {
        if self.issued == 0 {
            return Err(Error::State);
        }
        match self.state {
            State::Complete => {
                let r = self.response.ok_or(Error::State)?;
                if r.a0 != 0 {
                    return Err(Error::Uncertain);
                }
                match self.request {
                    Request::Probe64 => {
                        if r.a1 == 1 {
                            Ok(())
                        } else {
                            Err(Error::Unsupported)
                        }
                    }
                    Request::Shutdown => {
                        if r.a1 == 0 {
                            Ok(())
                        } else {
                            Err(Error::Secure(r.a1))
                        }
                    }
                }
            }
            State::Rejected(code) => Err(Error::Transport(code)),
            State::NeverIssuedDeadline => Err(Error::Deadline),
            _ => Err(Error::Uncertain),
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase {
    Prepared,
    ProbeIssued,
    ProbeAccepted,
    ShutdownIssued,
    Stopped,
    Refused,
    Uncertain,
}
/// Protocol sequencing only. `Stopped` here is a CPU state, never an opaque
/// native session: only the kernel executor can corroborate actual instruction,
/// current process/power/deadline and guarded publication before constructing it.
pub struct Sequence {
    phase: Phase,
    deadline: u64,
}
impl Sequence {
    pub fn new(now: u64, deadline: u64) -> Result<Self> {
        if now >= deadline {
            return Err(Error::Deadline);
        }
        Ok(Self { phase: Phase::Prepared, deadline })
    }
    pub fn phase(&self) -> Phase {
        self.phase
    }
    pub fn begin(&mut self, now: u64) -> Result<Call> {
        if now >= self.deadline {
            self.phase = Phase::Uncertain;
            return Err(Error::Deadline);
        }
        let (request, next) = match self.phase {
            Phase::Prepared => (Request::Probe64, Phase::ProbeIssued),
            Phase::ProbeAccepted => (Request::Shutdown, Phase::ShutdownIssued),
            _ => return Err(Error::State),
        };
        let deadline = now.saturating_add(CALL_BUDGET_NS).min(self.deadline);
        let call = Call::new(request, now, deadline)?;
        self.phase = next;
        Ok(call)
    }
    pub fn complete(&mut self, call: &Call, now: u64) -> Result<()> {
        let expected = match self.phase {
            Phase::ProbeIssued => Request::Probe64,
            Phase::ShutdownIssued => Request::Shutdown,
            _ => return Err(Error::State),
        };
        if call.request() != expected {
            self.phase = Phase::Uncertain;
            return Err(Error::State);
        }
        if now >= self.deadline || now >= call.deadline() {
            self.phase = Phase::Uncertain;
            return Err(Error::Deadline);
        }
        if let Err(e) = call.accepted() {
            self.phase = if call.definitive() { Phase::Refused } else { Phase::Uncertain };
            return Err(e);
        }
        self.phase = if expected == Request::Probe64 { Phase::ProbeAccepted } else { Phase::Stopped };
        Ok(())
    }
    pub fn quarantine(&mut self) {
        self.phase = Phase::Uncertain;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn response(a0: i64, a1: u64, a6: u64) -> Response {
        Response { a0: a0 as u64, a1, a2: 0, a3: 0, a6 }
    }
    fn finish(c: &mut Call, a0: i64, a1: u64) {
        assert!(c.next(1).unwrap().is_some());
        c.returned(response(a0, a1, 0), 2).unwrap();
    }
    #[test]
    fn fixed_frames_have_no_pas_or_address_input() {
        assert_eq!(Request::Shutdown.registers(), [0x42000206, 1, 1, 0, 0, 0, 0, 0]);
        assert_eq!(Request::Probe64.registers(), [0xc2000601, 1, 0x82000601, 0, 0, 0, 0, 0]);
    }
    #[test]
    fn only_issued_probe_then_issued_shutdown_can_complete() {
        let mut s = Sequence::new(0, 10_000).unwrap();
        let mut p = s.begin(0).unwrap();
        assert!(s.begin(0).is_err());
        finish(&mut p, 0, 1);
        s.complete(&p, 3).unwrap();
        assert_eq!(s.phase(), Phase::ProbeAccepted);
        let c = s.begin(3).unwrap();
        assert!(s.complete(&c, 4).is_err());
        assert_ne!(s.phase(), Phase::Stopped);
        let mut s = Sequence::new(0, 10_000).unwrap();
        let mut p = s.begin(0).unwrap();
        finish(&mut p, 0, 1);
        s.complete(&p, 3).unwrap();
        let mut c = s.begin(3).unwrap();
        c.next(4).unwrap();
        c.returned(response(0, 0, 0), 5).unwrap();
        s.complete(&c, 6).unwrap();
        assert_eq!(s.phase(), Phase::Stopped);
        assert!(s.begin(7).is_err());
    }
    #[test]
    fn unavailable_probe_secure_error_and_transport_rejection_never_stop() {
        let mut s = Sequence::new(0, 10_000).unwrap();
        let mut p = s.begin(0).unwrap();
        finish(&mut p, 0, 0);
        assert_eq!(s.complete(&p, 3), Err(Error::Unsupported));
        assert_eq!(s.phase(), Phase::Refused);
        for (a0, a1, want) in [(0, 7, Error::Secure(7)), (-4, 0, Error::Transport(-4))] {
            let mut s = Sequence::new(0, 10_000).unwrap();
            let mut p = s.begin(0).unwrap();
            finish(&mut p, 0, 1);
            s.complete(&p, 3).unwrap();
            let mut c = s.begin(3).unwrap();
            c.next(4).unwrap();
            c.returned(response(a0, a1, 0), 5).unwrap();
            assert_eq!(s.complete(&c, 6), Err(want));
            assert_ne!(s.phase(), Phase::Stopped);
        }
    }
    #[test]
    fn unexpected_positive_is_not_legacy_wrapper_success() {
        let mut c = Call::new(Request::Shutdown, 0, 100).unwrap();
        c.next(1).unwrap();
        assert_eq!(c.returned(response(2, 0, 0), 2), Err(Error::Uncertain));
        assert!(!c.definitive());
        assert_eq!(c.state(), State::Quarantined);
    }
    #[test]
    fn continuation_keeps_fixed_arguments_and_firmware_a6() {
        let mut c = Call::new(Request::Shutdown, 0, 1000).unwrap();
        assert_eq!(c.next(1).unwrap().unwrap(), Request::Shutdown.registers());
        c.returned(response(1, 0, 0xfeed), 2).unwrap();
        assert_eq!(c.next(3).unwrap().unwrap(), [1, 1, 1, 0, 0, 0, 0xfeed, 0]);
        c.returned(response(0, 0, 0), 4).unwrap();
        assert!(c.definitive());
    }
    #[test]
    fn busy_backoff_reissues_only_original_frame_and_exhaustion_is_not_stop() {
        let mut c = Call::new(Request::Shutdown, 0, u64::MAX).unwrap();
        for i in 0..=BUSY_RETRIES {
            let now = 1 + u64::from(i) * BACKOFF_NS;
            assert_eq!(c.next(now).unwrap().unwrap(), Request::Shutdown.registers());
            c.returned(response(-12, 0, 0), now).unwrap();
            if i < BUSY_RETRIES {
                assert_eq!(c.next(now + 1).unwrap(), None);
            }
        }
        assert_eq!(c.state(), State::Rejected(-12));
        assert!(c.accepted().is_err());
    }
    #[test]
    fn never_issued_and_interrupted_deadlines_have_different_lane_custody() {
        let mut c = Call::new(Request::Shutdown, 0, 3).unwrap();
        assert_eq!(c.next(3), Err(Error::Deadline));
        assert!(c.definitive());
        assert_eq!(c.issued(), 0);
        let mut c = Call::new(Request::Shutdown, 0, 3).unwrap();
        c.next(1).unwrap();
        assert_eq!(c.returned(response(1, 0, 0), 3), Err(Error::Uncertain));
        assert!(!c.definitive());
    }
    #[test]
    fn late_return_remains_transport_definitive_but_cannot_stop_expired_session() {
        let mut s = Sequence::new(0, 10).unwrap();
        let mut p = s.begin(0).unwrap();
        p.next(1).unwrap();
        p.returned(response(0, 1, 0), 11).unwrap();
        assert!(p.definitive());
        assert_eq!(s.complete(&p, 11), Err(Error::Deadline));
        assert_ne!(s.phase(), Phase::Stopped);
    }
    #[test]
    fn call_deadline_is_clipped_and_lifecycle_is_not_renewed() {
        let mut s = Sequence::new(0, 3 * CALL_BUDGET_NS).unwrap();
        let p = s.begin(0).unwrap();
        assert_eq!(p.deadline, CALL_BUDGET_NS);
        let mut s = Sequence::new(0, 11).unwrap();
        let p = s.begin(10).unwrap();
        assert_eq!(p.deadline, 11);
    }
    #[test]
    fn per_call_expiry_refuses_even_inside_longer_lifecycle() {
        let mut s = Sequence::new(0, 6 * CALL_BUDGET_NS).unwrap();
        let mut p = s.begin(0).unwrap();
        p.next(1).unwrap();
        p.returned(response(0, 1, 0), CALL_BUDGET_NS + 1).unwrap();
        assert!(p.definitive());
        assert_eq!(s.complete(&p, CALL_BUDGET_NS + 1), Err(Error::Deadline));
        assert_eq!(s.phase(), Phase::Uncertain);
    }
    #[test]
    fn stopped_clock_backoff_has_finite_poll_bound_and_keeps_uncertainty() {
        let mut c = Call::new(Request::Shutdown, 0, CALL_BUDGET_NS).unwrap();
        c.next(0).unwrap();
        c.returned(response(-12, 0, 0), 0).unwrap();
        let mut bounded = false;
        for _ in 0..POLLS {
            match c.next(0) {
                Ok(None) => {}
                Err(Error::Uncertain) => {
                    bounded = true;
                    break;
                }
                _ => panic!("stopped clock reissued fixed call"),
            }
        }
        assert!(bounded);
        assert_eq!(c.issued(), 1);
        assert!(!c.definitive());
    }
    #[test]
    fn reversed_clock_wrong_sequence_and_interruption_limit_quarantine() {
        let mut c = Call::new(Request::Shutdown, 10, 1000).unwrap();
        assert_eq!(c.next(9), Err(Error::Uncertain));
        assert!(!c.definitive());
        let mut c = Call::new(Request::Shutdown, 0, 1000).unwrap();
        for i in 0..=INTERRUPT_RESUMES {
            c.next(u64::from(i) * 2).unwrap();
            let result = c.returned(response(1, 0, 1), u64::from(i) * 2 + 1);
            if i == INTERRUPT_RESUMES {
                assert_eq!(result, Err(Error::Uncertain));
            }
        }
        let mut s = Sequence::new(0, 100).unwrap();
        s.begin(0).unwrap();
        let mut wrong = Call::new(Request::Shutdown, 0, 100).unwrap();
        finish(&mut wrong, 0, 0);
        assert_eq!(s.complete(&wrong, 3), Err(Error::State));
        assert_eq!(s.phase(), Phase::Uncertain);
    }
}
