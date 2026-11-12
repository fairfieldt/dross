// SPDX-License-Identifier: GPL-2.0-only
//! Bounded post-deny policy shared by model tests and the sole PMGR owner.
//! This core contains no mapping, native entry point or public hardware API.
#![no_std]
use apple_sio_admac_deny_probe::{audit, preimage};

pub const LIMIT_NS: u64 = 100_000_000;
pub const WAKE_NS: u64 = 10_000_000;
pub const MAX_POLLS: usize = 4096;
/// Legacy validated ADMAC closure in parent-first order. These are fixed
/// policy operands; only the existing shared PMGR owner may implement stores.
pub const CLOSURE: [u16; 5] = [0x1b0, 0x1b8, 0x208, 0x218, 0x2a8];
const UNSAFE: u32 = (1 << 31) | (1 << 28) | (1 << 11) | (1 << 10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding {
    pub boot: u64,
    pub deny_epoch: u64,
    pub pmgr_session: u64,
    pub kernel_source: [u8; 32],
    pub pmgr_source: [u8; 32],
}
impl Binding {
    fn valid(self) -> bool {
        self.boot != 0
            && self.deny_epoch != 0
            && self.pmgr_session != 0
            && self.kernel_source != [0; 32]
            && self.pmgr_source != [0; 32]
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Closed,
    Reused,
    Binding,
    Clock,
    Deadline,
    Guard,
    Io,
    State,
    Polls,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    PostDeny,
    Waking,
    PoweredReadOnly,
    RetainedFailure,
}
/// Fresh raw observation from trusted owners, not a public readiness boolean.
/// The trusted PMGR adapter rereads RO DART registers; the kernel retains sole
/// SID2 custody. Cached QUERY checks owner status only. Times share one clock.
pub struct Guard {
    pub binding: Binding,
    pub sequence: u64,
    pub started: u64,
    pub finished: u64,
    pub deny_phase: u64,
    pub deny_error: u64,
    pub image: [u32; 54],
}
/// The shared-owner adapter must serialize this transaction,
/// authenticate a private native endpoint, recheck closure at the actual store
/// boundary, retain mappings on any failure and never expose this to apps.
pub trait OwnerIo {
    fn now(&mut self) -> Result<u64, Fault>;
    fn fresh_guard(&mut self) -> Result<Guard, Fault>;
    fn power(&mut self, offset: u16) -> Result<u32, Fault>;
    fn store_power(&mut self, offset: u16, raw: u32, wake_deadline: u64) -> Result<(), Fault>;
    fn read_admac(&mut self, offset: u16) -> Result<u32, Fault>;
}

pub struct Plan {
    pub phase: Phase,
    pub attempted_store: bool,
    pub diagnostic_step: u64,
    used: bool,
    binding: Binding,
    before: [u32; 54],
    last: u64,
    sequence: u64,
    deadline: u64,
}
impl Plan {
    /// Values supplied here are model inputs, never authenticated authority.
    pub fn new(binding: Binding, before: [u32; 54]) -> Self {
        Self {
            phase: Phase::PostDeny,
            attempted_store: false,
            diagnostic_step: 0,
            used: false,
            binding,
            before,
            last: 0,
            sequence: 0,
            deadline: 0,
        }
    }
    fn tick(&mut self, io: &mut impl OwnerIo) -> Result<u64, Fault> {
        let n = io.now()?;
        if n == 0 || n < self.last {
            return Err(Fault::Clock);
        }
        self.last = n;
        if self.deadline != 0 && n >= self.deadline {
            return Err(Fault::Deadline);
        }
        Ok(n)
    }
    fn guard(&mut self, io: &mut impl OwnerIo) -> Result<(), Fault> {
        let start = self.tick(io)?;
        let g = io.fresh_guard()?;
        let end = self.tick(io)?;
        if g.binding != self.binding || g.sequence <= self.sequence {
            return Err(Fault::Binding);
        }
        if g.started < start || g.finished < g.started || g.finished > end {
            return Err(Fault::Clock);
        }
        if g.deny_phase != 11 || g.deny_error != 0 {
            return Err(Fault::Guard);
        }
        // Explicit post-deny phase: ADMAC may be transitioning/on. All other
        // 53 words remain pinned to the accepted deny image, including AP88,
        // DART enable4/TCR2=0/TTBR2=0/error mask0. Never reapply the off guard.
        let raw = g.image[8];
        let mut normalized = g.image;
        normalized[8] = self.before[8];
        audit(&self.before, &normalized).map_err(|_| Fault::Guard)?;
        match self.phase {
            Phase::PostDeny if raw != self.before[8] => return Err(Fault::State),
            Phase::Waking
                if raw & !(255 | (3 << 8)) != self.before[8] & !(255 | (3 << 8))
                    || raw & 15 != 15 =>
            {
                return Err(Fault::State);
            }
            Phase::PoweredReadOnly if !active(raw) => return Err(Fault::State),
            Phase::RetainedFailure => return Err(Fault::Closed),
            _ => {}
        }
        self.sequence = g.sequence;
        Ok(())
    }
    pub fn run(&mut self, io: &mut impl OwnerIo) -> Result<[u32; 2], Fault> {
        self.run_until(io, 0)
    }
    pub fn run_until(&mut self, io: &mut impl OwnerIo, deadline: u64) -> Result<[u32; 2], Fault> {
        if self.used {
            return Err(Fault::Reused);
        }
        self.used = true;
        self.deadline = deadline;
        let result = self.run_inner(io);
        if result.is_err() {
            self.phase = Phase::RetainedFailure;
        }
        result
    }
    fn run_inner(&mut self, io: &mut impl OwnerIo) -> Result<[u32; 2], Fault> {
        self.diagnostic_step = 1;
        if !self.binding.valid() {
            return Err(Fault::Binding);
        }
        preimage(&self.before).map_err(|_| Fault::Guard)?;
        let start = self.tick(io)?;
        let limit = start.checked_add(LIMIT_NS).ok_or(Fault::Clock)?;
        if self.deadline == 0 {
            self.deadline = limit;
        }
        if self.deadline > limit {
            return Err(Fault::Deadline);
        }
        self.diagnostic_step = 2;
        self.guard(io)?;
        // Deny acceptance already requires these parents active. Refuse a
        // changed parent; do not expand this stage into a parent recovery path.
        self.diagnostic_step = 3;
        for offset in &CLOSURE[..4] {
            self.guard(io)?;
            let raw = io.power(*offset)?;
            self.guard(io)?;
            if !active(raw) {
                return Err(Fault::State);
            }
        }
        self.diagnostic_step = 4;
        let raw = io.power(0x2a8)?;
        self.guard(io)?;
        if raw != self.before[8] {
            return Err(Fault::State);
        }
        let until = self
            .last
            .checked_add(WAKE_NS)
            .ok_or(Fault::Clock)?
            .min(self.deadline);
        // Last checked operation before the store. No error path has
        // another store, retry, rollback, off, reset or release operation.
        self.diagnostic_step = 5;
        self.guard(io)?;
        if self.last >= until {
            return Err(Fault::Deadline);
        }
        self.attempted_store = true;
        self.phase = Phase::Waking;
        self.diagnostic_step = 6;
        io.store_power(0x2a8, (raw & !((1 << 28) | (3 << 8) | 15)) | 15, until)?;
        let mut awake = false;
        for _ in 0..MAX_POLLS {
            self.diagnostic_step = 7;
            self.guard(io)?;
            if self.last >= until {
                return Err(Fault::Deadline);
            }
            self.diagnostic_step = 8;
            let raw = io.power(0x2a8)?;
            self.diagnostic_step = 9;
            self.guard(io)?;
            if self.last >= until {
                return Err(Fault::Deadline);
            }
            if raw & UNSAFE != 0 {
                return Err(Fault::State);
            }
            if active(raw) {
                awake = true;
                break;
            }
        }
        if !awake {
            return Err(Fault::Polls);
        }
        self.phase = Phase::PoweredReadOnly;
        // Smallest read-only qualification: sizes, not queues/FIFOs or enables.
        // Values are diagnostics, never idle/drained/capture/playback proof.
        let mut sizes = [0; 2];
        for (i, offset) in [0x94, 0x98].into_iter().enumerate() {
            self.diagnostic_step = 10;
            self.guard(io)?;
            self.diagnostic_step = 11;
            sizes[i] = io.read_admac(offset)?;
            self.diagnostic_step = 12;
            self.guard(io)?;
        }
        self.diagnostic_step = 13;
        Ok(sizes)
    }
}
fn active(raw: u32) -> bool {
    raw & (UNSAFE | 255) == 255
}
#[cfg(test)]
mod tests;
