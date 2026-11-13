// SPDX-License-Identifier: GPL-2.0-or-later
//! Private admitted sessions share one register owner. A dead client loses its
//! endpoint, never the raised domains or the hardware owner's custody.
use crate::{
    client::check_channel,
    engine::{Engine, Registers},
    wire::{self, Authority, Operation, Reply, Request, Status},
};
use dross_rt::{Error, Handle, sys};

pub struct Session {
    channel: Option<Handle>,
    authority: Authority,
    last_id: u64,
}
impl Drop for Session {
    fn drop(&mut self) {
        self.disconnect();
    }
}
impl Session {
    pub fn new(channel: Handle, authority: Authority) -> Result<Self, Error> {
        check_channel(channel)?;
        Ok(Self {
            channel: Some(channel),
            authority,
            last_id: 0,
        })
    }
    pub fn connected(&self) -> bool {
        self.channel.is_some()
    }
    /// Answers one queued request, if there is one. True if it read a message (or lost the peer).
    pub fn poll<R: Registers>(&mut self, engine: &mut Engine<R>) -> bool {
        let Some(channel) = self.channel else {
            return false;
        };
        let mut bytes = [0; wire::REQUEST_BYTES];
        let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
        let received = sys::channel_read(channel, &mut bytes, &mut handles, 0);
        let request = match received {
            Ok((length, count)) => {
                for handle in &handles[..count] {
                    let _ = sys::close(*handle);
                }
                Request::decode(&bytes[..length], count, sys::clock())
                    .filter(|r| r.id > self.last_id)
            }
            Err(Error::TimedOut | Error::ShouldWait) => return false,
            Err(_) => None,
        };
        let Some(request) = request else {
            self.disconnect();
            return true;
        };
        self.last_id = request.id;
        let result = if !self.authority.permits(request.domain, request.operation) {
            Reply {
                status: Status::Denied,
                observation: None,
            }
        } else {
            let result = match request.operation {
                Operation::ReadState => engine.read(request.domain),
                Operation::EnsureOn => engine.ensure_on(request.domain, request.deadline),
            };
            match result {
                Ok(observation) if observation.measured_ns < request.deadline => Reply {
                    status: Status::Ok,
                    observation: Some(observation),
                },
                Ok(_) => Reply {
                    status: Status::Deadline,
                    observation: None,
                },
                Err(error) => Reply {
                    status: error.into(),
                    observation: None,
                },
            }
        };
        if sys::channel_write(channel, &result.encode(request), &[]).is_err() {
            self.disconnect();
        }
        true
    }
    fn disconnect(&mut self) {
        if let Some(channel) = self.channel.take() {
            let _ = sys::close(channel);
        }
    }
}
