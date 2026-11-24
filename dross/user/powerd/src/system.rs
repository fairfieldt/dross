// SPDX-License-Identifier: GPL-2.0-or-later
//! Restart or power off at the end of a session. init finishes applications and
//! disks first, then sends one request on its private `system` channel; powerd
//! asks the platform backend (on Apple, the sole SMC owner) for the fixed
//! sequence. An acknowledgement means the commands were accepted, not that the
//! machine stopped: init keeps its kernel fallback.
//! If init hasn't asked within SESSION_END_NS of powerd ending the session (applications or disks that never
//! finish), powerd asks the platform owner itself, without the unmount: a session end never hangs.
//!
//! A second channel, `system/initctl`, carries a root shell's `initctl reset` from init's control thread: the
//! same one request per boot, on the forced routes, and the action it names runs whatever the session chose.
//! Each tick takes a forced request first, then the overdue bound, then init's session-end request; whichever
//! runs first takes the one request, and the others get none (powerd parks), so they never both reach the SMC.
use crate::restart::{Reply, Request, Route, Status, check_channel, receipt, REQUEST_BYTES, REPLY_BYTES};
use dross_rt::{Error, Handle, sys};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Restart,
    PowerOff,
}
impl Action {
    /// The session-ending display and init's kernel-owned session route use the same action words.
    pub const fn session_word(self) -> &'static [u8] {
        match self {
            Self::Restart => b"restart",
            Self::PowerOff => b"off",
        }
    }
    pub const fn route(self) -> Route {
        match self {
            Self::Restart => Route::SystemRestart,
            Self::PowerOff => Route::SystemOff,
        }
    }
    /// The route of a forced request (`initctl reset`) for this action.
    pub const fn forced_route(self) -> Route {
        match self {
            Self::Restart => Route::ForcedRestart,
            Self::PowerOff => Route::ForcedOff,
        }
    }
    /// The platform backend's route for the same action.
    pub const fn backend_route(self) -> Route {
        match self {
            Self::Restart => Route::Smc,
            Self::PowerOff => Route::SmcOff,
        }
    }
}
/// A request from init, with the action its route names.
pub fn decode(bytes: &[u8], attachments: usize, now: u64) -> Option<(Action, Request)> {
    [Action::Restart, Action::PowerOff]
        .into_iter()
        .find_map(|action| Request::decode(bytes, attachments, action.route(), now).map(|r| (action, r)))
}
/// A forced request from init's control thread, with the action its route names.
pub fn decode_forced(bytes: &[u8], attachments: usize, now: u64) -> Option<(Action, Request)> {
    [Action::Restart, Action::PowerOff]
        .into_iter()
        .find_map(|action| Request::decode(bytes, attachments, action.forced_route(), now).map(|r| (action, r)))
}

pub trait Backend {
    fn now(&mut self) -> u64;
    /// One call to the platform owner within `request.deadline`.
    fn call(&mut self, action: Action, request: Request) -> Result<Reply, Error>;
}
/// One request per boot. Once a request is taken, nothing else is sent.
#[derive(Default)]
pub struct Engine {
    taken: bool,
}
impl Engine {
    pub const fn new() -> Self {
        Self { taken: false }
    }
    pub const fn taken(&self) -> bool {
        self.taken
    }
    pub fn run(&mut self, backend: &mut impl Backend, action: Action, request: Request) -> Status {
        if self.taken {
            return Status::Busy;
        }
        self.taken = true;
        let start = backend.now();
        if start >= request.deadline {
            return Status::TimedOut;
        }
        match backend.call(action, request) {
            Ok(reply) if reply.epoch == request.epoch => reply.status,
            Ok(_) => Status::Invalid,
            Err(Error::TimedOut | Error::ShouldWait) => Status::TimedOut,
            Err(Error::InvalidArgs) => Status::Invalid,
            Err(_) => Status::Hardware,
        }
    }
}

pub struct Native {
    smc: Handle,
}
impl Native {
    pub fn new(smc: Handle) -> Result<Self, Error> {
        check_channel(smc)?;
        Ok(Self { smc })
    }
}
impl Backend for Native {
    fn now(&mut self) -> u64 {
        sys::clock()
    }
    fn call(&mut self, action: Action, request: Request) -> Result<Reply, Error> {
        let route = action.backend_route();
        sys::channel_write(self.smc, &request.encode(route), &[])?;
        let mut bytes = [0; REPLY_BYTES];
        let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
        let (n, h) = sys::channel_read(self.smc, &mut bytes, &mut handles, request.deadline)?;
        for handle in &handles[..h] {
            let _ = sys::close(*handle);
        }
        Reply::decode(&bytes[..n], h, route, request, sys::clock()).ok_or(Error::InvalidArgs)
    }
}

