// SPDX-License-Identifier: GPL-2.0-or-later
//! One private, single-flight owner connection. Loss is sticky; no queued reply
//! may be reinterpreted as a response to a later hardware request.
use crate::{
    Domain,
    engine::{MAX_DEADLINE_NS, Observation},
    wire::{self, Operation, Request, Status},
};
use dross_abi::rights;
use dross_rt::{Error, Handle, sys};

pub fn check_channel(channel: Handle) -> Result<(), Error> {
    let mut info = [0u64; 6];
    sys::raw(
        dross_abi::sys::OBJECT_INFO,
        [channel.0 as u64, info.as_mut_ptr() as u64, 0, 0, 0, 0],
    )?;
    if info[0] != 2
        || info[1] & (rights::READ | rights::WRITE | rights::WAIT) as u64
            != (rights::READ | rights::WRITE | rights::WAIT) as u64
    {
        return Err(Error::AccessDenied);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientError {
    Transport(Error),
    Rejected(Status),
    InvalidReply,
    Lost,
}

pub struct Client {
    channel: Handle,
    sequence: u64,
    lost: bool,
}
impl Client {
    /// Takes custody of a privately routed endpoint, never a public Directory
    /// connection. The owner fixes this endpoint's domain authority.
    /// The server answers only request IDs above the last it saw on the endpoint, and closes it on a lower one.
    /// Init keeps a service's endpoint across restarts, so IDs start from the clock: a restarted client never
    /// reuses one and never loses its session (apple-audio did, on hallow).
    pub fn new(channel: Handle) -> Result<Self, Error> {
        check_channel(channel)?;
        Ok(Self {
            channel,
            sequence: dross_rt::sys::clock(),
            lost: false,
        })
    }
    /// The same as `new`, which now starts from the clock too; kept for existing callers.
    pub fn resumed(channel: Handle) -> Result<Self, Error> {
        Self::new(channel)
    }
    pub fn lost(&self) -> bool {
        self.lost
    }
    pub fn read_state(
        &mut self,
        domain: Domain,
        deadline: u64,
    ) -> Result<Observation, ClientError> {
        self.execute(Operation::ReadState, domain, deadline)
    }
    pub fn ensure_on(&mut self, domain: Domain, deadline: u64) -> Result<Observation, ClientError> {
        self.execute(Operation::EnsureOn, domain, deadline)
    }
    pub fn execute(
        &mut self,
        operation: Operation,
        domain: Domain,
        deadline: u64,
    ) -> Result<Observation, ClientError> {
        if self.lost {
            return Err(ClientError::Lost);
        }
        let start = sys::clock();
        if deadline <= start || deadline == u64::MAX || deadline - start > MAX_DEADLINE_NS {
            return Err(ClientError::Transport(Error::InvalidArgs));
        }
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or(ClientError::Transport(Error::NoResources))?;
        let request = Request {
            operation,
            domain,
            deadline,
            id: self.sequence,
        };
        let bytes = request.encode().ok_or(ClientError::InvalidReply)?;
        if let Err(e) = sys::channel_write(self.channel, &bytes, &[]) {
            self.lose();
            return Err(ClientError::Transport(e));
        }
        let result = self.receive(request, start);
        if matches!(
            result,
            Err(ClientError::Transport(_) | ClientError::InvalidReply)
        ) {
            self.lose();
        }
        result
    }
    fn lose(&mut self) {
        if !self.lost {
            let _ = sys::close(self.channel);
        }
        self.lost = true;
    }
    fn receive(&self, request: Request, start: u64) -> Result<Observation, ClientError> {
        let mut bytes = [0; wire::REPLY_BYTES];
        let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
        let (length, count) =
            sys::channel_read(self.channel, &mut bytes, &mut handles, request.deadline)
                .map_err(ClientError::Transport)?;
        for handle in &handles[..count] {
            let _ = sys::close(*handle);
        }
        let reply = wire::Reply::decode(&bytes[..length], count, request, sys::clock())
            .ok_or(ClientError::InvalidReply)?;
        if reply.status != Status::Ok {
            return Err(ClientError::Rejected(reply.status));
        }
        let observation = reply.observation.ok_or(ClientError::InvalidReply)?;
        if observation.measured_ns < start {
            return Err(ClientError::InvalidReply);
        }
        Ok(observation)
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        self.lose();
    }
}
