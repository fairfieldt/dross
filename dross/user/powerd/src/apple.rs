// SPDX-License-Identifier: GPL-2.0-or-later
//! Restricted Apple state adapter. This module has no physical resource,
//! PMGR/SMC key access, shutdown/reset or privileged suspend syscall.
use crate::{
    battery::Snapshot,
    coordinator::{Admission, Blocker},
    smc,
};
use dross_rt::{Error, Handle, sys};

/// Does not implement coordinator::Backend: there is no actual Apple entry,
/// wake, complete owner-quiesce or restore mechanism to invoke yet.
pub struct AppleAdmission;
impl Admission for AppleAdmission {
    fn admit(&self) -> Result<(), Blocker> {
        Err(Blocker::PlatformEntryWake)
    }
}

pub struct StateSource {
    channel: Handle,
    sequence: u64,
    lost: bool,
}
impl StateSource {
    /// One private point-to-point owner connection; no client receives it.
    pub fn new(channel: Handle) -> Self {
        Self {
            channel,
            sequence: 0,
            lost: false,
        }
    }
    pub fn lost(&self) -> bool {
        self.lost
    }
    pub fn query(&mut self, deadline: u64) -> Result<Snapshot, Error> {
        if self.lost {
            return Err(Error::PeerClosed);
        }
        let result = self.query_inner(deadline);
        // After an accepted send a missing reply is not retried against a
        // possibly queued stale reply. Read-only data becomes unavailable.
        if result.is_err() {
            self.lost = true;
        }
        result
    }
    fn query_inner(&mut self, deadline: u64) -> Result<Snapshot, Error> {
        let now = sys::clock();
        if deadline <= now {
            return Err(Error::TimedOut);
        }
        if deadline == u64::MAX || deadline - now > crate::wire::MAX_DEADLINE_NS {
            return Err(Error::InvalidArgs);
        }
        self.sequence = self.sequence.checked_add(1).ok_or(Error::NoResources)?;
        let bytes = smc::request(self.sequence).ok_or(Error::InvalidArgs)?;
        sys::channel_write(self.channel, &bytes, &[])?;
        let mut bytes = [0; smc::REPLY_BYTES];
        let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
        let (length, count) = sys::channel_read(self.channel, &mut bytes, &mut handles, deadline)?;
        for handle in &handles[..count] {
            let _ = sys::close(*handle);
        }
        smc::parse_reply(&bytes[..length], count, self.sequence).ok_or(Error::InvalidArgs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn apple_admission_is_readonly_and_unsupported_without_a_sleep_backend() {
        assert_eq!(AppleAdmission.admit(), Err(Blocker::PlatformEntryWake));
    }
}
