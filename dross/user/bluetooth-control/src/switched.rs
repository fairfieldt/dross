//! A controller whose supply the platform switches and whose transport says when it comes and
//! goes: the VAIO C1MSX's module, powered through the SPIC (acpid's `BTS1`) and set up by usbd when
//! it appears on the bus. SetPower ends at the switch. Status says On only once the controller has
//! arrived and started, and Off once it has left (or, if it never leaves, once the switch says so,
//! with a note). Every wait is bounded. While off, no host state exists: [`HostBackend`] is made
//! when the controller arrives and dropped before its supply is cut.
//!
//! Without a switch (a dongle on a powered port) the controller is on whenever it is there, and
//! SetPower only starts or resets the host, as [`HostBackend`] does on its own.
use crate::host::{HostBackend, Link, Notice};
use crate::{service::Backend, *};
use alloc::vec::Vec;
use bt_host::host::DiscoveryConfig;

/// The supply switch: acpid's `bluetooth` channel on the VAIO.
pub trait Switch {
    /// Sends one request: `Some(on)` to switch, `None` to ask the state. False if it could not be
    /// sent; the request's bound then reports it.
    fn request(&mut self, on: Option<bool>) -> bool;
    /// The answer to the request, once it has come: the supply's state, or a refusal's code.
    fn answer(&mut self) -> Option<core::result::Result<bool, i32>>;
}

/// A link whose controller comes and goes (usbd's HCI link: Info and Gone).
pub trait Removable: Link {
    /// The next arrival (true) or departure (false) since the last call, oldest first.
    fn presence(&mut self) -> Option<bool>;
    /// Asks whether a controller is there now; the answer comes as a presence.
    fn query(&mut self);
}

/// From a switch request to its answer.
pub const SWITCH_NS: u64 = 2_000_000_000;
/// From the first question, at start, to its answer. A platform's switch may answer only once its
/// firmware is up (the VAIO's acpid: after init hands USB over and ACPI mode is entered).
pub const ASK_NS: u64 = 60_000_000_000;
/// From the supply's answer to the controller arriving. USB needs power-up, debounce and
/// enumeration; the C1MSX's module takes about a second.
pub const ARRIVAL_NS: u64 = 10_000_000_000;
/// From the supply's answer to the controller leaving.
pub const LEAVE_NS: u64 = 5_000_000_000;
/// From the controller arriving to the host's start-up finishing (several command bounds).
pub const START_NS: u64 = 10_000_000_000;

/// What happened, for the owner's log. No address, name or key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Note {
    /// The switch answered: the supply is on or off.
    Supply(bool),
    /// The switch refused (its code), or did not answer in time (None).
    SwitchFailed(Option<i32>),
    /// The controller arrived (true) or left (false).
    Present(bool),
    /// The supply came on but no controller arrived within [`ARRIVAL_NS`]: switched off again.
    NoArrival,
    /// The controller arrived but its start-up did not finish within [`START_NS`]: switched off.
    NoStart,
    /// The supply went off but the controller was still there after [`LEAVE_NS`].
    DidNotLeave,
    /// The controller left while on; it gets [`ARRIVAL_NS`] to come back.
    Lost,
    /// The host's own notices: start-up's versions and buffers, discoveries, failures.
    Host(Notice),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// The first answers (the switch's state, the transport's presence) are awaited.
    Asking { deadline: u64 },
    Off,
    /// A request to switch the supply is out.
    Switching { on: bool, deadline: u64 },
    /// The supply is on; the controller is awaited.
    Arriving { deadline: u64 },
    /// The controller is there and the host drives it (starting until it says Ready).
    Running { deadline: u64 },
    /// The supply is off; the controller's leaving is awaited.
    Leaving { deadline: u64 },
}

enum Body<T: Removable> {
    Idle(T),
    Host(HostBackend<T>),
    /// Only while one becomes the other.
    Moving,
}

pub struct Switched<T: Removable, S: Switch> {
    kind: BackendKind,
    switch: Option<S>,
    body: Body<T>,
    phase: Phase,
    /// What SetPower last asked for; None before any.
    want: Option<bool>,
    present: bool,
    /// The address the host learnt, kept while off.
    address: Option<[u8; 6]>,
    discovery: DiscoveryConfig,
    notes: Vec<Note>,
    classic_store: Option<crate::classic_input::Storage>,
}

impl<T: Removable, S: Switch> Switched<T, S> {
    /// Asks the switch and the transport what is there. The supply is left as it is: off at boot
    /// unless the platform says otherwise.
    pub fn new(mut transport: T, switch: Option<S>, kind: BackendKind, now: u64) -> Self {
        transport.query();
        let mut s = Self {
            kind,
            switch,
            body: Body::Idle(transport),
            phase: Phase::Off,
            want: None,
            present: false,
            address: None,
            discovery: DiscoveryConfig::new(),
            notes: Vec::new(), classic_store:None,
        };
        if let Some(switch) = s.switch.as_mut() {
            switch.request(None);
            s.phase = Phase::Asking { deadline: now.saturating_add(ASK_NS) };
        }
        s
    }

