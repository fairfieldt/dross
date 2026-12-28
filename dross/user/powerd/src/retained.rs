// SPDX-License-Identifier: GPL-2.0-or-later
//! Private irreversible admission/custody seal. The default backend has no
//! actuator. A distinct capability-gated continuation can request only the
//! existing SMC restart after a timely matching seal, without releasing custody.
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
    CommandAcknowledged = 2,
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
        drained: false,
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
            2 => Status::CommandAcknowledged,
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
/// Only this separate backend trait can possess a restart actuator. The held
/// Native backend does not implement it and has no SMC endpoint.
pub trait RestartBackend: Backend {
    fn restart(&mut self, r: Request) -> Result<crate::restart::Reply, Self::Error>;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Ready,
    Retained { epoch: u64 },
}
pub struct Coordinator<B: Backend> {
    backend: ManuallyDrop<B>,
    state: State,
    last: u64,
}
impl<B: Backend> Coordinator<B> {
    pub fn new(backend: B) -> Self {
        Self {
            backend: ManuallyDrop::new(backend),
            state: State::Ready,
            last: 0,
        }
    }
    pub fn state(&self) -> State {
        self.state
    }
    fn seal_once(&mut self, r: Request) -> Status {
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
        self.last = before;
        let reply = match self.backend.seal(r) {
            Ok(reply) => reply,
            Err(_) => return Status::Failed,
        };
        let after = self.backend.now();
        if after < before || !current(r, after) {
            return Status::TimedOut;
        }
        self.last = after;
        if reply.epoch != r.epoch {
            return Status::Invalid;
        }
        match reply.status {
            Status::CustodySealed => Status::CustodySealed,
            Status::ResetHeld | Status::CommandAcknowledged => Status::Invalid,
            status => status,
        }
    }
    pub fn run(&mut self, r: Request) -> Status {
        match self.seal_once(r) {
            Status::CustodySealed => Status::ResetHeld,
            status => status,
        }
    }
}
impl<B: RestartBackend> Coordinator<B> {
    /// Architectural premise: the sole owner's MBSE=phra is the platform
    /// restart actuator. No DMA stop ordering or memory-reuse proof follows.
    pub fn run_after_seal(&mut self, r: Request) -> Status {
        let status = self.seal_once(r);
        if status != Status::CustodySealed {
            return status;
        }
        let before = self.backend.now();
        if before < self.last || !current(r, before) {
            return Status::TimedOut;
        }
        self.last = before;
        #[cfg(not(test))]
        crate::restart::receipt(format_args!(
            "terminal: matching AGX custody epoch={}; fixed SMC request eligible; original deadline={}",
            r.epoch, r.deadline
        ));
        let reply = match self.backend.restart(r) {
            Ok(reply) => reply,
            Err(_) => return Status::Failed,
        };
        let after = self.backend.now();
        if after < before || !current(r, after) {
            return Status::TimedOut;
        }
        self.last = after;
        if reply.epoch != r.epoch {
            return Status::Invalid;
        }
        match reply.status {
            crate::restart::Status::CommandAcknowledged => Status::CommandAcknowledged,
            crate::restart::Status::Unsupported => Status::Unsupported,
            crate::restart::Status::Busy => Status::Busy,
            crate::restart::Status::Invalid => Status::Invalid,
            crate::restart::Status::TimedOut => Status::TimedOut,
            crate::restart::Status::Hardware => Status::Failed,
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
struct ResetNative {
    seal: Native,
    smc: Handle,
}
impl Backend for ResetNative {
    type Error = Error;
    fn now(&mut self) -> u64 {
        sys::clock()
    }
    fn seal(&mut self, r: Request) -> Result<Reply, Error> {
        self.seal.seal(r)
    }
}
impl RestartBackend for ResetNative {
    fn restart(&mut self, r: Request) -> Result<crate::restart::Reply, Error> {
        let before = sys::clock();
        if !current(r, before) {
            return Err(Error::TimedOut);
        }
        // This is IPC publication to the sole SMC owner, not a mailbox receipt.
        sys::channel_write(self.smc, &r.encode(crate::restart::Route::Smc), &[])?;
        let sent = sys::clock();
        if sent < before || !current(r, sent) {
            return Err(Error::TimedOut);
        }
        let mut bytes = [0; crate::restart::REPLY_BYTES];
        let mut hs = [Handle(0); dross_rt::abi::MSG_HANDLES];
        let (n, h) = sys::channel_read(self.smc, &mut bytes, &mut hs, r.deadline)?;
        // Retain unexpected transferred authority after uncertain publication.
        let now = sys::clock();
        if now < sent {
            return Err(Error::TimedOut);
        }
        crate::restart::Reply::decode(&bytes[..n], h, crate::restart::Route::Smc, r, now)
            .ok_or(Error::InvalidArgs)
    }
}
impl Drop for ResetNative {
    fn drop(&mut self) {
        let _ = sys::close(self.smc);
    }
}
enum Mode {
    Held(Coordinator<Native>),
    Reset(Coordinator<ResetNative>),
}
pub struct Service {
    control: Handle,
    mode: Mode,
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
            mode: Mode::Held(Coordinator::new(Native { supervisor })),
        })
    }
    /// Sole private actuator capability, never a public request flag. Init's
    /// exact qualification inventory must independently authorize it; observers alone never enable reset.
    pub fn with_restart(control: Handle, supervisor: Handle, smc: Handle) -> Result<Self, Error> {
        for h in [control, supervisor, smc] {
            crate::restart::check_channel(h)?;
        }
        if control == supervisor || control == smc || supervisor == smc {
            return Err(Error::InvalidArgs);
        }
        Ok(Self {
            control,
            mode: Mode::Reset(Coordinator::new(ResetNative {
                seal: Native { supervisor },
                smc,
            })),
        })
    }
    pub fn consumed(&self) -> bool {
        match &self.mode {
            Mode::Held(c) => c.state() != State::Ready,
            Mode::Reset(c) => c.state() != State::Ready,
        }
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
        let Some(request) = request else { return };
        let status = match &mut self.mode {
            Mode::Held(c) => c.run(request),
            Mode::Reset(c) => c.run_after_seal(request),
        };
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
            drained: false,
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
    struct Actuator {
        seal: Model,
        resets: Rc<Cell<usize>>,
        after: u64,
        reply: Result<crate::restart::Reply, ()>,
    }
    impl Backend for Actuator {
        type Error = ();
        fn now(&mut self) -> u64 {
            self.seal.now
        }
        fn seal(&mut self, r: Request) -> Result<Reply, ()> {
            self.seal.seal(r)
        }
    }
    impl RestartBackend for Actuator {
        fn restart(&mut self, r: Request) -> Result<crate::restart::Reply, ()> {
            assert_eq!(r, request());
            self.resets.set(self.resets.get() + 1);
            self.seal.now = self.after;
            self.reply
        }
    }
    #[test]
    fn only_timely_matching_custody_can_reach_the_same_epoch_original_deadline_actuator() {
        for (seal, seal_at, reply, after, status, calls) in [
            (
                Ok(Reply {
                    epoch: 7,
                    status: Status::CustodySealed,
                }),
                11,
                Ok(crate::restart::Reply {
                    epoch: 7,
                    status: crate::restart::Status::CommandAcknowledged,
                }),
                12,
                Status::CommandAcknowledged,
                1,
            ),
            (
                Ok(Reply {
                    epoch: 8,
                    status: Status::CustodySealed,
                }),
                11,
                Err(()),
                12,
                Status::Invalid,
                0,
            ),
            (
                Ok(Reply {
                    epoch: 7,
                    status: Status::ResetHeld,
                }),
                11,
                Err(()),
                12,
                Status::Invalid,
                0,
            ),
            (
                Ok(Reply {
                    epoch: 7,
                    status: Status::CommandAcknowledged,
                }),
                11,
                Err(()),
                12,
                Status::Invalid,
                0,
            ),
            (
                Ok(Reply {
                    epoch: 7,
                    status: Status::Unsupported,
                }),
                11,
                Err(()),
                12,
                Status::Unsupported,
                0,
            ),
            (
                Ok(Reply {
                    epoch: 7,
                    status: Status::CustodySealed,
                }),
                100,
                Err(()),
                101,
                Status::TimedOut,
                0,
            ),
            (
                Ok(Reply {
                    epoch: 7,
                    status: Status::CustodySealed,
                }),
                9,
                Err(()),
                12,
                Status::TimedOut,
                0,
            ),
            (Err(()), 11, Err(()), 12, Status::Failed, 0),
            (
                Ok(Reply {
                    epoch: 7,
                    status: Status::CustodySealed,
                }),
                99,
                Ok(crate::restart::Reply {
                    epoch: 7,
                    status: crate::restart::Status::CommandAcknowledged,
                }),
                99,
                Status::CommandAcknowledged,
                1,
            ),
            (
                Ok(Reply {
                    epoch: 7,
                    status: Status::CustodySealed,
                }),
                11,
                Ok(crate::restart::Reply {
                    epoch: 7,
                    status: crate::restart::Status::CommandAcknowledged,
                }),
                100,
                Status::TimedOut,
                1,
            ),
            (
                Ok(Reply {
                    epoch: 7,
                    status: Status::CustodySealed,
                }),
                11,
                Ok(crate::restart::Reply {
                    epoch: 8,
                    status: crate::restart::Status::CommandAcknowledged,
                }),
                12,
                Status::Invalid,
                1,
            ),
            (
                Ok(Reply {
                    epoch: 7,
                    status: Status::CustodySealed,
                }),
                11,
                Err(()),
                12,
                Status::Failed,
                1,
            ),
        ] {
            let resets = Rc::new(Cell::new(0));
            let drops = Rc::new(Cell::new(0));
            let mut c = Coordinator::new(Actuator {
                seal: Model {
                    now: 10,
                    after: seal_at,
                    reply: seal,
                    calls: Rc::new(Cell::new(0)),
                    drops: drops.clone(),
                },
                resets: resets.clone(),
                after,
                reply,
            });
            assert_eq!(c.run_after_seal(request()), status);
            assert_eq!(resets.get(), calls);
            assert_eq!(c.state(), State::Retained { epoch: 7 });
            assert_eq!(c.run_after_seal(request()), Status::Busy);
            assert_eq!(resets.get(), calls);
            drop(c);
            assert_eq!(drops.get(), 0);
        }
    }
    #[test]
    fn held_entry_does_not_invoke_an_actuator_even_if_test_backend_has_one() {
        let resets = Rc::new(Cell::new(0));
        let mut c = Coordinator::new(Actuator {
            seal: Model {
                now: 10,
                after: 11,
                reply: Ok(Reply {
                    epoch: 7,
                    status: Status::CustodySealed,
                }),
                calls: Rc::new(Cell::new(0)),
                drops: Rc::new(Cell::new(0)),
            },
            resets: resets.clone(),
            after: 12,
            reply: Err(()),
        });
        assert_eq!(c.run(request()), Status::ResetHeld);
        assert_eq!(resets.get(), 0);
        assert_eq!(c.run_after_seal(request()), Status::Busy);
        assert_eq!(resets.get(), 0);
    }
}
