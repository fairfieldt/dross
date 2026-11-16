//! Private native app stop requests and external stopped-fault ownership.
#![no_std]
extern crate alloc;

use alloc::{format, string::String, vec::Vec};
use dross_rt::bootstrap::Bootstrap;
use dross_rt::deadline::{Deadline, Duration};
use dross_rt::fault::{Supervisor, dispatch::Route};
use dross_rt::launch::SpawnOptions;
use dross_rt::owned::{Channel, Message, OwnedHandle};
use dross_rt::{Error, sys};

pub mod servo_cohort;

pub const PROGRAM: &str = "oscar-native-supervisor";
pub const SESSION_CONTROL: &str = "session-control";
pub const APP_CONTROL: &str = "app-control";
pub const STOP: &[u8] = b"stop";
pub const STOP_MS: u64 = 15_000;

fn checked_channel(handle: OwnedHandle) -> Result<Channel, Error> {
    sys::channel_progress(handle.as_handle().as_raw())?;
    // SAFETY: the kernel operation proves this uniquely owned Channel's type.
    Ok(unsafe { Channel::from_raw(handle.into_raw()) })
}

/// Remove and adopt one uniquely named Channel attachment, proving kernel type.
/// Bootstrap records contain owned received slots; do not separately close them.
pub fn take_channel(boot: &mut Bootstrap, name: &str) -> Result<Channel, Error> {
    let index = boot
        .handles
        .iter()
        .position(|(key, _)| key == name)
        .ok_or(Error::NotFound)?;
    let raw = boot.handles[index].1;
    if boot
        .handles
        .iter()
        .enumerate()
        .any(|(at, (key, handle))| at != index && (key == name || *handle == raw))
    {
        return Err(Error::InvalidArgs);
    }
    boot.handles.swap_remove(index);
    // SAFETY: removal transfers the received slot's unique ownership.
    checked_channel(unsafe { OwnedHandle::from_raw(raw) })
}

/// The app stops on a private `stop` packet or its supervisor's disconnect.
/// The app sends no early ACK: its genuine exit is the cleanup proof.
pub struct AppControl {
    channel: Channel,
    stopped: bool,
}
impl AppControl {
    pub fn new(channel: Channel) -> Self {
        Self {
            channel,
            stopped: false,
        }
    }
    pub fn take(boot: &mut Bootstrap) -> Result<Self, Error> {
        take_channel(boot, APP_CONTROL).map(Self::new)
    }
    /// Poll alongside the app's ordinary bounded event loop. Malformed messages
    /// and unexpected attachments return an error; they never mean clean stop.
    pub fn poll(&mut self) -> Result<bool, Error> {
        if !self.stopped {
            self.stopped = poll_stop(&self.channel)?;
        }
        Ok(self.stopped)
    }
}

fn poll_stop(channel: &Channel) -> Result<bool, Error> {
    match channel.receive(Deadline::IMMEDIATE) {
        Ok(message) if message.bytes() == STOP && message.remaining_handles() == 0 => Ok(true),
        Ok(_) => Err(Error::InvalidArgs),
        Err(Error::PeerClosed) => Ok(true),
        Err(Error::ShouldWait | Error::TimedOut) => Ok(false),
        Err(error) => Err(error),
    }
}

struct Seed {
    handles: Vec<(String, OwnedHandle)>,
    values: Vec<(String, String)>,
}
impl Seed {
    fn new(boot: Bootstrap) -> Result<Self, Error> {
        let mut valid = true;
        for (index, (name, raw)) in boot.handles.iter().enumerate() {
            valid &= key(name)
                && !boot.handles[..index]
                    .iter()
                    .any(|(other, handle)| other == name || handle == raw);
        }
        if !valid {
            for (index, (_, raw)) in boot.handles.iter().enumerate() {
                if !boot.handles[..index]
                    .iter()
                    .any(|(_, handle)| handle == raw)
                {
                    let _ = sys::close(*raw);
                }
            }
            return Err(Error::InvalidArgs);
        }
        let handles = boot
            .handles
            .into_iter()
            .map(|(name, raw)| {
                // SAFETY: bootstrap owns distinct kernel-delivered slots.
                (name, unsafe { OwnedHandle::from_raw(raw) })
            })
            .collect();
        Ok(Self {
            handles,
            values: boot.values,
        })
    }
    fn take(&mut self, name: &str) -> Result<OwnedHandle, Error> {
        let index = self
            .handles
            .iter()
            .position(|(key, _)| key == name)
            .ok_or(Error::NotFound)?;
        Ok(self.handles.swap_remove(index).1)
    }
    fn value(&self, name: &str) -> Result<Option<&str>, Error> {
        let mut values = self.values.iter().filter(|(key, _)| key == name);
        let first = values.next().map(|(_, value)| value.as_str());
        if values.next().is_some() {
            return Err(Error::InvalidArgs);
        }
        Ok(first)
    }
}
fn key(value: &str) -> bool {
    !value.is_empty() && !value.chars().any(|c| c.is_control() || c.is_whitespace())
}
fn memory_grant(name: &str) -> bool {
    // The program's Vulkan driver module, which its GPU connection is useless without.
    name == dross_rt::protocol::gpu::VULKAN_DRIVER
        || ["font/", "asset/", "file/"]
            .iter()
            .any(|prefix| name.strip_prefix(prefix).is_some_and(key))
}
fn channel_grant(name: &str) -> bool {
    matches!(
        name,
        "window" | "files" | "network" | "network-tcp" | "resolver" | "console" | "gpu" | "microphone" | "picker"
    ) || name.strip_prefix("channel/").is_some_and(key)
}