    /// Discoveries run with `config` (see [`HostBackend::with_discovery`]).
    pub fn with_discovery(mut self, config: DiscoveryConfig) -> Self {
        self.discovery = config;
        self
    }

    pub fn with_classic_input(mut self, store:crate::classic_input::Storage)->Self{self.classic_store=Some(store);self}

    pub fn notes(&mut self) -> Vec<Note> {
        core::mem::take(&mut self.notes)
    }

    /// True while something is awaited, so the owner polls sooner.
    pub fn busy(&self) -> bool {
        match (&self.phase, &self.body) {
            (Phase::Off, _) => false,
            (Phase::Running { .. }, Body::Host(h)) => h.busy(),
            _ => true,
        }
    }

    /// The host while the controller is there, for the owner's input and store.
    pub fn host(&mut self) -> Option<&mut HostBackend<T>> {
        match &mut self.body {
            Body::Host(h) => Some(h),
            _ => None,
        }
    }

    /// The transport, wherever it is now (with the host or idle).
    pub fn transport(&mut self) -> Option<&mut T> {
        match &mut self.body {
            Body::Idle(t) => Some(t),
            Body::Host(h) => Some(h.link()),
            Body::Moving => None,
        }
    }

    fn start_host(&mut self, now: u64) {
        self.stop_host();
        if let Body::Idle(t) = core::mem::replace(&mut self.body, Body::Moving) {
            let mut h=HostBackend::new(t, self.kind, self.address).with_discovery(self.discovery);
            h.classic_store=self.classic_store.clone();
            self.body = Body::Host(h);
        }
        self.phase = Phase::Running { deadline: now.saturating_add(START_NS) };
    }

    fn stop_host(&mut self) {
        self.body = match core::mem::replace(&mut self.body, Body::Moving) {
            Body::Host(h) => {
                if self.address.is_none() {
                    self.address = h.address();
                }
                Body::Idle(h.into_link())
            }
            other => other,
        };
    }

    fn switch_to(&mut self, on: bool, now: u64) {
        // An unsent request is caught by its bound like an unanswered one.
        if let Some(switch) = self.switch.as_mut() {
            switch.request(Some(on));
        }
        self.phase = Phase::Switching { on, deadline: now.saturating_add(SWITCH_NS) };
    }

    /// The supply is `on` now, as the switch says.
    fn supply(&mut self, on: bool, now: u64) {
        self.notes.push(Note::Supply(on));
        self.phase = match (on, self.present) {
            (true, true) => {
                self.start_host(now);
                return;
            }
            (true, false) => Phase::Arriving { deadline: now.saturating_add(ARRIVAL_NS) },
            (false, true) => Phase::Leaving { deadline: now.saturating_add(LEAVE_NS) },
            (false, false) => Phase::Off,
        };
    }

    fn on_presence(&mut self, here: bool, now: u64) {
        let was = self.present;
        self.present = here;
        if here || was {
            self.notes.push(Note::Present(here));
        }
        match (self.phase, here) {
            // Every arrival is a new controller session: the host starts over.
            (Phase::Arriving { .. } | Phase::Running { .. }, true) => self.start_host(now),
            (Phase::Running { .. }, false) => {
                self.stop_host();
                self.notes.push(Note::Lost);
                self.phase = Phase::Arriving { deadline: now.saturating_add(ARRIVAL_NS) };
            }
            (Phase::Leaving { .. }, false) => self.phase = Phase::Off,
            // Without a switch the controller is on whenever it is there.
            (Phase::Off, true) if self.switch.is_none() => self.start_host(now),
            _ => {}
        }
    }

    /// Takes the switch's answers and the transport's news, drives the host, enforces the bounds
    /// and acts on what SetPower asked. `now` is monotonic ns.
    pub fn poll(&mut self, now: u64) {
        while let Some(answer) = self.switch.as_mut().and_then(S::answer) {
            match (self.phase, answer) {
                (Phase::Asking { .. } | Phase::Switching { .. }, Ok(on)) => self.supply(on, now),
                (Phase::Asking { .. } | Phase::Switching { .. }, Err(code)) => {
                    self.notes.push(Note::SwitchFailed(Some(code)));
                    self.want = None;
                    self.stop_host();
                    self.phase = Phase::Off;
                }
                // An answer nothing waits for (after its bound passed).
                _ => {}
            }
        }
        while let Some(here) = self.transport().and_then(T::presence) {
            self.on_presence(here, now);
        }
        if let Body::Host(h) = &mut self.body {
            h.poll(now);
            for notice in h.notices() {
                self.notes.push(Note::Host(notice));
            }
            if let Some(address) = h.address() {
                self.address = Some(address);
            }
        }
        // Start-up's bound runs while the host is not on: at arrival, and again if it breaks and
        // starts over.
        if let Phase::Running { deadline } = self.phase {
            let on = self.host_power() == Power::On;
            if on && deadline != u64::MAX {
                self.phase = Phase::Running { deadline: u64::MAX };
            } else if !on && deadline == u64::MAX {
                self.phase = Phase::Running { deadline: now.saturating_add(START_NS) };
            }
        }
        self.bounds(now);
        self.act(now);
    }