/// Where no platform owner restarts or powers off the machine (x86 today; its ACPI owner is to come), the kernel
/// does, through a System grant (`system-reset`): the same calls unixd's reboot made before powerd. They return only
/// if refused.
pub struct Kernel {
    system: Handle,
}
impl Backend for Kernel {
    fn now(&mut self) -> u64 {
        sys::clock()
    }
    fn call(&mut self, action: Action, _request: Request) -> Result<Reply, Error> {
        receipt(format_args!("powerd: {action:?} through the kernel"));
        match action {
            Action::Restart => sys::system_reset(self.system, dross_rt::abi::restart::NORMAL).and(Err(Error::NoResources)),
            Action::PowerOff => sys::system_power_off_now(self.system),
        }
    }
}
/// The platform backend a Service asks.
enum Platform {
    Native(Native),
    Kernel(Kernel),
}
impl Backend for Platform {
    fn now(&mut self) -> u64 {
        sys::clock()
    }
    fn call(&mut self, action: Action, request: Request) -> Result<Reply, Error> {
        match self {
            Self::Native(native) => native.call(action, request),
            Self::Kernel(kernel) => kernel.call(action, request),
        }
    }
}

/// How long init has, from powerd ending the session, to finish it and ask for the platform action.
pub const SESSION_END_NS: u64 = 60_000_000_000;
pub struct Service {
    control: Option<Handle>,
    /// `system/initctl`: init's control thread, for `initctl reset`.
    forced: Option<Handle>,
    backend: Platform,
    engine: Engine,
    chosen: Option<Action>,
    /// When powerd stops waiting for init and acts itself.
    overdue: Option<u64>,
}
impl Service {
    /// At least one of `control` (the session end's) and `forced` (`initctl reset`'s) is given.
    pub fn new(control: Option<Handle>, forced: Option<Handle>, smc: Handle) -> Result<Self, Error> {
        Self::with(control, forced, Platform::Native(Native::new(smc)?))
    }
    /// The same, with the kernel restarting or powering off (`system`: a System grant).
    pub fn with_kernel(control: Option<Handle>, forced: Option<Handle>, system: Handle) -> Result<Self, Error> {
        Self::with(control, forced, Platform::Kernel(Kernel { system }))
    }
    fn with(control: Option<Handle>, forced: Option<Handle>, backend: Platform) -> Result<Self, Error> {
        if control.is_none() && forced.is_none() {
            return Err(Error::InvalidArgs);
        }
        for channel in control.iter().chain(forced.iter()) {
            check_channel(*channel)?;
        }
        Ok(Self { control, forced, backend, engine: Engine::new(), chosen: None, overdue: None })
    }
    /// The user's choice as powerd ends the session; it replaces init's configured action (not a forced one), and
    /// starts the SESSION_END_NS bound.
    pub fn choose(&mut self, action: Action) {
        self.chosen = Some(action);
        self.overdue.get_or_insert(sys::clock().saturating_add(SESSION_END_NS));
    }
    /// After a request, powerd sends nothing more to the platform owner.
    pub const fn taken(&self) -> bool {
        self.engine.taken()
    }
    pub fn step(&mut self) {
        if self.taken() {
            return;
        }
        // A forced request first: it is what a root shell asks for when the session end is stuck.
        if let Some(channel) = self.forced {
            match read(channel, decode_forced) {
                Read::Nothing => {}
                Read::Invalid => {
                    sys::log("powerd: forced system request invalid or init closed its end");
                    let _ = sys::close(channel);
                    self.forced = None;
                }
                Read::Request(action, request) => {
                    let status = self.engine.run(&mut self.backend, action, request);
                    receipt(format_args!("powerd: forced {action:?} status={status:?}"));
                    let _ = sys::channel_write(channel, &Reply { status, epoch: request.epoch }.encode(action.forced_route()), &[]);
                    return;
                }
            }
        }
        // Then the session end's bound: init never asked.
        let now = sys::clock();
        if let Some(action) = self.chosen.filter(|_| self.overdue.is_some_and(|at| now >= at)) {
            let request = Request { epoch: now.max(1), deadline: now.saturating_add(1_900_000_000) };
            receipt(format_args!("powerd: session deadline expired; forcing {action:?} with incomplete drain"));
            let status = self.engine.run(&mut self.backend, action, request);
            receipt(format_args!("powerd: {action:?} status={status:?}"));
            return;
        }
        let Some(channel) = self.control else {
            return;
        };
        match read(channel, decode) {
            Read::Nothing => {}
            Read::Invalid => {
                sys::log("powerd: system request invalid or init closed its end");
                let _ = sys::close(channel);
                self.control = None;
            }
            Read::Request(action, request) => {
                let run = self.chosen.unwrap_or(action);
                let status = self.engine.run(&mut self.backend, run, request);
                receipt(format_args!("powerd: {run:?} status={status:?}"));
                let _ = sys::channel_write(channel, &Reply { status, epoch: request.epoch }.encode(action.route()), &[]);
            }
        }
    }
}

