//! The driver's side of init's `service` lines (user/init/src/service.rs, DRIVER-RESTART.md): stopping when
//! init asks, and handing state to the next run of the program.
//!
//! A service is started with a `service/stop` channel. Init writes four bytes (`stop`) on it when a new build
//! has been shipped or the service is to be restarted. The program then either exits, leaving its device safe
//! to take again (DMA and interrupts stopped), or answers `stopped` with a handoff first: bytes and handles the
//! next run receives on `service/handoff` (`Service::handoff`). A handoff is for state the hardware cannot be
//! made to forget, such as a coprocessor that keeps running with buffers it was given; a driver whose device
//! simply resets needs none. `service-start` counts the runs, from 1.
use crate::{Handle, bootstrap::Bootstrap, sys};
use alloc::vec::Vec;

/// What init writes on `service/stop`.
pub const STOP: &[u8; 4] = b"stop";
/// What a stopping program writes first in its answer; the handoff's bytes follow.
pub const STOPPED: &[u8; 7] = b"stopped";

/// This run of a service, if the program was started as one.
pub struct Service {
    stop: Option<Handle>,
    handoff: Option<Handle>,
    start: u64,
}

/// What the previous run left: bytes and the handles that came with them.
pub struct Handoff {
    pub bytes: Vec<u8>,
    pub handles: Vec<Handle>,
}

impl Service {
    pub fn from(b: &Bootstrap) -> Self {
        Self {
            stop: b.handle("service/stop"),
            handoff: b.handle("service/handoff"),
            start: b.value_u64("service-start").unwrap_or(1),
        }
    }
    /// Whether init runs this program as a service at all.
    pub fn supervised(&self) -> bool {
        self.stop.is_some()
    }
    /// Which run this is, from 1.
    pub fn start(&self) -> u64 {
        self.start
    }
    /// The stop channel, to wait on alongside other work.
    pub fn stop_channel(&self) -> Option<Handle> {
        self.stop
    }
    /// True once init has asked this run to stop. Never waits.
    pub fn stop_requested(&self) -> bool {
        // Any four-byte message without handles, as the first services (apple-isp) accepted it.
        self.stop.is_some_and(|stop| matches!(sys::channel_read(stop, &mut [0u8; 8], &mut [], 0), Ok((4, 0))))
    }
    /// The previous run's handoff, if it left one. Taken once.
    pub fn handoff(&mut self) -> Option<Handoff> {
        let channel = self.handoff.take()?;
        let mut bytes = alloc::vec![0u8; dross_abi::MSG_BYTES];
        let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
        let result = sys::channel_read(channel, &mut bytes, &mut handles, 0);
        let _ = sys::close(channel);
        let (n, nh) = result.ok()?;
        bytes.truncate(n);
        Some(Handoff { bytes, handles: handles[..nh].to_vec() })
    }
    /// Tell init this run has stopped and leave `bytes` and `handles` for the next one. Call it after the
    /// device is quiesced, then exit. The handles are moved: they must carry TRANSFER.
    pub fn stopped(&self, bytes: &[u8], handles: &[Handle]) -> Result<(), dross_abi::Error> {
        let stop = self.stop.ok_or(dross_abi::Error::NotFound)?;
        if STOPPED.len() + bytes.len() > dross_abi::MSG_BYTES || handles.len() > dross_abi::MSG_HANDLES {
            return Err(dross_abi::Error::InvalidArgs);
        }
        let mut message = Vec::with_capacity(STOPPED.len() + bytes.len());
        message.extend_from_slice(STOPPED);
        message.extend_from_slice(bytes);
        sys::channel_write(stop, &message, handles)
    }
}