    fn bounds(&mut self, now: u64) {
        match self.phase {
            Phase::Asking { deadline } | Phase::Switching { deadline, .. } if now >= deadline => {
                self.notes.push(Note::SwitchFailed(None));
                self.want = None;
                self.stop_host();
                self.phase = Phase::Off;
            }
            Phase::Arriving { deadline } if now >= deadline => {
                self.notes.push(Note::NoArrival);
                self.want = Some(false);
                self.switch_or_off(now);
            }
            Phase::Running { deadline } if now >= deadline => {
                self.notes.push(Note::NoStart);
                self.want = Some(false);
                self.stop_host();
                self.switch_or_off(now);
            }
            Phase::Leaving { deadline } if now >= deadline => {
                self.notes.push(Note::DidNotLeave);
                self.phase = Phase::Off;
            }
            _ => {}
        }
    }

    fn switch_or_off(&mut self, now: u64) {
        if self.switch.is_some() {
            self.switch_to(false, now);
        } else {
            self.phase = Phase::Off;
        }
    }

    /// Moves towards what SetPower asked once nothing else is awaited.
    fn act(&mut self, now: u64) {
        if self.switch.is_none() {
            return;
        }
        match (self.want, self.phase) {
            (Some(true), Phase::Off) => self.switch_to(true, now),
            (Some(false), Phase::Running { .. } | Phase::Arriving { .. }) => {
                // The host goes first: nothing is sent to a controller losing its supply.
                self.stop_host();
                self.switch_to(false, now);
            }
            _ => {}
        }
    }

    fn host_power(&self) -> Power {
        match &self.body {
            Body::Host(h) => h.power(),
            _ => Power::Unknown,
        }
    }
}

impl<T: Removable, S: Switch> Backend for Switched<T, S> {
    fn description(&self) -> Description {
        let power = if self.switch.is_some() { operation::POWER } else { 0 };
        match (&self.body, self.phase) {
            (Body::Host(h), Phase::Running { .. }) if h.power() == Power::On => {
                let d = h.description();
                Description { operations: d.operations | power, ..d }
            }
            // The switch is what can be done: Settings shows Off and Turn on.
            _ => Description {
                backend: self.kind,
                readiness: if self.switch.is_some() { Readiness::Ready } else { Readiness::Unavailable },
                operations: power,
                transports: 0,
            },
        }
    }
    fn power(&self) -> Power {
        match self.phase {
            Phase::Off => Power::Off,
            Phase::Running { .. } => self.host_power(),
            _ => Power::Unknown,
        }
    }
    fn address(&self) -> Option<[u8; 6]> {
        match &self.body {
            Body::Host(h) => h.address().or(self.address),
            _ => self.address,
        }
    }
    fn set_power(&mut self, on: bool, now: u64) -> Result<()> {
        if self.switch.is_none() {
            return match &mut self.body {
                Body::Host(h) => h.set_power(on, now),
                _ => Err(Error::Unavailable),
            };
        }
        self.want = Some(on);
        self.act(now);
        Ok(())
    }
    fn start_discovery(&mut self, now: u64) -> Result<()> {
        match &mut self.body {
            Body::Host(h) if self.phase != Phase::Off => h.start_discovery(now),
            _ => Err(Error::BadState),
        }
    }
    fn discovery(&self) -> (DiscoveryState, &[Device]) {
        match &self.body {
            Body::Host(h) => h.discovery(),
            _ => (DiscoveryState::Idle, &[]),
        }
    }
    fn pair(&mut self, id: DeviceId, now: u64) -> Result<()> {
        match &mut self.body {
            Body::Host(h) => h.pair(id, now),
            _ => Err(Error::BadState),
        }
    }
    fn pairing(&self) -> Pairing {
        match &self.body {
            Body::Host(h) => h.pairing(),
            _ => Pairing::IDLE,
        }
    }
    fn confirm(&mut self, accept: bool, now: u64) -> Result<()> {
        match &mut self.body {
            Body::Host(h) => h.confirm(accept, now),
            _ => Err(Error::BadState),
        }
    }
    fn connect(&mut self, id: DeviceId, now: u64) -> Result<()> {
        match &mut self.body {
            Body::Host(h) => h.connect(id, now),
            _ => Err(Error::BadState),
        }
    }
    fn disconnect(&mut self, id: DeviceId, now: u64) -> Result<()> {
        match &mut self.body {
            Body::Host(h) => h.disconnect(id, now),
            _ => Err(Error::BadState),
        }
    }
    fn forget(&mut self, id: DeviceId) -> Result<()> {
        match &mut self.body {
            Body::Host(h) => h.forget(id),
            _ => Err(Error::BadState),
        }
    }
    fn devices(&self) -> Vec<Device> {
        match &self.body {
            Body::Host(h) => h.devices(),
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests;
