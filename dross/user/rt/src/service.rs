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
/// After STOPPED, marks a handoff with more handles than one message carries: a count of them follows, then the
/// bytes, and the message's one handle is a channel holding the handles in messages of up to MSG_HANDLES.
/// Init passes the message on as it is.
const SPLIT: &[u8; 8] = b"handoff+";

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
    /// A generation for something this run serves its clients (a disk, a buffer window, a session), never reused
    /// within a boot: the run number above, the provider's own count below. A provider counting from 1 again in a
    /// new run would otherwise hand a client a number it has already seen, and the client would keep a window or
    /// state from the dead run (#2050's disk window, run 252). A client must treat any change as a new provider:
    /// remount, map again, drop what it cached.
    pub fn generation(&self, local: u32) -> u64 {
        self.start << 32 | local as u64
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
    /// The previous run's handoff, if it left one. Taken once. A handoff with more handles than one message
    /// carries comes back whole; if some of them did not arrive, it holds those that did.
    pub fn handoff(&mut self) -> Option<Handoff> {
        let channel = self.handoff.take()?;
        let mut bytes = alloc::vec![0u8; dross_abi::MSG_BYTES];
        let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
        let result = sys::channel_read(channel, &mut bytes, &mut handles, 0);
        let _ = sys::close(channel);
        let (n, nh) = result.ok()?;
        bytes.truncate(n);
        let split = n >= SPLIT.len() + 8 && bytes[..SPLIT.len()] == *SPLIT && nh == 1;
        if !split {
            return Some(Handoff { bytes, handles: handles[..nh].to_vec() });
        }
        let count = u64::from_le_bytes(bytes[SPLIT.len()..SPLIT.len() + 8].try_into().unwrap()) as usize;
        bytes.drain(..SPLIT.len() + 8);
        let rest = handles[0];
        let mut all = Vec::with_capacity(count.min(dross_abi::CHANNEL_DEPTH * dross_abi::MSG_HANDLES));
        while all.len() < count {
            match sys::channel_read(rest, &mut [], &mut handles, 0) {
                Ok((_, got)) => all.extend_from_slice(&handles[..got]),
                Err(_) => break,
            }
        }
        let _ = sys::close(rest);
        Some(Handoff { bytes, handles: all })
    }
    /// Tell init this run has stopped and leave `bytes` and `handles` for the next one. Call it after the
    /// device is quiesced, then exit. The handles are moved: they must carry TRANSFER. Up to
    /// CHANNEL_DEPTH x MSG_HANDLES of them (16384); beyond one message's MSG_HANDLES they travel on a channel
    /// of their own, which `handoff` reads back.
    pub fn stopped(&self, bytes: &[u8], handles: &[Handle]) -> Result<(), dross_abi::Error> {
        let stop = self.stop.ok_or(dross_abi::Error::NotFound)?;
        let split = handles.len() > dross_abi::MSG_HANDLES;
        let header = STOPPED.len() + if split { SPLIT.len() + 8 } else { 0 };
        if header + bytes.len() > dross_abi::MSG_BYTES
            || handles.len() > dross_abi::CHANNEL_DEPTH * dross_abi::MSG_HANDLES
        {
            return Err(dross_abi::Error::InvalidArgs);
        }
        let mut message = Vec::with_capacity(header + bytes.len());
        message.extend_from_slice(STOPPED);
        if !split {
            message.extend_from_slice(bytes);
            return sys::channel_write(stop, &message, handles);
        }
        message.extend_from_slice(SPLIT);
        message.extend_from_slice(&(handles.len() as u64).to_le_bytes());
        message.extend_from_slice(bytes);
        let (ours, theirs) = sys::channel_create()?;
        for group in handles.chunks(dross_abi::MSG_HANDLES) {
            if let Err(error) = sys::channel_write(ours, &[], group) {
                let _ = sys::close(ours);
                let _ = sys::close(theirs);
                return Err(error);
            }
        }
        // What was written stays readable once this end is gone.
        let _ = sys::close(ours);
        sys::channel_write(stop, &message, &[theirs]).inspect_err(|_| {
            let _ = sys::close(theirs);
        })
    }
}

/// A handoff built in order: numbers, byte strings and handles. `Reader` takes them back in the same order.
#[derive(Default)]
pub struct Writer {
    pub bytes: Vec<u8>,
    pub handles: Vec<Handle>,
}
impl Writer {
    pub fn u64(&mut self, value: u64) -> &mut Self {
        self.bytes.extend_from_slice(&value.to_le_bytes());
        self
    }
    pub fn bytes(&mut self, data: &[u8]) -> &mut Self {
        self.u64(data.len() as u64);
        self.bytes.extend_from_slice(data);
        self
    }
    /// The handle goes with the handoff; it must carry TRANSFER.
    pub fn handle(&mut self, handle: Handle) -> &mut Self {
        self.handles.push(handle);
        self
    }
}

/// Reads a `Writer`'s handoff back. None at any short or missing field: a handoff from another build.
pub struct Reader<'a> {
    bytes: &'a [u8],
    handles: &'a [Handle],
    at: usize,
    handle: usize,
}
impl<'a> Reader<'a> {
    pub fn new(handoff: &'a Handoff) -> Self {
        Self { bytes: &handoff.bytes, handles: &handoff.handles, at: 0, handle: 0 }
    }
    pub fn u64(&mut self) -> Option<u64> {
        let value = u64::from_le_bytes(self.bytes.get(self.at..self.at + 8)?.try_into().unwrap());
        self.at += 8;
        Some(value)
    }
    pub fn bytes(&mut self) -> Option<&'a [u8]> {
        let n = usize::try_from(self.u64()?).ok()?;
        let data = self.bytes.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        Some(data)
    }
    pub fn handle(&mut self) -> Option<Handle> {
        let handle = *self.handles.get(self.handle)?;
        self.handle += 1;
        Some(handle)
    }
    /// True once every field and handle has been read.
    pub fn done(&self) -> bool {
        self.at == self.bytes.len() && self.handle == self.handles.len()
    }
}
