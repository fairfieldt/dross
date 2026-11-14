// SPDX-License-Identifier: GPL-2.0-only
//! One bootstrap-admitted private reset endpoint; never a broker/app service.
use crate::{
    engine::{Backend, Engine, Fault},
    wire::{self, Reply, Request, Status},
};
use dross_rt::{Error, Handle, sys};
pub struct Session {
    channel: Option<Handle>,
    last_id: u64,
    last_fault: Option<Fault>,
}
impl Session {
    pub fn new(channel: Handle) -> Result<Self, Error> {
        apple_pmgr::client::check_channel(channel)?;
        Ok(Self {
            channel: Some(channel),
            last_id: 0,
            last_fault: None,
        })
    }
    /// The last request ID answered: a restarted run continues above it.
    pub const fn last_id(&self) -> u64 {
        self.last_id
    }
    pub fn adopt_last_id(&mut self, id: u64) {
        self.last_id = id;
    }
    /// The client endpoint, to wake on its messages.
    pub fn channel(&self) -> Option<Handle> {
        self.channel
    }
    pub fn connected(&self) -> bool {
        self.channel.is_some()
    }
    /// Last accepted operation's failure, for the owner's bounded diagnostic.
    /// This is not a successful pin observation or a recovery/stop proof.
    pub fn last_fault(&self) -> Option<Fault> {
        self.last_fault
    }
    fn disconnect(&mut self) {
        if let Some(c) = self.channel.take() {
            let _ = sys::close(c);
        }
    }
    pub fn poll<B: Backend>(&mut self, engine: &mut Engine<B>) {
        let Some(channel) = self.channel else { return };
        let mut bytes = [0; wire::REQUEST_BYTES];
        let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
        let request = match sys::channel_read(channel, &mut bytes, &mut handles, 0) {
            Ok((length, count)) => {
                for h in &handles[..count] {
                    let _ = sys::close(*h);
                }
                Request::decode(&bytes[..length], count, sys::clock())
                    .filter(|r| r.id > self.last_id)
            }
            Err(Error::TimedOut | Error::ShouldWait) => return,
            Err(_) => None,
        };
        let Some(request) = request else {
            self.disconnect();
            return;
        };
        self.last_id = request.id;
        let outcome = engine
            .execute(request.operation, request.deadline)
            .and_then(|observation| engine.confirm_reply(request.deadline).map(|_| observation));
        self.last_fault = outcome.err();
        let reply = match outcome {
            Ok(observation) => Reply {
                status: Status::Ok,
                observation: Some(observation),
            },
            Err(fault) => Reply {
                status: fault.kind.into(),
                observation: None,
            },
        };
        let Some(bytes) = reply.encode(request) else {
            self.disconnect();
            return;
        };
        if sys::channel_write(channel, &bytes, &[]).is_err() {
            self.disconnect();
        }
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.disconnect();
    }
}
