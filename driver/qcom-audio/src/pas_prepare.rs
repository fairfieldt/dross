// SPDX-License-Identifier: GPL-2.0-only
//! Fixed cold PAS1 convention/init-image/memory-setup state. No SMC, power or initialized capability.
//! Original R11 cold command/transport audit: ADSP-SHUTDOWN.json pins and
//! results/oneplus-6/port-20261111/audio/adsp-start-sequence-oracle-2.json.
//! Native ownership must independently retain the real process/power/guard/lane.
pub const CALL_BUDGET_NS: u64 = 2_000_000_000;
const BACKOFF_NS: u64 = 30_000_000;
const BUSY_RETRIES: u32 = 20;
const INTERRUPT_RESUMES: u32 = 64;
/// AuthAndReset hashes the whole 26 MiB image in TZ. Each non-secure IRQ that
/// arrives meanwhile (a 10 ms scheduler slice alone gives ~100 per second)
/// returns QCOM_SCM_INTERRUPTED; Linux resumes without a count limit. The call
/// stays bounded by CALL_BUDGET_NS, so a 64 cap would only refuse a slow but
/// healthy authentication and leave TZ mid-operation.
const AUTH_INTERRUPT_RESUMES: u32 = 4096;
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
    InitImage { metadata_address: u64 },
    MemSetup,
    AuthAndReset,
}
impl Request {
    pub fn registers(self) -> Result<[u64; 8]> {
        match self {
            Self::Probe64 => Ok([0xc2000601, 1, 0x82000601, 0, 0, 0, 0, 0]),
            Self::InitImage { metadata_address } => {
                if metadata_address == 0
                    || metadata_address & 4095 != 0
                    || metadata_address.checked_add(8192).is_none_or(|end| end > (1 << 48))
                {
                    return Err(Error::State);
                }
                Ok([0x42000201, 0x82, 1, metadata_address, 0, 0, 0, 0])
            }
            Self::MemSetup => Ok([0x42000202, 3, 1, 0x8c500000, 0x1a00000, 0, 0, 0]),
            Self::AuthAndReset => Ok([0x42000205, 1, 1, 0, 0, 0, 0, 0]),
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
            frame: request.registers()?,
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
    /// establishes initialized secure state or authorizes a fresh lifecycle attempt.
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
            self.frame = self.request.registers()?;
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
                let limit = if self.request == Request::AuthAndReset { AUTH_INTERRUPT_RESUMES } else { INTERRUPT_RESUMES };
                if now >= self.deadline || self.interrupts > limit {
                    self.state = State::Quarantined;
                    return Err(Error::Uncertain);
                }
                self.frame = self.request.registers()?;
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
                    Request::InitImage { .. } | Request::MemSetup | Request::AuthAndReset => {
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
    InitIssued,
    InitAccepted,
    MemSetupIssued,
    Initialized,
    Refused,
    Uncertain,
}
/// Protocol sequencing only. `Initialized` here is a CPU state, never an opaque
/// native session: only the kernel executor can corroborate actual instruction,
/// current process/power/deadline and guarded publication before constructing it. Initialized is not a stopped/reset/execution or DRAM-write proof.
pub struct Sequence {
    phase: Phase,
    deadline: u64,
    metadata_address: u64,
}
impl Sequence {
    pub fn new(now: u64, deadline: u64, metadata_address: u64) -> Result<Self> {
        if now >= deadline {
            return Err(Error::Deadline);
        }
        Request::InitImage { metadata_address }.registers()?;
        Ok(Self { phase: Phase::Prepared, deadline, metadata_address })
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
            Phase::ProbeAccepted => (Request::InitImage { metadata_address: self.metadata_address }, Phase::InitIssued),
            Phase::InitAccepted => (Request::MemSetup, Phase::MemSetupIssued),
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
            Phase::InitIssued => Request::InitImage { metadata_address: self.metadata_address },
            Phase::MemSetupIssued => Request::MemSetup,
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
        self.phase = match expected {
            Request::Probe64 => Phase::ProbeAccepted,
            Request::InitImage { .. } => Phase::InitAccepted,
            Request::MemSetup => Phase::Initialized,
            // Cold PREPARE never issues authentication. The separately scoped
            // Start owner must retain its real Initialized/LOAD/SMEM receipts.
            Request::AuthAndReset => return Err(Error::State),
        };
        Ok(())
    }
    pub fn quarantine(&mut self) {
        self.phase = Phase::Uncertain;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn r(a0: i64, a1: u64, a6: u64) -> Response {
        Response { a0: a0 as u64, a1, a2: 0, a3: 0, a6 }
    }
    fn done(s: &mut Sequence, t: u64, a1: u64) -> Result<()> {
        let mut c = s.begin(t)?;
        assert!(c.next(t)?.is_some());
        c.returned(r(0, a1, 0), t + 1)?;
        s.complete(&c, t + 2)
    }
    #[test]
    fn actual_fixed_frames_and_three_step_order() {
        let mut s = Sequence::new(0, 12_000_000_000, 0x90000000).unwrap();
        done(&mut s, 1, 1).unwrap();
        assert_eq!(s.phase(), Phase::ProbeAccepted);
        let mut c = s.begin(4).unwrap();
        assert_eq!(c.next(4).unwrap().unwrap(), [0x42000201, 0x82, 1, 0x90000000, 0, 0, 0, 0]);
        c.returned(r(0, 0, 0), 5).unwrap();
        s.complete(&c, 6).unwrap();
        assert_eq!(s.phase(), Phase::InitAccepted);
        let mut c = s.begin(7).unwrap();
        assert_eq!(c.next(7).unwrap().unwrap(), [0x42000202, 3, 1, 0x8c500000, 0x1a00000, 0, 0, 0]);
        c.returned(r(0, 0, 0), 8).unwrap();
        s.complete(&c, 9).unwrap();
        assert_eq!(s.phase(), Phase::Initialized);
        assert!(s.begin(10).is_err());
    }
    #[test]
    fn metadata_address_and_original_deadline_refuse() {
        for pa in [0, 1, 4097, u64::MAX, 1 << 48] {
            assert!(Sequence::new(0, 12_000_000_000, pa).is_err());
        }
        assert!(Sequence::new(1, 1, 4096).is_err());
    }
    #[test]
    fn each_secure_error_refuses_without_initialization() {
        for stage in [1, 2] {
            let mut s = Sequence::new(0, 12_000_000_000, 4096).unwrap();
            done(&mut s, 1, 1).unwrap();
            if stage == 2 {
                done(&mut s, 4, 0).unwrap();
            }
            assert_eq!(done(&mut s, 7, 7), Err(Error::Secure(7)));
            assert_eq!(s.phase(), Phase::Refused);
        }
    }
    #[test]
    fn unavailable_probe_never_initializes() {
        let mut s = Sequence::new(0, 12_000_000_000, 4096).unwrap();
        assert_eq!(done(&mut s, 1, 0), Err(Error::Unsupported));
    }
    #[test]
    fn continuation_preserves_exact_original_and_a6() {
        let mut c = Call::new(Request::InitImage { metadata_address: 4096 }, 0, 100).unwrap();
        c.next(1).unwrap();
        c.returned(r(1, 0, 0xfeed), 2).unwrap();
        assert_eq!(c.next(3).unwrap().unwrap(), [1, 0x82, 1, 4096, 0, 0, 0xfeed, 0]);
        c.returned(r(0, 0, 0), 4).unwrap();
        assert!(c.accepted().is_ok());
    }
    #[test]
    fn auth_resumes_every_interrupt_until_its_deadline() {
        let mut c = Call::new(Request::AuthAndReset, 0, 2_000_000_000).unwrap();
        let mut t = 1;
        assert_eq!(c.next(t).unwrap().unwrap(), [0x42000205, 1, 1, 0, 0, 0, 0, 0]);
        for n in 0..300u64 {
            t += 1_000_000;
            c.returned(r(1, 0, n), t).unwrap();
            assert_eq!(c.next(t).unwrap().unwrap(), [1, 1, 1, 0, 0, 0, n, 0]);
        }
        c.returned(r(0, 0, 0), t + 1).unwrap();
        assert!(c.accepted().is_ok());
        // The time bound still holds: an interruption at the deadline quarantines.
        let mut c = Call::new(Request::AuthAndReset, 0, 100).unwrap();
        c.next(1).unwrap();
        assert_eq!(c.returned(r(1, 0, 7), 100), Err(Error::Uncertain));
        assert!(!c.definitive());
        // Other requests keep the original 64 cap.
        let mut c = Call::new(Request::MemSetup, 0, u64::MAX).unwrap();
        c.next(1).unwrap();
        for n in 0..64u64 {
            c.returned(r(1, 0, n), 2 + n).unwrap();
            c.next(2 + n).unwrap();
        }
        assert_eq!(c.returned(r(1, 0, 0), 100), Err(Error::Uncertain));
    }
    #[test]
    fn unknown_positive_is_not_wrapper_success() {
        let mut c = Call::new(Request::MemSetup, 0, 100).unwrap();
        c.next(1).unwrap();
        assert_eq!(c.returned(r(2, 0, 0), 2), Err(Error::Uncertain));
        assert!(!c.definitive());
    }
    #[test]
    fn late_result_does_not_extend_lifecycle() {
        let mut s = Sequence::new(0, 100, 4096).unwrap();
        let mut c = s.begin(1).unwrap();
        c.next(2).unwrap();
        c.returned(r(0, 1, 0), 100).unwrap();
        assert_eq!(s.complete(&c, 100), Err(Error::Deadline));
        assert_eq!(s.phase(), Phase::Uncertain);
    }
}
