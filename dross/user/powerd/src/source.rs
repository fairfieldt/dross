// SPDX-License-Identifier: GPL-2.0-or-later
//! Where powerd's battery readings come from: the platform owner's (the Apple SMC owner, over a private channel,
//! apple::StateSource) or the PMIC's read-only grants (the OnePlus phones' PMI8998, qcom::PmicSource). A request is
//! begun, then polled for its answer.
use crate::battery::Snapshot;
use dross_rt::Error;

pub trait Source {
    /// The source is gone for good (its channel closed, or a malformed answer).
    fn lost(&self) -> bool;
    fn retire(&mut self);
    fn begin(&mut self, now: u64, deadline: u64) -> Result<(), Error>;
    fn pending(&self) -> bool;
    fn poll(&mut self, now: u64) -> Result<Option<Snapshot>, Error>;
}

impl Source for crate::apple::StateSource {
    fn lost(&self) -> bool {
        crate::apple::StateSource::lost(self)
    }
    fn retire(&mut self) {
        crate::apple::StateSource::retire(self)
    }
    fn begin(&mut self, now: u64, deadline: u64) -> Result<(), Error> {
        crate::apple::StateSource::begin(self, now, deadline)
    }
    fn pending(&self) -> bool {
        crate::apple::StateSource::pending(self)
    }
    fn poll(&mut self, now: u64) -> Result<Option<Snapshot>, Error> {
        crate::apple::StateSource::poll(self, now)
    }
}