#[derive(Clone, Copy, Debug)]
pub enum Failure {
    Handshake(Error),
    Control(Error),
    Stop(Error),
    Dispatch(Error),
    Wait(Error),
    ShutdownTimeout,
}
#[derive(Debug)]
pub struct Exit {
    pub child_status: i64,
    pub faults: u64,
    pub failure: Option<Failure>,
}
/// The status that asks the launcher to start the app again, on a fresh GPU connection: the app exits with it when
/// it lost its GPU and kept what it had open (the browser's session.rs), and the supervisor ends with it then and
/// when the app died of a fault, as a driver does on a lost GPU (results/apple-m2/servo-network/
/// hallow-gpu-recovery-slot: Mesa's BO creation failed, then a null dereference).
pub const START_AGAIN: i64 = 75;

impl Exit {
    pub fn clean(&self) -> bool {
        self.child_status == 0 && self.failure.is_none()
    }
    /// The status the supervisor ends with: START_AGAIN when the app asked for it or died of a fault, 1 for any
    /// other failure.
    pub fn status(&self) -> i32 {
        if self.failure.is_none() && (self.child_status == START_AGAIN || self.faults > 0) {
            START_AGAIN as i32
        } else {
            i32::from(!self.clean())
        }
    }
}

/// Own a real child and its private kernel fault route until verified exit.
/// Interactive lifetime requires an explicit `run-ms=0`; the default is finite.
/// A missed shutdown deadline ends the child, whose GPU memory the GPU service
/// keeps until it is idle. It never sends a success ACK while the child is alive.
pub fn supervise(boot: Bootstrap) -> Result<Exit, Error> {
    let mut seed = Seed::new(boot)?;
    let name = String::from(seed.value("child-name")?.ok_or(Error::NotFound)?);
    if name.is_empty() || name.len() > 64 || name.chars().any(char::is_control) {
        return Err(Error::InvalidArgs);
    }
    let run_ms = seed
        .value("run-ms")?
        .unwrap_or("30000")
        .parse::<u64>()
        .map_err(|_| Error::InvalidArgs)?;
    if run_ms > 300_000 {
        return Err(Error::InvalidArgs);
    }
    let control = checked_channel(seed.take(SESSION_CONTROL)?)?;
    let image = seed
        .take("child")?
        .try_into_memory()
        .map_err(|error| error.error)?;
    let (route, handler) = Channel::pair()?;
    let (app_control, child_control) = Channel::pair()?;
    let mut bootstrap = Message::try_from_bytes(
        format!("@native-fault\n@{APP_CONTROL}\nprogram {name}\n").as_bytes(),
    )?;
    bootstrap
        .try_push_handle(handler.into_untyped())
        .map_err(|error| error.error)?;
    bootstrap
        .try_push_handle(child_control.into_untyped())
        .map_err(|error| error.error)?;
    for (key, value) in &seed.values {
        if !self::key(key) || value.chars().any(char::is_control) {
            return Err(Error::InvalidArgs);
        }
        if !matches!(key.as_str(), "program" | "child-name" | "run-ms") {
            bootstrap.try_extend_bytes(format!("{key} {value}\n").as_bytes())?;
        }
    }
    for (name, handle) in seed.handles {
        let handle = if memory_grant(&name) {
            handle
                .try_into_memory()
                .map_err(|error| error.error)?
                .into_untyped()
        } else if channel_grant(&name) {
            checked_channel(handle)?.into_untyped()
        } else {
            // Unsupported authority is an error, not implicit inheritance.
            return Err(Error::AccessDenied);
        };
        bootstrap.try_extend_bytes(format!("@{name}\n").as_bytes())?;
        bootstrap
            .try_push_handle(handle)
            .map_err(|error| error.error)?;
    }
    let mut child =
        Supervisor::launch(image.as_handle(), &name, bootstrap, SpawnOptions::default())
            .map_err(|error| error.error)?;
    drop(image);
    let started = sys::clock();
    let handshake = Deadline::after_at(started, Duration::from_secs(5));
    let run_until =
        (run_ms != 0).then(|| Deadline::after_at(started, Duration::from_millis(run_ms)));
    let mut route = Route::new(route);
    let (mut ready, mut handshake_failed) = (false, false);
    let (mut stopping, mut stop_sent, mut stop_expired) = (None, false, false);
    let (mut failure, mut faults) = (None, 0);
    loop {
        match sys::process_wait(child.process().as_raw(), 0) {
            Ok(child_status) => {
                if !ready && failure.is_none() {
                    failure = Some(Failure::Handshake(Error::PeerClosed));
                }
                let exit = Exit {
                    child_status,
                    faults,
                    failure,
                };
                // ACK only after wait proves every child thread has exited.
                // No early child message can establish teardown or resource drain.
                let status = if exit.clean() { 0i64 } else { -1i64 };
                let _ =
                    sys::channel_write(control.as_handle().as_raw(), &status.to_le_bytes(), &[]);
                return Ok(exit);
            }
            Err(Error::ShouldWait | Error::TimedOut) => {}
            Err(error) => {
                failure.get_or_insert(Failure::Wait(error));
                stopping.get_or_insert_with(|| Deadline::from_now(Duration::from_millis(STOP_MS)));
            }
        }
        match poll_stop(&control) {
            Ok(true) => {
                stopping.get_or_insert_with(|| Deadline::from_now(Duration::from_millis(STOP_MS)));
            }
            Ok(false) => {}
            Err(error) => {
                failure.get_or_insert(Failure::Control(error));
                stopping.get_or_insert_with(|| Deadline::from_now(Duration::from_millis(STOP_MS)));
            }
        }
        if run_until.is_some_and(|until| until.has_elapsed()) {
            stopping.get_or_insert_with(|| Deadline::from_now(Duration::from_millis(STOP_MS)));
        }
        if !ready && !handshake_failed && handshake.has_elapsed() {
            failure.get_or_insert(Failure::Handshake(Error::TimedOut));
            handshake_failed = true;
            stopping.get_or_insert_with(|| Deadline::from_now(Duration::from_millis(STOP_MS)));
        }
        if let Some(until) = stopping {
            if !stop_sent {
                match sys::channel_write(app_control.as_handle().as_raw(), STOP, &[]) {
                    Ok(()) | Err(Error::PeerClosed) => stop_sent = true,
                    Err(Error::ShouldWait) => {}
                    Err(error) => {
                        failure.get_or_insert(Failure::Stop(error));
                    }
                }
            }
            if until.has_elapsed() && !stop_expired {
                failure.get_or_insert(Failure::ShutdownTimeout);
                stop_expired = true;
                // The GPU service, not the app, holds custody of its GPU memory, and releases it only once the
                // GPU is proven idle, so ending an app that won't stop frees nothing in use. Its window and its
                // grants go with it, and it can be started again.
                let ended = sys::process_terminate(child.process().as_raw(), -9);
                dross_rt::println!("native-supervisor: shutdown deadline; ending the app ({ended:?})");
            }
        }
        let poll = Deadline::from_now(Duration::from_millis(50));
        if !ready && !handshake_failed {
            let until =
                Deadline::at_monotonic_ns(poll.as_monotonic_ns().min(handshake.as_monotonic_ns()));
            match route.accept(until) {
                Ok(()) => {
                    ready = true;
                    dross_rt::println!("native-supervisor: handler route ready");
                }
                Err(Error::ShouldWait | Error::TimedOut) => {}
                Err(error) => {
                    failure.get_or_insert(Failure::Handshake(error));
                    handshake_failed = true;
                    stopping
                        .get_or_insert_with(|| Deadline::from_now(Duration::from_millis(STOP_MS)));
                }
            }
        } else {
            match child.next_fault(poll) {
                Ok(fault) => {
                    faults += 1;
                    if let Err(error) =
                        route.dispatch(fault, Deadline::from_now(Duration::from_secs(1)))
                    {
                        failure.get_or_insert(Failure::Dispatch(error));
                        stopping.get_or_insert_with(|| {
                            Deadline::from_now(Duration::from_millis(STOP_MS))
                        });
                    }
                }
                Err(Error::ShouldWait | Error::TimedOut) => {}
                Err(Error::PeerClosed) => dross_rt::thread::sleep(Duration::from_millis(5)),
                Err(error) => {
                    failure.get_or_insert(Failure::Dispatch(error));
                    stopping
                        .get_or_insert_with(|| Deadline::from_now(Duration::from_millis(STOP_MS)));
                    dross_rt::thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }
}
