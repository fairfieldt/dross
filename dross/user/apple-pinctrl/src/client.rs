// SPDX-License-Identifier: GPL-2.0-only
//! One owned private endpoint. Loss is sticky; delayed replies cannot prove a
//! subsequent pin operation. Drop closes only this endpoint, never hardware.
use crate::{
    MAX_DEADLINE_NS, Observation,
    wire::{self, Operation, Reply, Request, Status},
};
use dross_rt::{Error, Handle, sys};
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
    /// On success takes sole custody of a freshly admitted private endpoint.
    /// On validation error the caller retains its raw handle. This is not a
    /// Directory connection or an arbitrary GPIO/pin selection interface.
    pub fn new(channel: Handle) -> Result<Self, Error> {
        apple_pmgr::client::check_channel(channel)?;
        Ok(Self {
            channel,
            sequence: 0,
            lost: false,
        })
    }
    /// For a restarted service on the same init-held endpoint: the server
    /// answers only request IDs above the last it saw, so start from the clock.
    pub fn resumed(channel: Handle) -> Result<Self, Error> {
        let mut client = Self::new(channel)?;
        client.sequence = dross_rt::sys::clock();
        Ok(client)
    }
    pub fn lost(&self) -> bool {
        self.lost
    }
    pub fn read_state(&mut self, deadline: u64) -> Result<Observation, ClientError> {
        self.execute(Operation::ReadState, deadline)
    }
    pub fn assert_reset(&mut self, deadline: u64) -> Result<Observation, ClientError> {
        self.execute(Operation::AssertReset, deadline)
    }
    pub fn deassert_reset(&mut self, deadline: u64) -> Result<Observation, ClientError> {
        self.execute(Operation::DeassertReset, deadline)
    }
    fn lose(&mut self) {
        if !self.lost {
            let _ = sys::close(self.channel);
        }
        self.lost = true;
    }
    fn execute(&mut self, operation: Operation, deadline: u64) -> Result<Observation, ClientError> {
        if self.lost {
            return Err(ClientError::Lost);
        }
        let started = sys::clock();
        if deadline <= started || deadline == u64::MAX || deadline - started > MAX_DEADLINE_NS {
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
        let mut bytes = [0; wire::REPLY_BYTES];
        let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
        let result = match sys::channel_read(self.channel, &mut bytes, &mut handles, deadline) {
            Ok((length, count)) => {
                for h in &handles[..count] {
                    let _ = sys::close(*h);
                }
                Reply::decode(&bytes[..length], count, request, started, sys::clock())
                    .ok_or(ClientError::InvalidReply)
                    .and_then(|r| {
                        if r.status != Status::Ok {
                            Err(ClientError::Rejected(r.status))
                        } else {
                            r.observation.ok_or(ClientError::InvalidReply)
                        }
                    })
            }
            Err(error) => Err(ClientError::Transport(error)),
        };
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
