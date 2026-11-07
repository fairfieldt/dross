//! Private compositor lifecycle protocol. Application OSCR channels never
//! carry these packets; only the explicitly supplied supervisor capability does.

pub const REQUEST_BYTES: usize = 16;
pub const REPLY_BYTES: usize = 32;
pub const INVALID: i32 = -22;
pub const BUSY: i32 = -16;
pub const STALE: i32 = -116;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Operation {
    Pause = 1,
    Resume = 2,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum State {
    Running = 0,
    Paused = 1,
    Uncertain = 2,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub operation: Operation,
    pub sequence: u64,
}
impl Request {
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != REQUEST_BYTES || &bytes[..4] != b"DWP1" {
            return None;
        }
        let operation = match u32::from_le_bytes(bytes[4..8].try_into().ok()?) {
            1 => Operation::Pause,
            2 => Operation::Resume,
            _ => return None,
        };
        let sequence = u64::from_le_bytes(bytes[8..16].try_into().ok()?);
        if sequence == 0 {
            return None;
        }
        Some(Self {
            operation,
            sequence,
        })
    }
    pub fn encode(self) -> [u8; REQUEST_BYTES] {
        let mut bytes = [0; REQUEST_BYTES];
        bytes[..4].copy_from_slice(b"DWP1");
        bytes[4..8].copy_from_slice(&(self.operation as u32).to_le_bytes());
        bytes[8..16].copy_from_slice(&self.sequence.to_le_bytes());
        bytes
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reply {
    pub request: Request,
    pub status: i32,
    pub state: State,
    pub generation: u64,
}
impl Reply {
    pub fn encode(self) -> [u8; REPLY_BYTES] {
        let mut bytes = [0; REPLY_BYTES];
        bytes[..4].copy_from_slice(b"DWA1");
        bytes[4..8].copy_from_slice(&(self.request.operation as u32).to_le_bytes());
        bytes[8..16].copy_from_slice(&self.request.sequence.to_le_bytes());
        bytes[16..20].copy_from_slice(&self.status.to_le_bytes());
        bytes[20..24].copy_from_slice(&(self.state as u32).to_le_bytes());
        bytes[24..32].copy_from_slice(&self.generation.to_le_bytes());
        bytes
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != REPLY_BYTES || &bytes[..4] != b"DWA1" {
            return None;
        }
        let mut request = [0; REQUEST_BYTES];
        request[..4].copy_from_slice(b"DWP1");
        request[4..].copy_from_slice(&bytes[4..16]);
        let request = Request::decode(&request)?;
        let state = match u32::from_le_bytes(bytes[20..24].try_into().ok()?) {
            0 => State::Running,
            1 => State::Paused,
            2 => State::Uncertain,
            _ => return None,
        };
        Some(Self {
            request,
            state,
            status: i32::from_le_bytes(bytes[16..20].try_into().ok()?),
            generation: u64::from_le_bytes(bytes[24..32].try_into().ok()?),
        })
    }
}
#[derive(Clone, Copy, Debug)]
pub struct Failure {
    pub status: i32,
    pub state: State,
}
pub trait Lifecycle {
    /// Success requires completed renderer fences and acknowledged firmware
    /// restore. Failure must retain backing and report its actual safe state.
    fn pause(&mut self) -> Result<(), Failure>;
    /// Success requires a fresh output and a completed repaint of the retained
    /// scene. This is never a claim about platform S3 or eDP link recovery.
    fn resume(&mut self) -> Result<(), Failure>;
}
pub struct Machine {
    state: State,
    generation: u64,
    last: Option<Reply>,
}
impl Default for Machine {
    fn default() -> Self {
        Self::new()
    }
}
impl Machine {
    pub fn new() -> Self {
        Self {
            state: State::Running,
            generation: 1,
            last: None,
        }
    }
    pub fn state(&self) -> State {
        self.state
    }
    pub fn handle(&mut self, request: Request, backend: &mut impl Lifecycle) -> Reply {
        let reply = |status, state, generation| Reply {
            request,
            status,
            state,
            generation,
        };
        if request.sequence == 0 {
            return reply(INVALID, self.state, self.generation);
        }
        if let Some(last) = self.last {
            if request.sequence == last.request.sequence {
                return if request == last.request {
                    last
                } else {
                    reply(INVALID, self.state, self.generation)
                };
            }
            if request.sequence < last.request.sequence {
                return reply(STALE, self.state, self.generation);
            }
        }
        let result = match (request.operation, self.state) {
            (Operation::Pause, State::Paused) | (Operation::Resume, State::Running) => Ok(()),
            (Operation::Pause, _) => backend.pause().map(|()| self.state = State::Paused),
            (Operation::Resume, State::Uncertain) => Err(Failure {
                status: BUSY,
                state: self.state,
            }),
            (Operation::Resume, State::Paused) => backend.resume().map(|()| {
                self.state = State::Running;
                self.generation = self
                    .generation
                    .checked_add(1)
                    .expect("renderer generation overflow");
            }),
        };
        let status = match result {
            Ok(()) => 0,
            Err(failure) => {
                self.state = failure.state;
                failure.status
            }
        };
        let result = reply(status, self.state, self.generation);
        self.last = Some(result);
        result
    }
}
