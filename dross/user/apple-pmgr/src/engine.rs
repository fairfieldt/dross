// SPDX-License-Identifier: GPL-2.0-or-later
//! Monotonic force-on only. Register masks follow m1n1 cf37927d src/pmgr.c.
//! No off, reset, automatic gating, rollback or destructor MMIO operations.
use crate::{Domain, NODES};

const AUTO_ENABLE: u32 = 1 << 28;
const FLAGS: u32 = (1 << 9) | (1 << 8);
const RESET_OR_DISABLE: u32 = (1 << 31) | (1 << 10);
const PARENT_OFF: u32 = 1 << 11;
const TARGET: u32 = 15;
pub const PER_NODE_NS: u64 = 10_000_000;
pub const MAX_DEADLINE_NS: u64 = 2_000_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Deadline,
    ResetOrDisabled,
    Hardware,
    Poisoned,
    ReadOnly,
}

/// The native implementation is restricted to the twelve validated offsets.
/// Tests inject delayed transitions, I/O failures and clock progression.
pub trait Registers {
    fn now(&mut self) -> u64;
    fn read(&mut self, node: usize) -> Result<u32, Fault>;
    fn write(&mut self, node: usize, value: u32) -> Result<(), Fault>;
    fn wait(&mut self);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Observation {
    pub raw: u32,
    pub measured_ns: u64,
    pub uncertain: bool,
}

pub struct Engine<R> {
    registers: R,
    poisoned: bool,
}
impl<R: Registers> Engine<R> {
    pub const fn new(registers: R) -> Self {
        Self {
            registers,
            poisoned: false,
        }
    }
    pub fn poisoned(&self) -> bool {
        self.poisoned
    }
    pub fn read(&mut self, domain: Domain) -> Result<Observation, Fault> {
        let raw = self.registers.read(domain.node())?;
        Ok(Observation {
            raw,
            measured_ns: self.registers.now(),
            uncertain: self.poisoned,
        })
    }

    pub fn ensure_on(&mut self, domain: Domain, deadline: u64) -> Result<Observation, Fault> {
        if domain == Domain::Gpio {
            return Err(Fault::ReadOnly);
        }
        if self.poisoned {
            return Err(Fault::Poisoned);
        }
        let now = self.registers.now();
        if deadline <= now || deadline == u64::MAX || deadline - now > MAX_DEADLINE_NS {
            return Err(Fault::Deadline);
        }
        let mut changed = false;
        let result = self.ensure_inner(domain, deadline, &mut changed);
        if result.is_err() && changed {
            // Parent transitions may already have completed. Leave every page
            // and raised state in this owner's custody; never guess rollback.
            self.poisoned = true;
        }
        result
    }

    fn ensure_inner(
        &mut self,
        domain: Domain,
        deadline: u64,
        changed: &mut bool,
    ) -> Result<Observation, Fault> {
        let closure = domain.closure();
        // NODES is topologically ordered. Shared parents are visited once.
        for i in 0..NODES.len() {
            if closure & (1 << i) == 0 {
                continue;
            }
            let start = self.registers.now();
            if start >= deadline {
                return Err(Fault::Deadline);
            }
            let before = self.registers.read(i)?;
            if before & RESET_OR_DISABLE != 0 {
                return Err(Fault::ResetOrDisabled);
            }
            // These bits are write-one-to-clear history, not a request to clear
            // history or reset. Preserve unrelated controls including PS_MIN.
            let active = (before & !(AUTO_ENABLE | FLAGS | TARGET)) | TARGET;
            if before & (AUTO_ENABLE | TARGET) != TARGET || (before >> 4) & 15 != 15 {
                *changed = true; // A failing write may still have reached MMIO.
                self.registers.write(i, active)?;
            }
            let until = start.saturating_add(PER_NODE_NS).min(deadline);
            loop {
                let raw = self.registers.read(i)?;
                let observed = self.registers.now();
                if observed >= until {
                    return Err(Fault::Deadline);
                }
                if raw & RESET_OR_DISABLE != 0 {
                    return Err(Fault::ResetOrDisabled);
                }
                if raw & (AUTO_ENABLE | PARENT_OFF | TARGET) == TARGET && (raw >> 4) & 15 == 15 {
                    break;
                }
                self.registers.wait();
            }
        }
        // Recheck the entire dependency closure. A child reaching active does
        // not prove a parent stayed in a usable state through this request.
        let mut selected = None;
        for i in 0..NODES.len() {
            if closure & (1 << i) == 0 {
                continue;
            }
            let raw = self.registers.read(i)?;
            let measured_ns = self.registers.now();
            if measured_ns >= deadline {
                return Err(Fault::Deadline);
            }
            if raw & (RESET_OR_DISABLE | AUTO_ENABLE | PARENT_OFF | 255) != 255 {
                return Err(Fault::Hardware);
            }
            if i == domain.node() {
                selected = Some(Observation {
                    raw,
                    measured_ns,
                    uncertain: false,
                });
            }
        }
        selected.ok_or(Fault::Hardware)
    }

    /// Sticky retention after a private transaction or its reply path fails.
    pub fn retain_muted_failure(&mut self) {
        self.poisoned = true;
    }

    /// One synchronous operation inside the sole owner event loop. Existing
    /// Audio/Wifi/Observe wires cannot select this path or these registers.
    pub fn muted_probe(
        &mut self,
        plan: &mut admac_muted_plan::Plan,
        guards: &mut impl crate::muted::Guards,
        deadline: u64,
    ) -> Result<[u32; 2], admac_muted_plan::Fault> {
        if self.poisoned {
            return Err(admac_muted_plan::Fault::Closed);
        }
        let result = plan.run_until(
            &mut crate::muted::Adapter {
                registers: &mut self.registers,
                guards,
            },
            deadline,
        );
        if result.is_err() {
            self.poisoned = true;
        }
        result
    }

    #[cfg(test)]
    pub fn registers(&self) -> &R {
        &self.registers
    }
}

#[cfg(test)]
mod tests;
