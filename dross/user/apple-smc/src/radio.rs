// SPDX-License-Identifier: GPL-2.0-or-later
//! Fixed J413 Wi-Fi/Bluetooth group rail, through the existing sole SMC owner.
//! GPIO commands/framing: Aurora fc0a069587a6588426d9d9a87b6ad45389ef629d,
//! drivers/gpio/gpio-macsmc.c, drivers/mfd/macsmc.c and include/linux/mfd/macsmc.h.
//! Queries use RW_KEY and write a fixed selector into SRAM. They are not raw
//! READ_KEY operations. No operation accepts a pin, key, level, reset or pulse.
//! EnsureOn requires the trusted group sequencer to hold actual AP166 PERST;
//! this service neither receives nor manufactures that platform proof.
//! EnsureOff drives the rail low (gpio-macsmc's set with value 0); the
//! sequencer asserts PERST and stops the link first.
use dross_abi::rights;
use dross_rt::{Error, Handle, sys};

pub const CHIP: u64 = 0x8112;
pub const BOARD: &str = "apple,j413";
pub const PROFILE: &str = "j413-gp0d-v1";
pub const REQUEST_BYTES: usize = 32;
pub const REPLY_BYTES: usize = 48;
pub const MAX_DEADLINE_NS: u64 = 2_000_000_000;
const KEY: u32 = u32::from_be_bytes(*b"gP0d"); // Decimal GPIO13, not hexadecimal13.
const UNCERTAIN: u32 = 1;

pub fn profile_matches(chip: Option<u64>, board: Option<&str>, profile: Option<&str>) -> bool {
    chip == Some(CHIP) && board == Some(BOARD) && profile == Some(PROFILE)
}

