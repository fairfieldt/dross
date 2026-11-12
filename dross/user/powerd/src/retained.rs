// SPDX-License-Identifier: GPL-2.0-or-later
//! Private irreversible admission/custody seal. There is deliberately no reset
//! backend, SMC route, resume, retry, cancellation or ordinary-stop operation.
pub use crate::restart::Request;
use core::mem::ManuallyDrop;
use dross_rt::{Error, Handle, sys};
pub const BYTES: usize = 32;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Control,
    Supervisor,
    Agx,
}
impl Route {
    fn magic(self, reply: bool) -> [u8; 4] {
        match (self, reply) {
            (Self::Control, false) => *b"TCQ1",
            (Self::Control, true) => *b"TCP1",
            (Self::Supervisor, false) => *b"TSQ1",
            (Self::Supervisor, true) => *b"TSP1",
            (Self::Agx, false) => *b"TAQ1",
            (Self::Agx, true) => *b"TAP1",
        }
    }
}
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    CustodySealed = 0,
    ResetHeld = 1,
    Unsupported = -1,
    Busy = -2,
    Invalid = -3,
    TimedOut = -4,
    Failed = -5,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reply {
    pub epoch: u64,
    pub status: Status,
}
pub fn encode(request: Request, route: Route) -> [u8; BYTES] {
    let mut b = [0; BYTES];
    b[..4].copy_from_slice(&route.magic(false));
    b[8..16].copy_from_slice(&request.epoch.to_le_bytes());
    b[16..24].copy_from_slice(&request.deadline.to_le_bytes());
    b
}
/// Structural decoding is separate from time admission: a late AGX seal still
/// closes admission and retains the epoch, but cannot issue a successful receipt.
pub fn decode(b: &[u8], handles: usize, route: Route) -> Option<Request> {
    if handles != 0
        || b.len() != BYTES
        || b[..4] != route.magic(false)
        || b[4..8] != [0; 4]
        || b[24..] != [0; 8]
    {
        return None;
    }
    let r = Request {
        epoch: u64::from_le_bytes(b[8..16].try_into().ok()?),
        deadline: u64::from_le_bytes(b[16..24].try_into().ok()?),
    };
    (r.epoch != 0 && r.deadline != u64::MAX && r.deadline != 0).then_some(r)
}
pub fn current(r: Request, now: u64) -> bool {
    crate::restart::valid_deadline(now, r.deadline)
}
impl Reply {
    pub fn encode(self, route: Route) -> [u8; BYTES] {
        let mut b = [0; BYTES];
        b[..4].copy_from_slice(&route.magic(true));
        b[4..8].copy_from_slice(&(self.status as i32).to_le_bytes());
        b[8..16].copy_from_slice(&self.epoch.to_le_bytes());
        b
    }
    pub fn decode(
        b: &[u8],
        handles: usize,
        route: Route,
        request: Request,
        now: u64,
    ) -> Option<Self> {
        if handles != 0
            || b.len() != BYTES
            || b[..4] != route.magic(true)
            || b[8..16] != request.epoch.to_le_bytes()
            || b[16..] != [0; 16]
            || now >= request.deadline
        {
            return None;
        }
        let status = match i32::from_le_bytes(b[4..8].try_into().ok()?) {
            0 => Status::CustodySealed,
            1 => Status::ResetHeld,
            -1 => Status::Unsupported,
            -2 => Status::Busy,
            -3 => Status::Invalid,
            -4 => Status::TimedOut,
            -5 => Status::Failed,
            _ => return None,
        };
        Some(Self {
            epoch: request.epoch,
            status,
        })
    }
}
pub fn call(channel: Handle, route: Route, r: Request) -> Result<Reply, Error> {
    let before = sys::clock();
    if !current(r, before) {
        return Err(Error::TimedOut);
    }
    sys::channel_write(channel, &encode(r, route), &[])?;
    let sent = sys::clock();
    if sent < before || !current(r, sent) {
        return Err(Error::TimedOut);
    }
    let mut bytes = [0; BYTES];
    let mut handles = [Handle(0); dross_rt::abi::MSG_HANDLES];
    let (n, h) = sys::channel_read(channel, &mut bytes, &mut handles, r.deadline)?;
    // Publication already happened: retain even unexpected received authority
    // in this Process table. A malformed proof cannot authorize reclamation.
    let now = sys::clock();
    if now < sent {
        return Err(Error::TimedOut);
    }
    Reply::decode(&bytes[..n], h, route, r, now).ok_or(Error::InvalidArgs)
}
pub trait Backend {
    type Error;
    fn now(&mut self) -> u64;
    fn seal(&mut self, r: Request) -> Result<Reply, Self::Error>;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Ready,
    Retained { epoch: u64 },
}
pub struct Coordinator<B: Backend> {
    backend: ManuallyDrop<B>,
    state: State,
}
impl<B: Backend> Coordinator<B> {
    pub fn new(backend: B) -> Self {
        Self {
            backend: ManuallyDrop::new(backend),
            state: State::Ready,
        }
    }
    pub fn state(&self) -> State {
        self.state
    }
    pub fn run(&mut self, r: Request) -> Status {
        if self.state != State::Ready {
            return Status::Busy;
        }
        let before = self.backend.now();
        if !current(r, before) || r.epoch == 0 {
            return Status::Invalid;
        }
        // Custody precedes possible publication. Even a lost/refused/late reply
        // cannot release authority or return the coordinator to normal service.
        self.state = State::Retained { epoch: r.epoch };
        let reply = match self.backend.seal(r) {
            Ok(reply) => reply,
            Err(_) => return Status::Failed,
        };
        let after = self.backend.now();
        if after < before || !current(r, after) {
            return Status::TimedOut;
        }
        if reply.epoch != r.epoch {
            return Status::Invalid;
        }
        match reply.status {
            Status::CustodySealed => Status::ResetHeld,
            Status::ResetHeld => Status::Invalid,
            status => status,
        }
    }
}
impl<B: Backend> Drop for Coordinator<B> {
    fn drop(&mut self) {
        if self.state == State::Ready {
            unsafe { ManuallyDrop::drop(&mut self.backend) }
        }
    }
}
struct Native {
    supervisor: Handle,
}
impl Backend for Native {
    type Error = Error;
    fn now(&mut self) -> u64 {
        sys::clock()
    }
    fn seal(&mut self, r: Request) -> Result<Reply, Error> {
        call(self.supervisor, Route::Supervisor, r)
    }
}
impl Drop for Native {
    fn drop(&mut self) {
        let _ = sys::close(self.supervisor);
    }
}
pub struct Service {
    control: Handle,
    coordinator: Coordinator<Native>,
}
impl Service {
    pub fn new(control: Handle, supervisor: Handle) -> Result<Self, Error> {
        crate::restart::check_channel(control)?;
        crate::restart::check_channel(supervisor)?;
        if control == supervisor {
            return Err(Error::InvalidArgs);
        }
        Ok(Self {
            control,
            coordinator: Coordinator::new(Native { supervisor }),
        })
    }
    pub fn consumed(&self) -> bool {
        self.coordinator.state() != State::Ready
    }
    pub fn step(&mut self) {
        if self.consumed() {
            return;
        }
        let mut bytes = [0; BYTES];
        let mut hs = [Handle(0); dross_rt::abi::MSG_HANDLES];
        let request = match sys::channel_read(self.control, &mut bytes, &mut hs, 0) {
            Err(Error::TimedOut | Error::ShouldWait) => return,
            Ok((n, h)) => {
                for handle in &hs[..h] {
                    let _ = sys::close(*handle);
                }
                decode(&bytes[..n], h, Route::Control)
            }
            Err(_) => return,
        };
        let Some(request) = request else {
            return;
        };
        let status = self.coordinator.run(request);
        let _ = sys::channel_write(
            self.control,
            &Reply {
                epoch: request.epoch,
                status,
            }
            .encode(Route::Control),
            &[],
        );
    }
}
impl Drop for Service {
    fn drop(&mut self) {
        if !self.consumed() {
            let _ = sys::close(self.control);
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::{cell::Cell, rc::Rc};
    struct Model {
        now: u64,
        after: u64,
        reply: Result<Reply, ()>,
        calls: Rc<Cell<usize>>,
        drops: Rc<Cell<usize>>,
    }
    impl Backend for Model {
        type Error = ();
        fn now(&mut self) -> u64 {
            self.now
        }
        fn seal(&mut self, _: Request) -> Result<Reply, ()> {
            self.calls.set(self.calls.get() + 1);
            self.now = self.after;
            self.reply
        }
    }
    impl Drop for Model {
        fn drop(&mut self) {
            self.drops.set(self.drops.get() + 1)
        }
    }
    fn request() -> Request {
        Request {
            epoch: 7,
            deadline: 100,
        }
    }
    #[test]
    fn wire_routes_epoch_padding_attachments_and_late_receipts_are_exact() {
        let r = request();
        for route in [Route::Control, Route::Supervisor, Route::Agx] {
            let b = encode(r, route);
            assert!(decode(&b, 0, route).is_some());
            assert!(decode(&b, 1, route).is_none());
            for other in [Route::Control, Route::Supervisor, Route::Agx] {
                if route != other {
                    assert!(decode(&b, 0, other).is_none());
                }
            }
            let mut bad = b;
            bad[31] = 1;
            assert!(decode(&bad, 0, route).is_none());
            let reply = Reply {
                epoch: 7,
                status: Status::CustodySealed,
            }
            .encode(route);
            assert!(Reply::decode(&reply, 0, route, r, 99).is_some());
            assert!(Reply::decode(&reply, 0, route, r, 100).is_none());
            assert!(Reply::decode(&reply, 1, route, r, 0).is_none());
            assert!(Reply::decode(&reply, 0, route, Request { epoch: 8, ..r }, 0).is_none());
        }
    }
    #[test]
    fn commit_is_irreversible_for_success_refusal_transport_wrong_epoch_late_and_regressed_clocks()
    {
        for (reply, after, status) in [
            (
                Ok(Reply {
                    epoch: 7,
                    status: Status::CustodySealed,
                }),
                11,
                Status::ResetHeld,
            ),
            (
                Ok(Reply {
                    epoch: 7,
                    status: Status::Unsupported,
                }),
                11,
                Status::Unsupported,
            ),
            (Err(()), 11, Status::Failed),
            (
                Ok(Reply {
                    epoch: 8,
                    status: Status::CustodySealed,
                }),
                11,
                Status::Invalid,
            ),
            (
                Ok(Reply {
                    epoch: 7,
                    status: Status::ResetHeld,
                }),
                11,
                Status::Invalid,
            ),
            (
                Ok(Reply {
                    epoch: 7,
                    status: Status::CustodySealed,
                }),
                100,
                Status::TimedOut,
            ),
            (
                Ok(Reply {
                    epoch: 7,
                    status: Status::CustodySealed,
                }),
                9,
                Status::TimedOut,
            ),
        ] {
            let calls = Rc::new(Cell::new(0));
            let drops = Rc::new(Cell::new(0));
            let mut c = Coordinator::new(Model {
                now: 10,
                after,
                reply,
                calls: calls.clone(),
                drops: drops.clone(),
            });
            assert_eq!(c.run(request()), status);
            assert_eq!(c.state(), State::Retained { epoch: 7 });
            assert_eq!(
                c.run(Request {
                    epoch: 8,
                    ..request()
                }),
                Status::Busy
            );
            assert_eq!(calls.get(), 1);
            drop(c);
            assert_eq!(drops.get(), 0);
        }
    }
    #[test]
    fn invalid_before_publication_does_not_commit_or_leak() {
        let calls = Rc::new(Cell::new(0));
        let drops = Rc::new(Cell::new(0));
        let mut c = Coordinator::new(Model {
            now: 100,
            after: 100,
            reply: Err(()),
            calls: calls.clone(),
            drops: drops.clone(),
        });
        assert_eq!(c.run(request()), Status::Invalid);
        assert_eq!(c.state(), State::Ready);
        assert_eq!(calls.get(), 0);
        drop(c);
        assert_eq!(drops.get(), 1);
    }
}
