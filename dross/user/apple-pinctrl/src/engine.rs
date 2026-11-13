// SPDX-License-Identifier: GPL-2.0-only
//! Masks and atomic GPIO takeover follow Linux6ba0637d
//! drivers/pinctrl/pinctrl-apple-gpio.c:250–258 (SHA9e387713c4443d0a...).
//! Direction-output changes only PERIPH6:5|MODE3:1|DATA0. It preserves input
//! enable, pull/drive configuration and every other pin word.
use crate::wire::Operation;
use crate::{MAX_DEADLINE_NS, Observation, PowerProof, reset_asserted};

pub const CONTROL_MASK: u32 = (3 << 5) | (7 << 1) | 1;
const GPIO_OUTPUT: u32 = 1 << 1;
pub const LOCK: u32 = 1 << 21;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Deadline,
    Clock,
    Power,
    Hardware,
    Locked,
    InterruptMode,
    NoOwnedAssertion,
    Changed,
    Readback,
    Poisoned,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fault {
    pub kind: Kind,
    pub last_raw: Option<u32>,
    pub uncertain: bool,
}

/// Native implementation has only fixed GPIO166 accesses and a readonly
/// PMGR observer. Tests inject transitions, failures and actual access delays.
pub trait Backend {
    fn now(&mut self) -> u64;
    fn power(&mut self, deadline: u64) -> Result<PowerProof, Kind>;
    fn read_pin(&mut self) -> Result<u32, Kind>;
    fn write_pin(&mut self, value: u32) -> Result<(), Kind>;
}

pub struct Engine<B> {
    backend: B,
    last_now: Option<u64>,
    last_raw: Option<u32>,
    last_written: Option<u32>,
    owner_asserted: bool,
    poisoned: bool,
    accessed: bool,
    writing: bool,
}
impl<B: Backend> Engine<B> {
    pub const fn new(backend: B) -> Self {
        Self {
            backend,
            last_now: None,
            last_raw: None,
            last_written: None,
            owner_asserted: false,
            poisoned: false,
            accessed: false,
            writing: false,
        }
    }
    pub const fn poisoned(&self) -> bool {
        self.poisoned
    }
    /// Whether this owner holds the reset asserted: kept across a service restart.
    pub const fn owner_asserted(&self) -> bool {
        self.owner_asserted
    }
    /// A restarted run takes the previous run's assertion (the pin itself is unchanged).
    pub fn adopt_assertion(&mut self, asserted: bool) {
        self.owner_asserted = asserted;
    }
    fn failure(&mut self, kind: Kind) -> Fault {
        if self.accessed
            || self.writing
            || kind == Kind::Clock
            || (self.last_written.is_some() && kind == Kind::Power)
        {
            self.poisoned = true;
        }
        Fault {
            kind,
            last_raw: self.last_raw,
            uncertain: self.poisoned || self.writing,
        }
    }
    fn time(&mut self, deadline: u64) -> Result<u64, Kind> {
        let now = self.backend.now();
        if self.last_now.is_some_and(|last| now < last) {
            return Err(Kind::Clock);
        }
        self.last_now = Some(now);
        if now >= deadline {
            return Err(Kind::Deadline);
        }
        Ok(now)
    }
    fn power(&mut self, deadline: u64) -> Result<PowerProof, Kind> {
        let start = self.time(deadline)?;
        let proof = self.backend.power(deadline)?;
        let after = self.time(deadline)?;
        if !proof.active_stable() || proof.measured_ns < start || proof.measured_ns > after {
            return Err(Kind::Power);
        }
        Ok(proof)
    }
    fn read(&mut self, deadline: u64, expected: Option<u32>) -> Result<Observation, Kind> {
        let power = self.power(deadline)?;
        self.accessed = true;
        let raw = self.backend.read_pin()?;
        self.last_raw = Some(raw);
        let measured_ns = self.time(deadline)?;
        if raw & LOCK != 0 {
            return Err(Kind::Locked);
        }
        if matches!((raw >> 1) & 7, 2..=6) {
            return Err(Kind::InterruptMode);
        }
        if expected.is_some_and(|word| raw != word) {
            return Err(Kind::Changed);
        }
        Ok(Observation {
            raw,
            measured_ns,
            reset_asserted: reset_asserted(raw),
            owner_asserted: self.owner_asserted && reset_asserted(raw),
            uncertain: false,
            power,
        })
    }
    pub fn execute(&mut self, operation: Operation, deadline: u64) -> Result<Observation, Fault> {
        if self.poisoned {
            return Err(Fault {
                kind: Kind::Poisoned,
                last_raw: self.last_raw,
                uncertain: true,
            });
        }
        self.accessed = false;
        self.writing = false;
        let now = self.backend.now();
        if self.last_now.is_some_and(|last| now < last) {
            return Err(self.failure(Kind::Clock));
        }
        self.last_now = Some(now);
        if deadline <= now || deadline == u64::MAX || deadline - now > MAX_DEADLINE_NS {
            return Err(self.failure(Kind::Deadline));
        }
        if operation == Operation::DeassertReset && !self.owner_asserted {
            return Err(self.failure(Kind::NoOwnedAssertion));
        }
        let result = self.execute_inner(operation, deadline);
        result.map_err(|kind| self.failure(kind))
    }
    fn execute_inner(&mut self, operation: Operation, deadline: u64) -> Result<Observation, Kind> {
        let before = self.read(deadline, self.last_written)?;
        if operation == Operation::ReadState {
            return Ok(before);
        }
        let desired = match operation {
            // Single store takes GPIO/output-low atomically; no intervening
            // GPIO-output-high or separate mux selection is ever issued.
            Operation::AssertReset => (before.raw & !CONTROL_MASK) | GPIO_OUTPUT,
            Operation::DeassertReset => {
                if !before.reset_asserted {
                    return Err(Kind::NoOwnedAssertion);
                }
                before.raw | 1
            }
            Operation::ReadState => unreachable!(),
        };
        self.power(deadline)?; // Fresh proof before this distinct AP store.
        self.writing = true; // Even an I/O error may have committed the store.
        self.backend.write_pin(desired)?;
        self.time(deadline)?;
        let mut after = self.read(deadline, None)?;
        if after.raw != desired {
            return Err(Kind::Readback);
        }
        self.last_written = Some(desired);
        self.owner_asserted = operation == Operation::AssertReset;
        after.owner_asserted = self.owner_asserted;
        Ok(after)
    }
    /// The transport rechecks after possible server-side preemption before
    /// publishing success. A late proof does not authorize another mutation.
    pub(crate) fn confirm_reply(&mut self, deadline: u64) -> Result<(), Fault> {
        self.time(deadline)
            .map(|_| ())
            .map_err(|kind| self.failure(kind))
    }
}
