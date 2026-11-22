//! Fixed ARM-SMCCC64 PAS calls, with explicit ownership across resumptions: GPU ZAP's PAS13 and the IPA
//! firmware's PAS15. Linux v6.12 qcom_scm.c / qcom_scm-smc.c. This module executes no instructions.
use crate::{Error, Region, Result};
pub const GPU_PAS: u64 = 13;
/// `ipa_main.c` IPA_PAS_ID: the GSI firmware TrustZone authenticates and starts for `qcom,gsi-loader = "self"`.
pub const IPA_PAS: u64 = 15;
const BACKOFF_NS: u64 = 30_000_000;
const BUSY_RETRIES: u32 = 20;
const INTERRUPT_RESUMES: u32 = 64;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Request {
    /// Fixed SDM845 OxygenOS11.1.2.2 INFO convention probe, verified against
    /// matching stock Image is_scm_armv8 (queries FAST SMC32 INFO availability).
    Probe64,
    Supported,
    InitImage {
        metadata_address: u64,
        metadata_bytes: u64,
    },
    /// MemSetup for one admitted region: `image_bytes` is the parsed footprint, never the reservation size.
    MemSetup {
        region: Region,
        image_bytes: u64,
    },
    AuthAndReset,
    Shutdown,
}
impl Request {
    /// The eight ARM-SMCCC64 registers for this request under `pas`. A PAS other than the two admitted ids is
    /// refused here: no caller-supplied remote processor selector reaches secure world.
    pub fn registers(self, pas: u64) -> Result<[u64; 8]> {
        if !matches!(pas, GPU_PAS | IPA_PAS) {
            return Err(Error::Unsupported);
        }
        if self == Self::Probe64 {
            return Ok([0xc2000601, 1, 0x82000601, 0, 0, 0, 0, 0]);
        }
        let (command, info, a1, a2) = match self {
            Self::Supported => (7, 1, 0, 0),
            Self::Probe64 => unreachable!(),
            Self::InitImage { metadata_address, metadata_bytes } => {
                if metadata_address == 0
                    || metadata_address & 4095 != 0
                    || metadata_bytes == 0
                    || metadata_bytes > 64 << 10
                    || metadata_address.checked_add(metadata_bytes).is_none()
                {
                    return Err(Error::Outside);
                }
                (1, 0x82, metadata_address, 0)
            }
            Self::MemSetup { region, image_bytes } => {
                if !matches!(region, Region::GPU_ZAP | Region::IPA_FW)
                    || image_bytes == 0
                    || image_bytes & 4095 != 0
                    || image_bytes > region.size
                    || region.base & 4095 != 0
                {
                    return Err(Error::Outside);
                }
                (2, 3, region.base, image_bytes)
            }
            Self::AuthAndReset => (5, 1, 0, 0),
            Self::Shutdown => (6, 1, 0, 0),
        };
        Ok([0x42000200 | command, info, pas, a1, a2, 0, 0, 0])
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
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    Returned { results: [u64; 3] },
    Rejected(i64),
    NeverIssuedDeadline,
}
pub struct Call {
    request: Request,
    pas: u64,
    original: [u64; 8],
    registers: [u64; 8],
    state: State,
    deadline: u64,
    busy: u32,
    interrupts: u32,
    issued: u32,
    last: Option<Response>,
}
impl Call {
    pub fn new(request: Request, pas: u64, now: u64, deadline: u64) -> Result<Self> {
        if deadline <= now {
            return Err(Error::Deadline);
        }
        let registers = request.registers(pas)?;
        Ok(Self {
            request,
            pas,
            original: registers,
            registers,
            state: State::Ready,
            deadline,
            busy: 0,
            interrupts: 0,
            issued: 0,
            last: None,
        })
    }
    pub fn request(&self) -> Request {
        self.request
    }
    pub fn pas(&self) -> u64 {
        self.pas
    }
    pub fn state(&self) -> State {
        self.state
    }
    pub fn last_response(&self) -> Option<Response> {
        self.last
    }
    /// At most one secure-call frame per invocation. A backend must serialize the
    /// entire Call lifetime, including interrupted and backoff states.
    pub fn next(&mut self, now: u64) -> Result<Option<[u64; 8]>> {
        if self.definitive() {
            return Err(Error::State);
        }
        if now >= self.deadline {
            if self.issued == 0 {
                self.state = State::NeverIssuedDeadline;
            } else if !self.definitive() {
                self.state = State::Quarantined;
            }
            return Err(if self.state == State::NeverIssuedDeadline { Error::Deadline } else { Error::Uncertain });
        }
        match self.state {
            State::Ready | State::Interrupted => {}
            State::BusyUntil(time) => {
                if now < time {
                    return Ok(None);
                }
                self.registers = self.original;
            }
            State::Quarantined => return Err(Error::Uncertain),
            _ => return Err(Error::State),
        }
        self.state = State::Issued;
        self.issued += 1;
        Ok(Some(self.registers))
    }
    pub fn returned(&mut self, response: Response, now: u64) -> Result<()> {
        if self.state != State::Issued {
            return Err(Error::State);
        }
        self.last = Some(response);
        match response.a0 as i64 {
            0 => self.state = State::Complete,
            1 => {
                self.interrupts += 1;
                if now >= self.deadline || self.interrupts > INTERRUPT_RESUMES {
                    self.state = State::Quarantined;
                    return Err(Error::Uncertain);
                }
                // Linux resumes with a0=1, original args and firmware's saved A6.
                self.registers = self.original;
                self.registers[0] = 1;
                self.registers[6] = response.a6;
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
    /// A completed transport call may still return a nonzero PAS result in a1.
    /// This is not proof that PAS firmware stopped or released its metadata.
    pub fn outcome(&self) -> Option<Outcome> {
        match self.state {
            State::Complete => self.last.map(|r| Outcome::Returned { results: [r.a1, r.a2, r.a3] }),
            State::Rejected(code) => Some(Outcome::Rejected(code)),
            State::NeverIssuedDeadline => Some(Outcome::NeverIssuedDeadline),
            _ => None,
        }
    }
    pub fn definitive(&self) -> bool {
        self.outcome().is_some()
    }
    pub fn never_issued(&self) -> bool {
        self.issued == 0
    }
}