#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    ReadState = 0,
    EnsureOn = 1,
    EnsureOff = 2,
}
impl Operation {
    const fn writes(self) -> bool {
        matches!(self, Self::EnsureOn | Self::EnsureOff)
    }
    /// The output latch this operation leaves.
    const fn wanted(self) -> u32 {
        match self {
            Self::EnsureOff => 0,
            _ => 1,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub operation: Operation,
    pub id: u64,
    pub deadline: u64,
}
impl Request {
    pub fn encode(self) -> Option<[u8; REQUEST_BYTES]> {
        if self.id == 0 || self.deadline == u64::MAX {
            return None;
        }
        let mut bytes = [0; REQUEST_BYTES];
        bytes[..4].copy_from_slice(b"RGQ1");
        bytes[4..6].copy_from_slice(&(self.operation as u16).to_le_bytes());
        bytes[8..16].copy_from_slice(&self.id.to_le_bytes());
        bytes[16..24].copy_from_slice(&self.deadline.to_le_bytes());
        Some(bytes)
    }
    pub fn decode(bytes: &[u8], handles: usize, now: u64) -> Option<Self> {
        if bytes.len() != REQUEST_BYTES
            || handles != 0
            || bytes[..4] != *b"RGQ1"
            || bytes[6..8] != [0; 2]
            || bytes[24..] != [0; 8]
        {
            return None;
        }
        let operation = match u16::from_le_bytes(bytes[4..6].try_into().ok()?) {
            0 => Operation::ReadState,
            1 => Operation::EnsureOn,
            2 => Operation::EnsureOff,
            _ => return None,
        };
        let request = Self {
            operation,
            id: u64::from_le_bytes(bytes[8..16].try_into().ok()?),
            deadline: u64::from_le_bytes(bytes[16..24].try_into().ok()?),
        };
        (request.id != 0 && valid_deadline(now, request.deadline)).then_some(request)
    }
}
fn valid_deadline(now: u64, deadline: u64) -> bool {
    deadline > now && deadline != u64::MAX && deadline - now <= MAX_DEADLINE_NS
}

/// Raw query results and their conservative capture window, not analog rail
/// voltage, radio readiness, reset assertion or a hardware-quiescence proof.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Observation {
    pub raw_mode: u32,
    pub raw_level: u32,
    pub started_ns: u64,
    pub finished_ns: u64,
}
impl Observation {
    pub const fn output(self) -> bool {
        self.raw_mode & 1 != 0
    }
    pub const fn high(self) -> bool {
        self.raw_level == 1
    }
    fn valid(self) -> bool {
        // Only the source-defined mode/value bits and canonical Boolean level
        // are admitted. Other PMU layouts are unavailable, never guessed.
        self.raw_mode & !3 == 0 && self.raw_level <= 1 && self.started_ns <= self.finished_ns
    }
}
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Ok = 0,
    UnavailableMetadata = -1,
    NotOutput = -2,
    Hardware = -3,
    TimedOut = -4,
    Poisoned = -5,
    Busy = -6,
    Malformed = -7,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reply {
    pub status: Status,
    pub observation: Option<Observation>,
    pub uncertain: bool,
}
impl Reply {
    fn error(status: Status, uncertain: bool) -> Self {
        Self {
            status,
            observation: None,
            uncertain,
        }
    }
    pub fn encode(self, request: Request) -> [u8; REPLY_BYTES] {
        let mut bytes = [0; REPLY_BYTES];
        bytes[..4].copy_from_slice(b"RGP1");
        bytes[4..6].copy_from_slice(&(request.operation as u16).to_le_bytes());
        bytes[8..16].copy_from_slice(&request.id.to_le_bytes());
        bytes[16..20].copy_from_slice(&(self.status as i32).to_le_bytes());
        bytes[20..24].copy_from_slice(&(if self.uncertain { UNCERTAIN } else { 0 }).to_le_bytes());
        if let Some(observation) = self.observation {
            bytes[24..32].copy_from_slice(&observation.started_ns.to_le_bytes());
            bytes[32..40].copy_from_slice(&observation.finished_ns.to_le_bytes());
            bytes[40..44].copy_from_slice(&observation.raw_mode.to_le_bytes());
            bytes[44..48].copy_from_slice(&observation.raw_level.to_le_bytes());
        }
        bytes
    }
    pub fn decode(bytes: &[u8], handles: usize, request: Request, now: u64) -> Option<Self> {
        if bytes.len() != REPLY_BYTES
            || handles != 0
            || bytes[..4] != *b"RGP1"
            || bytes[4..6] != (request.operation as u16).to_le_bytes()
            || bytes[6..8] != [0; 2]
            || bytes[8..16] != request.id.to_le_bytes()
            || now >= request.deadline
        {
            return None;
        }
        let status = match i32::from_le_bytes(bytes[16..20].try_into().ok()?) {
            0 => Status::Ok,
            -1 => Status::UnavailableMetadata,
            -2 => Status::NotOutput,
            -3 => Status::Hardware,
            -4 => Status::TimedOut,
            -5 => Status::Poisoned,
            -6 => Status::Busy,
            -7 => Status::Malformed,
            _ => return None,
        };
        let flags = u32::from_le_bytes(bytes[20..24].try_into().ok()?);
        if flags & !UNCERTAIN != 0 {
            return None;
        }
        let observation = if status == Status::Ok {
            let observation = Observation {
                started_ns: u64::from_le_bytes(bytes[24..32].try_into().ok()?),
                finished_ns: u64::from_le_bytes(bytes[32..40].try_into().ok()?),
                raw_mode: u32::from_le_bytes(bytes[40..44].try_into().ok()?),
                raw_level: u32::from_le_bytes(bytes[44..48].try_into().ok()?),
            };
            if flags != 0
                || !observation.valid()
                || observation.finished_ns > now
                || (request.operation.writes()
                    && (!observation.output() || observation.raw_level != request.operation.wanted()))
            {
                return None;
            }
            Some(observation)
        } else {
            if bytes[24..] != [0; 24] {
                return None;
            }
            None
        };
        Some(Self {
            status,
            observation,
            uncertain: flags & UNCERTAIN != 0,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Firmware(u8),
    Correlation,
    Length,
    Metadata,
    InvalidValue,
    Clock,
    Deadline,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Metadata,
    QueryMode,
    QueryInput,
    QueryOutput,
    WriteHigh,
    WriteLow,
}
/// Fixed native transaction projection. Every command uses the one gP0d key;
/// the caller cannot supply a raw key, selector, payload or length.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Command(Action);
impl Command {
    pub const fn action(self) -> Action {
        self.0
    }
    pub const fn payload(self) -> Option<[u8; 4]> {
        let value = match self.0 {
            Action::Metadata => return None,
            Action::QueryMode => 3u32 << 24,
            Action::QueryInput => 2u32 << 24,
            Action::QueryOutput => 1u32 << 24,
            Action::WriteHigh => (1u32 << 24) | 1,
            Action::WriteLow => 1u32 << 24,
        };
        Some(value.to_le_bytes())
    }
    pub const fn message(self, id: u8) -> Option<u64> {
        if id >= 16 {
            return None;
        }
        let (operation, size, write_size) = match self.0 {
            Action::Metadata => (0x13u64, 0, 0),
            Action::WriteHigh | Action::WriteLow => (0x11, 4, 0),
            _ => (0x20, 4, 4),
        };
        Some(
            ((KEY as u64) << 32)
                | (write_size << 24)
                | (size << 16)
                | ((id as u64) << 12)
                | operation,
        )
    }
    pub fn decode(
        self,
        id: u8,
        message: u64,
        metadata: Option<[u8; 6]>,
    ) -> Result<Completion, Fault> {
        if id >= 16 || (message >> 12) & 15 != id as u64 {
            return Err(Fault::Correlation);
        }
        if message & 255 != 0 {
            return Err(Fault::Firmware(message as u8));
        }
        match self.0 {
            Action::Metadata => metadata.map(Completion::Metadata).ok_or(Fault::Metadata),
            Action::WriteHigh | Action::WriteLow => {
                // The write completion is status, not an inline byte count.
                if metadata.is_some() {
                    return Err(Fault::Metadata);
                }
                Ok(Completion::Written)
            }
            _ => {
                if metadata.is_some() || (message >> 16) & 255 != 4 {
                    return Err(Fault::Length);
                }
                Ok(Completion::Value((message >> 32) as u32))
            }
        }
    }
}
impl Action {
    pub const fn command(self) -> Command {
        Command(self)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Completion {
    Metadata([u8; 6]),
    Value(u32),
    Written,
}
pub trait Source {
    fn now(&mut self) -> u64;
    /// Native owner serializes the actual mailbox and captures the metadata
    /// before any other SMC command. Timeout/correlation loss parks that owner.
    fn transaction(&mut self, command: Command, deadline: u64) -> Result<Completion, Fault>;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Metadata,
    Mode,
    Level,
    Write,
    VerifyMode,
    VerifyLevel,
}
struct Pending {
    request: Request,
    started: u64,
    last: u64,
    phase: Phase,
    mode: u32,
    possible_write: bool,
}
pub struct Engine {
    pending: Option<Pending>,
    last_id: u64,
    poisoned: bool,
    uncertain: bool,
}
pub struct Step {
    pub transaction: bool,
    pub reply: Option<(Request, Reply)>,
}
impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}
impl Engine {
    pub const fn new() -> Self {
        Self {
            pending: None,
            last_id: 0,
            poisoned: false,
            uncertain: false,
        }
    }
    pub const fn pending(&self) -> bool {
        self.pending.is_some()
    }
    pub const fn poisoned(&self) -> bool {
        self.poisoned
    }
    pub fn begin(&mut self, request: Request, now: u64) -> Result<(), Reply> {
        if self.pending() {
            return Err(Reply::error(Status::Busy, self.uncertain));
        }
        if request.id == 0 || request.id <= self.last_id {
            return Err(Reply::error(Status::Malformed, self.uncertain));
        }
        self.last_id = request.id;
        if self.poisoned {
            return Err(Reply::error(Status::Poisoned, self.uncertain));
        }
        if !valid_deadline(now, request.deadline) {
            return Err(Reply::error(Status::TimedOut, false));
        }
        self.pending = Some(Pending {
            request,
            started: now,
            last: now,
            phase: Phase::Metadata,
            mode: 0,
            possible_write: false,
        });
        Ok(())
    }
    fn failed(&mut self, pending: Pending, fault: Fault, transaction: bool) -> Step {
        self.poisoned = true;
        self.uncertain |=
            pending.possible_write || matches!(fault, Fault::Correlation | Fault::Clock);
        let status = match fault {
            Fault::Metadata => Status::UnavailableMetadata,
            Fault::Firmware(_) if pending.phase == Phase::Metadata => Status::UnavailableMetadata,
            Fault::Deadline => Status::TimedOut,
            _ => Status::Hardware,
        };
        Step {
            transaction,
            reply: Some((pending.request, Reply::error(status, self.uncertain))),
        }
    }
    /// Exactly one native transaction at most. An accepted operation remains
    /// owner-held even if its private reply peer goes away.
    pub fn step(&mut self, source: &mut impl Source) -> Step {
        let Some(mut pending) = self.pending.take() else {
            return Step {
                transaction: false,
                reply: None,
            };
        };
        let now = source.now();
        if now < pending.last {
            return self.failed(pending, Fault::Clock, false);
        }
        if now >= pending.request.deadline {
            return self.failed(pending, Fault::Deadline, false);
        }
        let action = match pending.phase {
            Phase::Metadata => Action::Metadata,
            Phase::Mode | Phase::VerifyMode => Action::QueryMode,
            Phase::Level if pending.mode & 1 == 0 => Action::QueryInput,
            Phase::Level | Phase::VerifyLevel => Action::QueryOutput,
            Phase::Write if pending.request.operation == Operation::EnsureOff => Action::WriteLow,
            Phase::Write => Action::WriteHigh,
        };
        // A failed write may still have reached the rail. Never undo or retry.
        pending.possible_write |= matches!(action, Action::WriteHigh | Action::WriteLow);
        let completion = source.transaction(action.command(), pending.request.deadline);
        let finished = source.now();
        if finished < now {
            return self.failed(pending, Fault::Clock, true);
        }
        if finished >= pending.request.deadline {
            return self.failed(pending, Fault::Deadline, true);
        }
        let completion = match completion {
            Ok(completion) => completion,
            Err(fault) => return self.failed(pending, fault, true),
        };
        pending.last = finished;
        match (pending.phase, completion) {
            (Phase::Metadata, Completion::Metadata(info)) => {
                // Conservative cohort admission, not an assertion that every
                // GPIO firmware uses ui32/C0. No alternate type is guessed.
                if info[..5] != [4, b'u', b'i', b'3', b'2'] || info[5] & 0xc0 != 0xc0 {
                    return self.failed(pending, Fault::Metadata, true);
                }
                pending.phase = Phase::Mode;
            }
            (Phase::Mode | Phase::VerifyMode, Completion::Value(mode)) => {
                if mode & !3 != 0 {
                    return self.failed(pending, Fault::InvalidValue, true);
                }
                if pending.request.operation.writes() && mode & 1 == 0 {
                    if pending.possible_write {
                        return self.failed(pending, Fault::InvalidValue, true);
                    }
                    return Step {
                        transaction: true,
                        reply: Some((pending.request, Reply::error(Status::NotOutput, false))),
                    };
                }
                pending.mode = mode;
                pending.phase = if pending.phase == Phase::VerifyMode {
                    Phase::VerifyLevel
                } else {
                    Phase::Level
                };
            }
            (Phase::Level | Phase::VerifyLevel, Completion::Value(level)) => {
                if level > 1 {
                    return self.failed(pending, Fault::InvalidValue, true);
                }
                let wanted = pending.request.operation.wanted();
                if pending.phase == Phase::Level && pending.request.operation.writes() && level != wanted {
                    pending.phase = Phase::Write;
                } else {
                    if pending.phase == Phase::VerifyLevel && level != wanted {
                        return self.failed(pending, Fault::InvalidValue, true);
                    }
                    let observation = Observation {
                        raw_mode: pending.mode,
                        raw_level: level,
                        started_ns: pending.started,
                        finished_ns: finished,
                    };
                    return Step {
                        transaction: true,
                        reply: Some((
                            pending.request,
                            Reply {
                                status: Status::Ok,
                                observation: Some(observation),
                                uncertain: false,
                            },
                        )),
                    };
                }
            }
            (Phase::Write, Completion::Written) => pending.phase = Phase::VerifyMode,
            _ => return self.failed(pending, Fault::InvalidValue, true),
        }
        self.pending = Some(pending);
        Step {
            transaction: true,
            reply: None,
        }
    }
}

pub fn check_channel(channel: Handle) -> Result<(), Error> {
    let mut info = [0; 6];
    sys::raw(
        dross_abi::sys::OBJECT_INFO,
        [channel.0 as u64, info.as_mut_ptr() as u64, 0, 0, 0, 0],
    )?;
    let required = (rights::READ | rights::WRITE | rights::WAIT) as u64;
    if info[0] != 2 || info[1] & required != required {
        return Err(Error::AccessDenied);
    }
    Ok(())
}
/// One private sequencer endpoint, no Directory registration or app admission.
/// Losing it never drops Engine/SMC ownership or cancels an accepted command.
pub struct Service {
    channel: Option<Handle>,
    engine: Engine,
}
impl Service {
    pub fn new(channel: Handle) -> Result<Self, Error> {
        check_channel(channel)?;
        Ok(Self {
            channel: Some(channel),
            engine: Engine::new(),
        })
    }
    fn disconnect(&mut self) {
        if let Some(channel) = self.channel.take() {
            let _ = sys::close(channel);
        }
    }
    fn reply(&mut self, request: Request, reply: Reply) {
        if let Some(channel) = self.channel {
            // No blocked writer or unbounded retry. Failure discards only the
            // reply endpoint; any physical effect remains held by the owner.
            if sys::channel_write(channel, &reply.encode(request), &[]).is_err() {
                self.disconnect();
            }
        }
    }
    pub fn step(&mut self, source: &mut impl Source) -> bool {
        if !self.engine.pending() {
            if let Some(channel) = self.channel {
                let mut bytes = [0; REQUEST_BYTES];
                let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
                let request = match sys::channel_read(channel, &mut bytes, &mut handles, 0) {
                    Ok((length, count)) => {
                        for handle in &handles[..count] {
                            let _ = sys::close(*handle);
                        }
                        Request::decode(&bytes[..length], count, source.now())
                    }
                    Err(Error::ShouldWait | Error::TimedOut) => return false,
                    Err(_) => None,
                };
                let Some(request) = request else {
                    self.disconnect();
                    return false;
                };
                if let Err(reply) = self.engine.begin(request, source.now()) {
                    self.reply(request, reply);
                    return false;
                }
            }
        }
        let step = self.engine.step(source);
        if let Some((request, reply)) = step.reply {
            self.reply(request, reply);
        }
        step.transaction
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientError {
    Transport(Error),
    Rejected { status: Status, uncertain: bool },
    InvalidReply,
    Lost,
}
pub struct Client {
    channel: Handle,
    sequence: u64,
    lost: bool,
}
impl Client {
    /// Takes a fresh, privately routed group endpoint. Never give it to apps.
    pub fn new(channel: Handle) -> Result<Self, Error> {
        check_channel(channel)?;
        Ok(Self {
            channel,
            sequence: 0,
            lost: false,
        })
    }
    /// For a restarted service on the same init-held endpoint: the engine
    /// answers only request IDs above the last it saw, so start from the clock.
    pub fn resumed(channel: Handle) -> Result<Self, Error> {
        let mut client = Self::new(channel)?;
        client.sequence = sys::clock();
        Ok(client)
    }
    pub const fn lost(&self) -> bool {
        self.lost
    }
    pub fn read_state(&mut self, deadline: u64) -> Result<Observation, ClientError> {
        self.call(Operation::ReadState, deadline)
    }
    /// Caller must first prove actual AP166 PERST assertion and must retain the
    /// entire Wi-Fi/BT group after any uncertain result. This is not radio reset.
    pub fn ensure_on(&mut self, deadline: u64) -> Result<Observation, ClientError> {
        self.call(Operation::EnsureOn, deadline)
    }
    /// The caller has asserted PERST and stopped the link.
    pub fn ensure_off(&mut self, deadline: u64) -> Result<Observation, ClientError> {
        self.call(Operation::EnsureOff, deadline)
    }
    fn lose(&mut self) {
        if !self.lost {
            let _ = sys::close(self.channel);
        }
        self.lost = true;
    }
    fn call(&mut self, operation: Operation, deadline: u64) -> Result<Observation, ClientError> {
        if self.lost {
            return Err(ClientError::Lost);
        }
        let start = sys::clock();
        if !valid_deadline(start, deadline) {
            return Err(ClientError::Transport(Error::InvalidArgs));
        }
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or(ClientError::Transport(Error::NoResources))?;
        let request = Request {
            operation,
            id: self.sequence,
            deadline,
        };
        let bytes = request.encode().ok_or(ClientError::InvalidReply)?;
        if let Err(error) = sys::channel_write(self.channel, &bytes, &[]) {
            self.lose();
            return Err(ClientError::Transport(error));
        }
        let result = (|| {
            let mut bytes = [0; REPLY_BYTES];
            let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
            let (length, count) =
                sys::channel_read(self.channel, &mut bytes, &mut handles, deadline)
                    .map_err(ClientError::Transport)?;
            for handle in &handles[..count] {
                let _ = sys::close(*handle);
            }
            let reply = Reply::decode(&bytes[..length], count, request, sys::clock())
                .ok_or(ClientError::InvalidReply)?;
            if reply.status != Status::Ok {
                return Err(ClientError::Rejected {
                    status: reply.status,
                    uncertain: reply.uncertain,
                });
            }
            let observation = reply.observation.ok_or(ClientError::InvalidReply)?;
            if observation.started_ns < start {
                return Err(ClientError::InvalidReply);
            }
            Ok(observation)
        })();
        if matches!(
            result,
            Err(ClientError::Transport(_) | ClientError::InvalidReply)
        ) {
            self.lose();
        }
        result
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        self.lose();
    }
}