enum Read {
    Nothing,
    Invalid,
    Request(Action, Request),
}
/// One request from init on `channel`, if one is waiting.
fn read(channel: Handle, decode: fn(&[u8], usize, u64) -> Option<(Action, Request)>) -> Read {
    let mut bytes = [0; REQUEST_BYTES];
    let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
    match sys::channel_read(channel, &mut bytes, &mut handles, 0) {
        Err(Error::TimedOut | Error::ShouldWait) => Read::Nothing,
        Ok((n, h)) => {
            for handle in &handles[..h] {
                let _ = sys::close(*handle);
            }
            decode(&bytes[..n], h, sys::clock()).map_or(Read::Invalid, |(action, request)| Read::Request(action, request))
        }
        Err(_) => Read::Invalid,
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;
    struct Model {
        now: u64,
        calls: Vec<(Action, Request)>,
        reply: Result<Reply, Error>,
    }
    impl Backend for Model {
        fn now(&mut self) -> u64 {
            self.now
        }
        fn call(&mut self, action: Action, request: Request) -> Result<Reply, Error> {
            self.calls.push((action, request));
            self.reply
        }
    }
    const R: Request = Request { epoch: 9, deadline: 1_000 };
    fn model(reply: Result<Reply, Error>) -> Model {
        Model { now: 10, calls: Vec::new(), reply }
    }
    #[test]
    fn routes_select_the_action_and_nothing_else_decodes() {
        assert_eq!(decode(&R.encode(Route::SystemRestart), 0, 10), Some((Action::Restart, R)));
        assert_eq!(decode(&R.encode(Route::SystemOff), 0, 10), Some((Action::PowerOff, R)));
        for route in [Route::Control, Route::Inventory, Route::Smc, Route::SmcOff] {
            assert_eq!(decode(&R.encode(route), 0, 10), None);
        }
        assert_eq!(decode(&R.encode(Route::SystemOff), 1, 10), None);
        assert_eq!(decode(&R.encode(Route::SystemOff), 0, 1_000), None);
        assert_eq!(Action::Restart.backend_route(), Route::Smc);
        assert_eq!(Action::PowerOff.backend_route(), Route::SmcOff);
    }
    #[test]
    fn forced_routes_are_their_own() {
        assert_eq!(decode_forced(&R.encode(Route::ForcedRestart), 0, 10), Some((Action::Restart, R)));
        assert_eq!(decode_forced(&R.encode(Route::ForcedOff), 0, 10), Some((Action::PowerOff, R)));
        for route in [Route::SystemRestart, Route::SystemOff, Route::Smc, Route::Control] {
            assert_eq!(decode_forced(&R.encode(route), 0, 10), None);
        }
        assert_eq!(decode(&R.encode(Route::ForcedRestart), 0, 10), None);
        assert_eq!(decode_forced(&R.encode(Route::ForcedRestart), 1, 10), None);
    }
    #[test]
    fn one_request_reaches_the_backend_and_its_status_returns() {
        let mut m = model(Ok(Reply { status: Status::CommandAcknowledged, epoch: 9 }));
        let mut e = Engine::new();
        assert_eq!(e.run(&mut m, Action::PowerOff, R), Status::CommandAcknowledged);
        assert_eq!(e.run(&mut m, Action::Restart, R), Status::Busy);
        assert_eq!(m.calls, [(Action::PowerOff, R)]);
    }
    #[test]
    fn failures_map_to_statuses() {
        for (reply, status) in [
            (Ok(Reply { status: Status::Unsupported, epoch: 9 }), Status::Unsupported),
            (Ok(Reply { status: Status::CommandAcknowledged, epoch: 8 }), Status::Invalid),
            (Err(Error::TimedOut), Status::TimedOut),
            (Err(Error::InvalidArgs), Status::Invalid),
            (Err(Error::PeerClosed), Status::Hardware),
        ] {
            assert_eq!(Engine::new().run(&mut model(reply), Action::Restart, R), status);
        }
        let mut late = model(Err(Error::TimedOut));
        late.now = 1_000;
        assert_eq!(Engine::new().run(&mut late, Action::Restart, R), Status::TimedOut);
        assert!(late.calls.is_empty());
    }
}
