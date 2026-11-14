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
    pending: Option<(u64, u64)>,
}
impl StateSource {
    /// One private point-to-point owner connection; no client receives it.
    /// Sequences start from the clock: init keeps this channel across powerd restarts, and a late reply to an
    /// earlier run's request must read as earlier than this run's requests.
    pub fn new(channel: Handle) -> Self {
        Self {
            channel,
            sequence: sys::clock(),
            lost: false,
            pending: None,
        }
    }
    pub fn lost(&self) -> bool {
        self.lost
    }
    /// A malformed generation is terminal too. Retain the private endpoint and
    /// any accepted request; do not reconnect/replay or release the SMC owner.
    pub fn retire(&mut self) {
        self.lost = true;
    }
    pub fn query(&mut self, deadline: u64) -> Result<Snapshot, Error> {
        self.begin(sys::clock(), deadline)?;
        loop {
            if let Some(snapshot) = self.poll(sys::clock())? {
                return Ok(snapshot);
            }
            dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(1));
        }
    }
    /// Nonblocking publication. A failure before accepted send has no queued
    /// request; once sent, only matching reply consumption may clear pending.
    pub fn begin(&mut self, now: u64, deadline: u64) -> Result<(), Error> {
        if self.lost {
            return Err(Error::PeerClosed);
        }
        if self.pending.is_some() {
            return Err(Error::Busy);
        }
        if deadline <= now {
            return Err(Error::TimedOut);
        }
        if deadline == u64::MAX || deadline - now > crate::wire::MAX_DEADLINE_NS {
            return Err(Error::InvalidArgs);
        }
        self.sequence = self.sequence.checked_add(1).ok_or(Error::NoResources)?;
        let bytes = smc::request(self.sequence).ok_or(Error::InvalidArgs)?;
        if let Err(error) = sys::channel_write(self.channel, &bytes, &[]) {
            if error != Error::ShouldWait {
                self.lost = true;
            }
            return Err(error);
        }
        self.pending = Some((self.sequence, deadline));
        Ok(())
    }
    pub fn pending(&self) -> bool {
        self.pending.is_some()
    }
    /// One bounded receive attempt. A closed channel or a malformed response
    /// poisons the source. A reply that doesn't come by its deadline, or a late
    /// reply to an earlier request, doesn't: the SMC owner may have restarted (an
    /// init `service`) with the request unanswered, so the request is dropped and
    /// the next one tries again.
    pub fn poll(&mut self, now: u64) -> Result<Option<Snapshot>, Error> {
        if self.lost {
            return Err(Error::PeerClosed);
        }
        let Some((sequence, deadline)) = self.pending else {
            return Ok(None);
        };
        if now >= deadline {
            self.pending = None;
            return Err(Error::TimedOut);
        }
        let mut bytes = [0; smc::REPLY_BYTES];
        let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
        let (length, count) = match sys::channel_read(self.channel, &mut bytes, &mut handles, 0) {
            Ok(value) => value,
            Err(Error::ShouldWait | Error::TimedOut) => return Ok(None),
            Err(error) => {
                self.lost = true;
                return Err(error);
            }
        };
        for handle in &handles[..count] {
            let _ = sys::close(*handle);
        }
        if length >= 16 && count == 0 && u64::from_le_bytes(bytes[8..16].try_into().unwrap()) < sequence {
            // A late reply to a request already given up on.
            return Ok(None);
        }
        if sys::clock() >= deadline {
            self.pending = None;
            return Err(Error::TimedOut);
        }
        let Some(snapshot) = smc::parse_reply(&bytes[..length], count, sequence) else {
            self.lost = true;
            return Err(Error::InvalidArgs);
        };
        self.pending = None;
        Ok(Some(snapshot))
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
