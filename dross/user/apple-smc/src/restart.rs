// SPDX-License-Identifier: GPL-2.0-or-later
//! Fixed restart through the sole SMC owner. Linux 067c5c24 macsmc-reboot.c
//! writes MBSE=SMC_KEY(rest), then MBSE=SMC_KEY(phra). `rest` is only warning.
//! macsmc.h defines natural-order FourCC u32; macsmc.c copies its native bytes
//! to SRAM. On A64 LE the payloads are therefore `tser` and `arhp`.
//! Power-off follows the same driver: MBSE=SMC_KEY(offw) warns, MBSE=SMC_KEY(off1)
//! turns the machine off (`wffo`, `1ffo` in SRAM). No PMU/NVMEM, sleep, arbitrary
//! key or caller-selected payload exists.
use dross_rt::{Error, Handle, sys};
use powerd::restart::{self, Reply, Request, Route, Status};
pub fn profile_matches(chip: Option<u64>, board: Option<&str>) -> bool {
    chip == Some(0x8112) && board == Some("apple,j413")
}
const KEY: u32 = u32::from_be_bytes(*b"MBSE");
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Metadata,
    Warning,
    Restart,
    OffWarning,
    Off,
}
/// Which fixed sequence a request selects, by its route.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Restart,
    PowerOff,
}
impl Kind {
    const fn actions(self) -> [Action; 2] {
        match self {
            Self::Restart => [Action::Warning, Action::Restart],
            Self::PowerOff => [Action::OffWarning, Action::Off],
        }
    }
    pub const fn route(self) -> Route {
        match self {
            Self::Restart => Route::Smc,
            Self::PowerOff => Route::SmcOff,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Command(Action);
impl Command {
    pub const fn action(self) -> Action {
        self.0
    }
    pub const fn payload(self) -> Option<[u8; 4]> {
        match self.0 {
            Action::Metadata => None,
            Action::Warning => Some(u32::from_be_bytes(*b"rest").to_le_bytes()),
            Action::Restart => Some(u32::from_be_bytes(*b"phra").to_le_bytes()),
            Action::OffWarning => Some(u32::from_be_bytes(*b"offw").to_le_bytes()),
            Action::Off => Some(u32::from_be_bytes(*b"off1").to_le_bytes()),
        }
    }
    pub const fn message(self, id: u8) -> Option<u64> {
        if id >= 16 {
            return None;
        }
        let (op, size) = match self.0 {
            Action::Metadata => (0x13u64, 0),
            _ => (0x11u64, 4),
        };
        Some(((KEY as u64) << 32) | (size << 16) | ((id as u64) << 12) | op)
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
            _ if metadata.is_none() => Ok(Completion::Written),
            _ => Err(Fault::Metadata),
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
    Written,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Correlation,
    Firmware(u8),
    Metadata,
    Clock,
    Deadline,
}
pub trait Source {
    fn now(&mut self) -> u64;
    /// Actual adapter is serialized with every other SMC command. Uncertain
    /// transport must park the raw owner, not return to unrelated SMC work.
    fn transaction(&mut self, command: Command, deadline: u64) -> Result<Completion, Fault>;
    /// Linux's reboot notifier, between the warning and the final command: PMU
    /// boot_stage 0 (a clean shutdown) and shutdown_flag set only to power off;
    /// without the flag, off1 restarts. A source without the PMU returns Ok.
    fn pmu(&mut self, power_off: bool, deadline: u64) -> Result<(), Fault>;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Ready,
    Retained(Action),
}
pub struct Engine {
    state: State,
    last: u64,
}
impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}
impl Engine {
    pub const fn new() -> Self {
        Self {
            state: State::Ready,
            last: 0,
        }
    }
    pub const fn state(&self) -> State {
        self.state
    }
    fn clock(&mut self, source: &mut impl Source, deadline: u64) -> Result<(), Fault> {
        let now = source.now();
        if now < self.last {
            return Err(Fault::Clock);
        }
        self.last = now;
        if now >= deadline {
            return Err(Fault::Deadline);
        }
        Ok(())
    }
    pub fn run(&mut self, source: &mut impl Source, request: Request) -> Status {
        self.run_kind(source, request, Kind::Restart)
    }
    pub fn run_kind(&mut self, source: &mut impl Source, request: Request, kind: Kind) -> Status {
        if self.state != State::Ready {
            return Status::Busy;
        }
        let now = source.now();
        if request.epoch == 0
            || request.deadline == u64::MAX
            || request.deadline.saturating_sub(now) > restart::MAX_NS
        {
            return Status::Invalid;
        }
        self.last = now;
        // Terminal custody begins before the first command, including failed
        // metadata. No later GPIO/battery/radio/lid command or replay is safe.
        self.state = State::Retained(Action::Metadata);
        let result = (|| {
            self.clock(source, request.deadline)?;
            let metadata = source.transaction(Action::Metadata.command(), request.deadline)?;
            self.clock(source, request.deadline)?;
            let Completion::Metadata(info) = metadata else {
                return Err(Fault::Metadata);
            };
            // Extra dross admission guard: exact4 bytes and WRITABLE. The type
            // is not guessed or decoded: Linux writes the fixed FourCC u32.
            if info[0] != 4 || info[5] & 0x40 == 0 {
                return Err(Fault::Metadata);
            }
            for action in kind.actions() {
                if matches!(action, Action::Restart | Action::Off) {
                    self.clock(source, request.deadline)?;
                    source.pmu(kind == Kind::PowerOff, request.deadline)?;
                }
                self.state = State::Retained(action);
                self.clock(source, request.deadline)?;
                let completion = source.transaction(action.command(), request.deadline)?;
                self.clock(source, request.deadline)?;
                if completion != Completion::Written {
                    return Err(Fault::Metadata);
                }
            }
            Ok(())
        })();
        match result {
            Ok(()) => Status::CommandAcknowledged,
            Err(Fault::Metadata) => Status::Unsupported,
            Err(Fault::Clock | Fault::Deadline) => Status::TimedOut,
            Err(_) => Status::Hardware,
        }
    }
}
pub struct Service {
    channel: Option<Handle>,
    engine: Engine,
}
impl Service {
    pub fn new(channel: Handle) -> Result<Self, Error> {
        restart::check_channel(channel)?;
        Ok(Self {
            channel: Some(channel),
            engine: Engine::new(),
        })
    }
    pub const fn consumed(&self) -> bool {
        !matches!(self.engine.state(), State::Ready)
    }
    pub fn step(&mut self, source: &mut impl Source) {
        if self.consumed() {
            return;
        }
        let Some(channel) = self.channel else {
            return;
        };
        let mut bytes = [0; restart::REQUEST_BYTES];
        let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
        let request = match sys::channel_read(channel, &mut bytes, &mut handles, 0) {
            Err(Error::ShouldWait | Error::TimedOut) => return,
            Ok((n, h)) => {
                for handle in &handles[..h] {
                    let _ = sys::close(*handle);
                }
                let now = source.now();
                [Kind::Restart, Kind::PowerOff].into_iter().find_map(|kind| {
                    Request::decode(&bytes[..n], h, kind.route(), now).map(|r| (r, kind))
                })
            }
            Err(_) => None,
        };
        let Some((request, kind)) = request else {
            let _ = sys::close(channel);
            self.channel = None;
            return;
        };
        let status = self.engine.run_kind(source, request, kind);
        let _ = sys::channel_write(
            channel,
            &Reply {
                status,
                epoch: request.epoch,
            }
            .encode(kind.route()),
            &[],
        );
    }
}

#[cfg(test)]
mod tests;
