// SPDX-License-Identifier: GPL-2.0-or-later
//! Fixed read-only lid observation and the private sole-SMC-owner transport.
//! No key, register, policy, sleep or notification control crosses this route.
use dross_rt::{Error, Handle, owned::Channel, sys};

pub const STATE_BYTES: usize = 24;
pub const REQUEST_BYTES: usize = 32;
pub const REPLY_BYTES: usize = 40;
pub const MAX_DEADLINE_NS: u64 = 2_000_000_000;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    pub closed: bool,
    pub started_ns: u64,
    pub finished_ns: u64,
}
impl State {
    pub fn encode(self) -> [u8; STATE_BYTES] {
        let mut b = [0; STATE_BYTES];
        b[..4].copy_from_slice(&(self.closed as u32).to_le_bytes());
        b[8..16].copy_from_slice(&self.started_ns.to_le_bytes());
        b[16..24].copy_from_slice(&self.finished_ns.to_le_bytes());
        b
    }
    pub fn decode(b: &[u8], now: u64) -> Option<Self> {
        if b.len() != STATE_BYTES || b[4..8] != [0; 4] {
            return None;
        }
        let closed = u32::from_le_bytes(b[..4].try_into().ok()?);
        let state = Self {
            closed: closed != 0,
            started_ns: u64::from_le_bytes(b[8..16].try_into().ok()?),
            finished_ns: u64::from_le_bytes(b[16..24].try_into().ok()?),
        };
        (closed <= 1
            && state.started_ns <= state.finished_ns
            && state.finished_ns <= now
            && state.finished_ns - state.started_ns < MAX_DEADLINE_NS)
            .then_some(state)
    }
}
pub fn valid_deadline(now: u64, deadline: u64) -> bool {
    deadline > now && deadline != u64::MAX && deadline - now <= MAX_DEADLINE_NS
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub id: u64,
    pub deadline: u64,
}
impl Request {
    pub fn encode(self) -> Option<[u8; REQUEST_BYTES]> {
        if self.id == 0 || self.deadline == u64::MAX {
            return None;
        }
        let mut b = [0; REQUEST_BYTES];
        b[..4].copy_from_slice(b"SLQ1");
        b[8..16].copy_from_slice(&self.id.to_le_bytes());
        b[16..24].copy_from_slice(&self.deadline.to_le_bytes());
        Some(b)
    }
    pub fn decode(b: &[u8], handles: usize, now: u64) -> Option<Self> {
        if b.len() != REQUEST_BYTES
            || handles != 0
            || b[..4] != *b"SLQ1"
            || b[4..8] != [0; 4]
            || b[24..] != [0; 8]
        {
            return None;
        }
        let request = Self {
            id: u64::from_le_bytes(b[8..16].try_into().ok()?),
            deadline: u64::from_le_bytes(b[16..24].try_into().ok()?),
        };
        (request.id != 0 && valid_deadline(now, request.deadline)).then_some(request)
    }
}
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Ok = 0,
    Unavailable = -1,
    TimedOut = -2,
    Hardware = -3,
    Poisoned = -4,
    Malformed = -5,
    Busy = -6,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    pub raw: u8,
    pub started_ns: u64,
    pub finished_ns: u64,
}
impl Sample {
    /// Pinned macsmc-input reads MSLD as u8 and reports !!closed. This does
    /// not decode SMC notification events or implement a lid/sleep policy.
    pub fn state(self) -> State {
        State {
            closed: self.raw != 0,
            started_ns: self.started_ns,
            finished_ns: self.finished_ns,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reply {
    pub status: Status,
    pub sample: Option<Sample>,
}
impl Reply {
    pub fn error(status: Status) -> Self {
        Self {
            status,
            sample: None,
        }
    }
    pub fn encode(self, request: Request) -> [u8; REPLY_BYTES] {
        let mut b = [0; REPLY_BYTES];
        b[..4].copy_from_slice(b"SLP1");
        b[4..8].copy_from_slice(&(self.status as i32).to_le_bytes());
        b[8..16].copy_from_slice(&request.id.to_le_bytes());
        if let Some(sample) = self.sample {
            b[16..24].copy_from_slice(&sample.started_ns.to_le_bytes());
            b[24..32].copy_from_slice(&sample.finished_ns.to_le_bytes());
            b[32..36].copy_from_slice(&(sample.raw as u32).to_le_bytes());
        }
        b
    }
    pub fn decode(b: &[u8], handles: usize, request: Request, now: u64) -> Option<Self> {
        if b.len() != REPLY_BYTES
            || handles != 0
            || b[..4] != *b"SLP1"
            || b[8..16] != request.id.to_le_bytes()
            || b[36..] != [0; 4]
            || now >= request.deadline
        {
            return None;
        }
        let status = match i32::from_le_bytes(b[4..8].try_into().ok()?) {
            0 => Status::Ok,
            -1 => Status::Unavailable,
            -2 => Status::TimedOut,
            -3 => Status::Hardware,
            -4 => Status::Poisoned,
            -5 => Status::Malformed,
            -6 => Status::Busy,
            _ => return None,
        };
        let sample = if status == Status::Ok {
            let raw = u32::from_le_bytes(b[32..36].try_into().ok()?);
            if raw > 255 {
                return None;
            }
            let sample = Sample {
                raw: raw as u8,
                started_ns: u64::from_le_bytes(b[16..24].try_into().ok()?),
                finished_ns: u64::from_le_bytes(b[24..32].try_into().ok()?),
            };
            State::decode(&sample.state().encode(), now)?;
            Some(sample)
        } else {
            if b[16..36] != [0; 20] {
                return None;
            }
            None
        };
        Some(Self { status, sample })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceError {
    Transport(Error),
    InvalidReply,
    Lost,
    Status(Status),
}
/// One nonblocking private source transaction at a time. A lost/corrupt source
/// stays retained and cannot be reconnected or replayed by a public caller.
pub struct SourceClient {
    channel: Channel,
    next: u64,
    pending: Option<(Request, u64)>,
    last: u64,
    lost: bool,
}
impl SourceClient {
    pub fn new(handle: dross_rt::owned::OwnedHandle) -> Result<Self, Error> {
        Ok(Self {
            channel: crate::service::checked_channel(handle)?,
            next: 1,
            pending: None,
            last: 0,
            lost: false,
        })
    }
    pub fn lost(&self) -> bool {
        self.lost
    }
    pub fn pending(&self) -> bool {
        self.pending.is_some()
    }
    fn clock(&mut self, now: u64) -> Result<(), SourceError> {
        if self.lost {
            return Err(SourceError::Lost);
        }
        if now < self.last {
            self.lost = true;
            return Err(SourceError::InvalidReply);
        }
        self.last = now;
        Ok(())
    }
    pub fn begin(&mut self, now: u64, deadline: u64) -> Result<(), SourceError> {
        self.clock(now)?;
        if self.pending() {
            return Err(SourceError::Transport(Error::Busy));
        }
        if !valid_deadline(now, deadline) {
            return Err(SourceError::Transport(Error::InvalidArgs));
        }
        let Some(next) = self.next.checked_add(1) else {
            self.lost = true;
            return Err(SourceError::Lost);
        };
        let request = Request {
            id: self.next,
            deadline,
        };
        self.next = next;
        match sys::channel_write(
            self.channel.as_handle().as_raw(),
            &request.encode().unwrap(),
            &[],
        ) {
            Ok(()) => self.pending = Some((request, now)),
            Err(Error::ShouldWait) => return Err(SourceError::Transport(Error::ShouldWait)),
            Err(error) => {
                self.lost = true;
                return Err(SourceError::Transport(error));
            }
        }
        Ok(())
    }
    pub fn poll(&mut self, now: u64) -> Result<Option<State>, SourceError> {
        self.clock(now)?;
        let Some((request, started)) = self.pending else {
            return Ok(None);
        };
        if now >= request.deadline {
            self.lost = true;
            return Err(SourceError::Transport(Error::TimedOut));
        }
        let mut bytes = [0; REPLY_BYTES];
        let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
        let (length, count) = match sys::channel_read(
            self.channel.as_handle().as_raw(),
            &mut bytes,
            &mut handles,
            0,
        ) {
            Ok(value) => value,
            Err(Error::ShouldWait | Error::TimedOut) => return Ok(None),
            Err(error) => {
                self.lost = true;
                return Err(SourceError::Transport(error));
            }
        };
        for handle in &handles[..count] {
            let _ = sys::close(*handle);
        }
        let now = sys::clock();
        self.clock(now)?;
        let result = Reply::decode(&bytes[..length], count, request, now)
            .filter(|r| r.sample.is_none_or(|s| s.started_ns >= started));
        let Some(reply) = result else {
            self.lost = true;
            return Err(SourceError::InvalidReply);
        };
        self.pending = None;
        match reply.sample {
            Some(sample) => Ok(Some(sample.state())),
            None => {
                // This fixed source has no recovery protocol. Explicit failure
                // cannot authorize a re-query against a retained owner either.
                self.lost = true;
                Err(SourceError::Status(reply.status))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn private_frames_are_fixed_correlated_and_never_fabricate_open() {
        let request = Request {
            id: 7,
            deadline: 100,
        };
        assert_eq!(
            Request::decode(&request.encode().unwrap(), 0, 1),
            Some(request)
        );
        assert!(Request::decode(&request.encode().unwrap(), 1, 1).is_none());
        assert!(Request::decode(&request.encode().unwrap(), 0, 100).is_none());
        let mut wrong = request.encode().unwrap();
        wrong[24] = 1;
        assert!(Request::decode(&wrong, 0, 1).is_none());
        for raw in [0, 1, 2, 255] {
            let sample = Sample {
                raw,
                started_ns: 2,
                finished_ns: 3,
            };
            let reply = Reply {
                status: Status::Ok,
                sample: Some(sample),
            };
            assert_eq!(
                Reply::decode(&reply.encode(request), 0, request, 4),
                Some(reply)
            );
            assert_eq!(sample.state().closed, raw != 0);
            assert!(
                Reply::decode(&reply.encode(request), 0, Request { id: 8, ..request }, 4).is_none()
            );
            assert!(Reply::decode(&reply.encode(request), 1, request, 4).is_none());
        }
        let unavailable = Reply::error(Status::Unavailable);
        assert_eq!(
            Reply::decode(&unavailable.encode(request), 0, request, 4),
            Some(unavailable)
        );
        let mut wrong = unavailable.encode(request);
        wrong[16] = 1;
        assert!(Reply::decode(&wrong, 0, request, 4).is_none());
    }
    #[test]
    fn public_state_is_canonical_and_bounds_capture_without_a_new_battery_field() {
        let state = State {
            closed: true,
            started_ns: 2,
            finished_ns: 3,
        };
        assert_eq!(State::decode(&state.encode(), 4), Some(state));
        assert!(State::decode(&state.encode(), 2).is_none());
        for index in [0, 4] {
            let mut b = state.encode();
            b[index] = 2;
            assert!(State::decode(&b, 4).is_none());
        }
        let mut b = state.encode();
        b[16..].copy_from_slice(&1u64.to_le_bytes());
        assert!(State::decode(&b, 4).is_none());
    }
}
