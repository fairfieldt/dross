// SPDX-License-Identifier: GPL-2.0-only
//! Bounded exact-image staging protocol only. Hardware ownership is separate.
use crate::adsp::{Firmware, REGION};
use alloc::sync::Arc;
#[path = "adsp_load_bundle.rs"]
pub mod bundle;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Format,
    Bounds,
    Allocation,
    Missing,
    State,
    Owner,
    Deadline,
    Write,
    Readback,
    Uncertain,
}
pub type Result<T> = core::result::Result<T, Error>;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Ready,
    Loading,
    Complete,
    Quarantined,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Progress {
    Pending,
    Complete,
}
const CHUNK: usize = 4096;
static ZERO: [u8; CHUNK] = [0; CHUNK];
/// # Safety
/// A native implementation retains the actual current Initialized/Start owner,
/// exclusive fixed reservation NC/NX mapping, no-WB/allocator proof and SAME
/// original finite guard before each target access. No bool/PA/resource query
/// creates that ownership. Caller bytes/destinations never come from userspace.
/// No target write/read extends beyond the already validated segment chunk.
pub unsafe trait Operations {
    fn verify_owner_and_original_deadline(&mut self) -> Result<()>;
    fn write(&mut self, destination: u64, bytes: &[u8]) -> Result<()>;
    fn barrier(&mut self) -> Result<()>;
    fn readback_matches(&mut self, destination: u64, expected: &[u8]) -> Result<bool>;
}
pub struct Stager {
    firmware: Arc<Firmware>,
    segment: usize,
    offset: usize,
    state: State,
    written: u64,
}
impl Stager {
    pub fn new(firmware: Arc<Firmware>) -> Self {
        Self { firmware, segment: 0, offset: 0, state: State::Ready, written: 0 }
    }
    pub fn state(&self) -> State {
        self.state
    }
    pub fn written(&self) -> u64 {
        self.written
    }
    pub fn step(&mut self, ops: &mut impl Operations) -> Result<Progress> {
        if matches!(self.state, State::Complete | State::Quarantined) {
            return Err(Error::State);
        }
        let result = (|| {
            ops.verify_owner_and_original_deadline()?;
            let segment = self.firmware.plan().segments.get(self.segment).ok_or(Error::State)?;
            let memory = usize::try_from(segment.memory_size).map_err(|_| Error::Bounds)?;
            let destination = segment.destination.checked_add(self.offset as u64).ok_or(Error::Bounds)?;
            let expected = if self.offset < segment.data.len() {
                let end = (self.offset + CHUNK).min(segment.data.len());
                &segment.data[self.offset..end]
            } else {
                let size = memory.checked_sub(self.offset).ok_or(Error::Bounds)?.min(CHUNK);
                &ZERO[..size]
            };
            if expected.is_empty()
                || destination < REGION.base
                || destination.checked_add(expected.len() as u64).is_none_or(|e| e > REGION.base + REGION.size)
            {
                return Err(Error::Bounds);
            }
            // Commit before a potentially nonreturning effect. Failure cannot
            // restart a partial chunk. Native owners remain pinned to reset.
            self.state = State::Loading;
            ops.write(destination, expected)?;
            ops.barrier()?;
            ops.verify_owner_and_original_deadline()?;
            if !ops.readback_matches(destination, expected)? {
                return Err(Error::Readback);
            }
            ops.verify_owner_and_original_deadline()?;
            self.offset += expected.len();
            self.written = self.written.checked_add(expected.len() as u64).ok_or(Error::Bounds)?;
            if self.offset == memory {
                self.segment += 1;
                self.offset = 0;
            }
            if self.segment == self.firmware.plan().segments.len() {
                self.state = State::Complete;
                Ok(Progress::Complete)
            } else {
                Ok(Progress::Pending)
            }
        })();
        if result.is_err() {
            self.state = State::Quarantined;
        }
        result
    }
}
