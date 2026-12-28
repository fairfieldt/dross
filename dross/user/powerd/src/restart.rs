// SPDX-License-Identifier: GPL-2.0-or-later
//! Private, one-use terminal restart coordination. Public OPWR is unchanged.
//! A reply from SMC is command acknowledgement, never proof that reset occurred.
use core::mem::ManuallyDrop;
use dross_abi::rights;
use dross_rt::{Error, Handle, sys};

pub const REQUEST_BYTES: usize = 32;
pub const REPLY_BYTES: usize = 32;
pub const MAX_NS: u64 = 2_000_000_000;
/// Fixed-size diagnostic receipt without a userspace allocation/panic path.
/// LOG delivery is deferred and best effort; this is not a publication fence.
pub fn receipt(args: core::fmt::Arguments<'_>) {
    use core::fmt::Write;
    struct Buffer {
        bytes: [u8; 192],
        length: usize,
    }
    impl Write for Buffer {
        fn write_str(&mut self, text: &str) -> core::fmt::Result {
            let n = text.floor_char_boundary(self.bytes.len() - self.length);
            self.bytes[self.length..self.length + n].copy_from_slice(&text.as_bytes()[..n]);
            self.length += n;
            if n == text.len() { Ok(()) } else { Err(core::fmt::Error) }
        }
    }
    let mut buffer = Buffer { bytes: [0; 192], length: 0 };
    let _ = buffer.write_fmt(args);
    sys::log(core::str::from_utf8(&buffer.bytes[..buffer.length]).unwrap_or("terminal receipt unavailable"));
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Control,
    Inventory,
    Smc,
    /// powerd → SMC owner: the fixed power-off sequence.
    SmcOff,
    /// init → powerd at the end of a session, after the disks finished.
    SystemRestart,
    SystemOff,
    /// init → powerd for a root shell's `initctl reset`: the action named, whatever the session chose, and not
    /// after a session end (DRIVER-RESTART.md, "Init control").
    ForcedRestart,
    ForcedOff,
}
impl Route {
    const fn request(self) -> [u8; 4] {
        match self {
            Self::Control => *b"PRQ1",
            Self::Inventory => *b"PIQ1",
            Self::Smc => *b"SRQ1",
            Self::SmcOff => *b"SOQ1",
            Self::SystemRestart => *b"PSRQ",
            Self::SystemOff => *b"PSOQ",
            Self::ForcedRestart => *b"PFRQ",
            Self::ForcedOff => *b"PFOQ",
        }
    }
    const fn reply(self) -> [u8; 4] {
        match self {
            Self::Control => *b"PRP1",
            Self::Inventory => *b"PIP1",
            Self::Smc => *b"SRP1",
            Self::SmcOff => *b"SOP1",
            Self::SystemRestart => *b"PSRP",
            Self::SystemOff => *b"PSOP",
            Self::ForcedRestart => *b"PFRP",
            Self::ForcedOff => *b"PFOP",
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub epoch: u64,
    pub deadline: u64,
    /// The caller proved the storage drain complete before asking for this power action. A kernel backend must
    /// not certify a clean power-off when it is false (a failed drain or the session-deadline forcing path).
    pub drained: bool,
}
impl Request {
    pub fn encode(self, route: Route) -> [u8; REQUEST_BYTES] {
        let mut b = [0; REQUEST_BYTES];
        b[..4].copy_from_slice(&route.request());
        b[4] = u8::from(self.drained);
        b[8..16].copy_from_slice(&self.epoch.to_le_bytes());
        b[16..24].copy_from_slice(&self.deadline.to_le_bytes());
        b
    }
    pub fn decode(b: &[u8], attachments: usize, route: Route, now: u64) -> Option<Self> {
        if attachments != 0
            || b.len() != REQUEST_BYTES
            || b[..4] != route.request()
            || b[5..8] != [0; 3]
            || b[24..] != [0; 8]
        {
            return None;
        }
        let drained = match b[4] {
            0 => false,
            1 => true,
            _ => return None,
        };
        let value = Self {
            epoch: u64::from_le_bytes(b[8..16].try_into().ok()?),
            deadline: u64::from_le_bytes(b[16..24].try_into().ok()?),
            drained,
        };
        (value.epoch != 0 && valid_deadline(now, value.deadline)).then_some(value)
    }
}
pub fn valid_deadline(now: u64, deadline: u64) -> bool {
    deadline != u64::MAX && deadline > now && deadline - now <= MAX_NS
}
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    CommandAcknowledged = 0,
    Unsupported = -1,
    Busy = -2,
    Invalid = -3,
    TimedOut = -4,
    Hardware = -5,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reply {
    pub status: Status,
    pub epoch: u64,
}
impl Reply {
    pub fn encode(self, route: Route) -> [u8; REPLY_BYTES] {
        let mut b = [0; REPLY_BYTES];
        b[..4].copy_from_slice(&route.reply());
        b[4..8].copy_from_slice(&(self.status as i32).to_le_bytes());
        b[8..16].copy_from_slice(&self.epoch.to_le_bytes());
        b
    }
    pub fn decode(
        b: &[u8],
        attachments: usize,
        route: Route,
        request: Request,
        now: u64,
    ) -> Option<Self> {
        if attachments != 0
            || b.len() != REPLY_BYTES
            || b[..4] != route.reply()
            || b[8..16] != request.epoch.to_le_bytes()
            || b[16..] != [0; 16]
            || now >= request.deadline
        {
            return None;
        }
        let status = match i32::from_le_bytes(b[4..8].try_into().ok()?) {
            0 => Status::CommandAcknowledged,
            -1 => Status::Unsupported,
            -2 => Status::Busy,
            -3 => Status::Invalid,
            -4 => Status::TimedOut,
            -5 => Status::Hardware,
            _ => return None,
        };
        Some(Self {
            status,
            epoch: request.epoch,
        })
    }
}
pub fn check_channel(channel: Handle) -> Result<(), Error> {
    let mut info = [0u64; 6];
    sys::raw(
        dross_abi::sys::OBJECT_INFO,
        [channel.0 as u64, info.as_mut_ptr() as u64, 0, 0, 0, 0],
    )?;
    let needed = (rights::READ | rights::WRITE | rights::WAIT) as u64;
    if info[0] != 2 || info[1] & needed != needed {
        return Err(Error::AccessDenied);
    }
    Ok(())
}
/// No method accepts poweroff, raw keys, platform registers or a stop waiver.
pub trait Backend {
    type Error;
    fn now(&mut self) -> u64;
    /// The trusted supervisor seals further launches and proves its complete
    /// live inventory. Unsupported owners/mounts must refuse before SMC writes.
    fn seal(&mut self, request: Request) -> Result<Reply, Self::Error>;
    fn restart(&mut self, request: Request) -> Result<Reply, Self::Error>;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Inventory,
    Restart,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Ready,
    Retained { epoch: u64, stage: Stage },
}
#[derive(Debug, PartialEq, Eq)]
pub enum Failure<E> {
    Busy,
    Invalid,
    Clock,
    Deadline,
    Refused(Status),
    Reply,
    Backend(E),
}
/// Once inventory publication can occur, neither Drop nor a failed/late reply
/// frees either private owner endpoint. There is no retry, cancel or resume.
pub struct Coordinator<B: Backend> {
    backend: ManuallyDrop<B>,
    state: State,
    last: u64,
    extracted: bool,
}
impl<B: Backend> Coordinator<B> {
    pub fn new(backend: B) -> Self {
        Self {
            backend: ManuallyDrop::new(backend),
            state: State::Ready,
            last: 0,
            extracted: false,
        }
    }
    pub const fn state(&self) -> State {
        self.state
    }
    fn check(&mut self, request: Request) -> Result<(), Failure<B::Error>> {
        let now = self.backend.now();
        if now < self.last {
            return Err(Failure::Clock);
        }
        self.last = now;
        if now >= request.deadline {
            return Err(Failure::Deadline);
        }
        Ok(())
    }
    fn reply(&mut self, reply: Reply, request: Request) -> Result<(), Failure<B::Error>> {
        self.check(request)?;
        if reply.epoch != request.epoch {
            return Err(Failure::Reply);
        }
        if reply.status != Status::CommandAcknowledged {
            return Err(Failure::Refused(reply.status));
        }
        Ok(())
    }
    /// Success means only that the fixed final command replied. The caller must
    /// retain all state and wait for reset; it must never publish clean exit.
    pub fn run(&mut self, request: Request) -> Result<(), Failure<B::Error>> {
        if self.state != State::Ready {
            return Err(Failure::Busy);
        }
        let now = self.backend.now();
        if request.epoch == 0
            || request.deadline == u64::MAX
            || request.deadline.saturating_sub(now) > MAX_NS
        {
            return Err(Failure::Invalid);
        }
        self.last = now;
        self.state = State::Retained {
            epoch: request.epoch,
            stage: Stage::Inventory,
        };
        self.check(request)?;
        let reply = self.backend.seal(request).map_err(Failure::Backend)?;
        self.reply(reply, request)?;
        self.state = State::Retained {
            epoch: request.epoch,
            stage: Stage::Restart,
        };
        self.check(request)?;
        let reply = self.backend.restart(request).map_err(Failure::Backend)?;
        self.reply(reply, request)
    }
    pub fn into_backend(mut self) -> Result<B, Self> {
        if self.state != State::Ready {
            return Err(self);
        }
        self.extracted = true;
        Ok(unsafe { ManuallyDrop::take(&mut self.backend) })
    }
}
impl<B: Backend> Drop for Coordinator<B> {
    fn drop(&mut self) {
        if self.state == State::Ready && !self.extracted {
            unsafe {
                ManuallyDrop::drop(&mut self.backend);
            }
        }
    }
}
pub struct Native {
    inventory: Handle,
    smc: Handle,
}
impl Native {
    /// Both ends are uniquely owned private bootstrap entries. Neither is a
    /// Directory status/control connection or a forwarded application handle.
    pub fn new(inventory: Handle, smc: Handle) -> Result<Self, Error> {
        check_channel(inventory)?;
        check_channel(smc)?;
        Ok(Self { inventory, smc })
    }
    fn call(&mut self, channel: Handle, route: Route, request: Request) -> Result<Reply, Error> {
        let before = sys::clock();
        if !valid_deadline(before, request.deadline) {
            return Err(Error::TimedOut);
        }
        sys::channel_write(channel, &request.encode(route), &[])?;
        let after_send = sys::clock();
        if after_send < before || after_send >= request.deadline {
            return Err(Error::TimedOut);
        }
        let mut bytes = [0; REPLY_BYTES];
        let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
        let (n, h) = sys::channel_read(channel, &mut bytes, &mut handles, request.deadline)?;
        for handle in &handles[..h] {
            let _ = sys::close(*handle);
        }
        let now = sys::clock();
        if now < after_send {
            return Err(Error::TimedOut);
        }
        Reply::decode(&bytes[..n], h, route, request, now).ok_or(Error::InvalidArgs)
    }
}
impl Drop for Native {
    fn drop(&mut self) {
        let _ = sys::close(self.inventory);
        let _ = sys::close(self.smc);
    }
}
impl Backend for Native {
    type Error = Error;
    fn now(&mut self) -> u64 {
        sys::clock()
    }
    fn seal(&mut self, r: Request) -> Result<Reply, Error> {
        self.call(self.inventory, Route::Inventory, r)
    }
    fn restart(&mut self, r: Request) -> Result<Reply, Error> {
        self.call(self.smc, Route::Smc, r)
    }
}
/// One private supervisor control. A malformed message closes only this end;
/// a consumed valid request permanently retains the complete backend.
pub struct Service {
    control: Option<Handle>,
    coordinator: Coordinator<Native>,
}
impl Service {
    pub fn new(control: Handle, inventory: Handle, smc: Handle) -> Result<Self, Error> {
        check_channel(control)?;
        Ok(Self {
            control: Some(control),
            coordinator: Coordinator::new(Native::new(inventory, smc)?),
        })
    }
    pub fn consumed(&self) -> bool {
        self.coordinator.state() != State::Ready
    }
    pub fn step(&mut self) {
        if self.consumed() {
            return;
        }
        let Some(channel) = self.control else {
            return;
        };
        let mut bytes = [0; REQUEST_BYTES];
        let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
        let request = match sys::channel_read(channel, &mut bytes, &mut handles, 0) {
            Err(Error::TimedOut | Error::ShouldWait) => return,
            Ok((n, h)) => {
                for handle in &handles[..h] {
                    let _ = sys::close(*handle);
                }
                Request::decode(&bytes[..n], h, Route::Control, sys::clock())
            }
            Err(_) => None,
        };
        let Some(request) = request else {
            sys::log("powerd: terminal control invalid request or peer closed");
            let _ = sys::close(channel);
            self.control = None;
            return;
        };
        let status = match self.coordinator.run(request) {
            Ok(()) => Status::CommandAcknowledged,
            Err(Failure::Refused(status)) => status,
            Err(Failure::Busy) => Status::Busy,
            Err(Failure::Invalid | Failure::Reply) => Status::Invalid,
            Err(Failure::Deadline | Failure::Clock) => Status::TimedOut,
            Err(Failure::Backend(_)) => Status::Hardware,
        };
        receipt(format_args!("powerd: terminal status={status:?} epoch={}", request.epoch));
        let _ = sys::channel_write(
            channel,
            &Reply {
                status,
                epoch: request.epoch,
            }
            .encode(Route::Control),
            &[],
        );
    }
}

#[cfg(test)]
mod tests;
