//! The driver's side of init's `service` lines (user/init/src/service.rs, DRIVER-RESTART.md): stopping when
//! init asks, and handing state to the next run of the program.
//!
//! A service is started with a `service/stop` channel. Init writes four bytes (`stop`) on it when a new build
//! has been shipped or the service is to be restarted. The program then either exits, leaving its device safe
//! to take again (DMA and interrupts stopped), or answers `stopped` with a handoff first: bytes and handles the
//! next run receives on `service/handoff` (`Service::handoff`). A handoff is for state the hardware cannot be
//! made to forget, such as a coprocessor that keeps running with buffers it was given; a driver whose device
//! simply resets needs none. `service-start` counts the runs, from 1.
use crate::{Handle, bootstrap::Bootstrap, println, sys};
use alloc::vec::Vec;

/// A handle's object kind and rights (OBJECT_INFO), as a `Writer` records them beside it.
fn info(handle: Handle) -> Option<(u64, u32)> {
    let mut words = [0u64; 6];
    sys::raw(dross_abi::sys::OBJECT_INFO, [handle.0 as u64, words.as_mut_ptr() as u64, 0, 0, 0, 0]).ok()?;
    Some((words[0], words[1] as u32))
}

/// Starts a `Writer`'s bytes, followed by its handle count (u64): a handoff whose handles are typed and counted.
/// One without it is from an older build and is read as it was written.
const TYPED: &[u8; 8] = b"handoff3";
const HEADER: usize = TYPED.len() + 8;

/// What init writes on `service/stop`.
pub const STOP: &[u8; 4] = b"stop";
/// What init writes there instead when no run will follow (the session is ending): a program that would hand what it
/// runs to its next run ends it instead. Four bytes too, so a program that tells no difference reads it as STOP.
pub const HALT: &[u8; 4] = b"halt";

/// What init asked, when it asked this run to stop (`Service::stop_kind`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// A next run may follow (a restart, a new build): what the program hands over goes to it.
    Next,
    /// None follows: the session is ending.
    Halt,
}
/// What a stopping program writes first in its answer; the handoff's bytes follow.
pub const STOPPED: &[u8; 7] = b"stopped";
/// After STOPPED, marks a handoff with more handles than one message carries: a count of them follows, then the
/// bytes, and the message's one handle is a channel holding the handles in messages of up to MSG_HANDLES.
/// Init passes the message on as it is.
const SPLIT: &[u8; 8] = b"handoff+";
/// After STOPPED, marks a handoff whose bytes do not fit one message: a handle count and a byte count follow, and
/// the message's one handle is a channel holding the bytes in messages of up to MSG_BYTES, then the handles in
/// messages of up to MSG_HANDLES. Only a handoff that needs it is sent this way. agxd's grows with every restart
/// (each pinned block is a typed handle) and passed MSG_BYTES at the fifth on hallow
/// (results/apple-m2/m2-gpu/agxd-fence/slot-20261115-1528-resume, kmsg-6.log).
const LARGE: &[u8; 8] = b"handoff>";

/// `Service::generation` for run `start` (from 1).
pub const fn generation(start: u64, local: u32) -> u64 {
    start << 32 | local as u64
}

/// Whether a stop request waits on `stop`, taking it if so. Never waits. Any four-byte message without handles, as
/// the first services (apple-isp) accepted it. For a program that passes init's request on to its own threads.
pub fn stop_message(stop: Handle) -> bool {
    matches!(sys::channel_read(stop, &mut [0u8; 8], &mut [], 0), Ok((4, 0)))
}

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
        generation(self.start, local)
    }
    /// The stop channel, to wait on alongside other work.
    pub fn stop_channel(&self) -> Option<Handle> {
        self.stop
    }
    /// True once init has asked this run to stop. Never waits.
    pub fn stop_requested(&self) -> bool {
        self.stop.is_some_and(stop_message)
    }
    /// As `stop_requested`, telling a stop a next run may follow from a halt. Never waits.
    pub fn stop_kind(&self) -> Option<Stop> {
        let stop = self.stop?;
        let mut bytes = [0u8; 8];
        match sys::channel_read(stop, &mut bytes, &mut [], 0) {
            Ok((4, 0)) if &bytes[..4] == HALT => Some(Stop::Halt),
            Ok((4, 0)) => Some(Stop::Next),
            _ => None,
        }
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
        let large = n == LARGE.len() + 16 && bytes[..LARGE.len()] == *LARGE && nh == 1;
        if large {
            let word = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap()) as usize;
            let (count, length) = (word(LARGE.len()), word(LARGE.len() + 8));
            return large_handoff(handles[0], count, length);
        }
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
        if all.len() != count {
            // Never a partial handoff: the next run would take a wrong handle for a missing one.
            println!("service: handoff refused: {} of its {count} handles arrived; starting cold", all.len());
            for handle in all { let _ = sys::close(handle); }
            return None;
        }
        Some(Handoff { bytes, handles: all })
    }
    /// Tell init this run has stopped and leave `bytes` and `handles` for the next one. Call it after the
    /// device is quiesced, then exit. The handles are moved: they must carry TRANSFER. Up to
    /// CHANNEL_DEPTH x MSG_HANDLES of them (16384); beyond one message's MSG_HANDLES they travel on a channel
    /// of their own, which `handoff` reads back. Bytes beyond one message go the same way, ahead of the handles,
    /// up to CHANNEL_DEPTH messages in all.
    ///
    /// Strict: every handle must be one this process can transfer, or nothing is sent and this fails (the caller
    /// then exits without a handoff and the next run starts cold).
    pub fn stopped(&self, bytes: &[u8], handles: &[Handle]) -> Result<(), dross_abi::Error> {
        let stop = self.stop.ok_or(dross_abi::Error::NotFound)?;
        for (i, &handle) in handles.iter().enumerate() {
            if info(handle).is_none_or(|(_, rights)| rights & dross_abi::rights::TRANSFER == 0) {
                println!("service: handoff refused: handle {i} of {} cannot be transferred", handles.len());
                return Err(dross_abi::Error::AccessDenied);
            }
        }
        let split = handles.len() > dross_abi::MSG_HANDLES;
        let header = STOPPED.len() + if split { SPLIT.len() + 8 } else { 0 };
        if handles.len() > dross_abi::CHANNEL_DEPTH * dross_abi::MSG_HANDLES {
            return Err(dross_abi::Error::InvalidArgs);
        }
        if header + bytes.len() > dross_abi::MSG_BYTES {
            return stopped_large(stop, bytes, handles);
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

/// `Service::stopped` for bytes beyond one message (LARGE): the bytes, then the handles, on a channel of their own.
fn stopped_large(stop: Handle, bytes: &[u8], handles: &[Handle]) -> Result<(), dross_abi::Error> {
    let messages = bytes.len().div_ceil(dross_abi::MSG_BYTES) + handles.len().div_ceil(dross_abi::MSG_HANDLES);
    if messages > dross_abi::CHANNEL_DEPTH {
        return Err(dross_abi::Error::InvalidArgs);
    }
    let (ours, theirs) = sys::channel_create()?;
    let sent = (|| {
        for chunk in bytes.chunks(dross_abi::MSG_BYTES) {
            sys::channel_write(ours, chunk, &[])?;
        }
        for group in handles.chunks(dross_abi::MSG_HANDLES) {
            sys::channel_write(ours, &[], group)?;
        }
        Ok(())
    })();
    // What was written stays readable once this end is gone.
    let _ = sys::close(ours);
    if let Err(error) = sent {
        let _ = sys::close(theirs);
        return Err(error);
    }
    let mut message = Vec::with_capacity(STOPPED.len() + LARGE.len() + 16);
    message.extend_from_slice(STOPPED);
    message.extend_from_slice(LARGE);
    message.extend_from_slice(&(handles.len() as u64).to_le_bytes());
    message.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
    sys::channel_write(stop, &message, &[theirs]).inspect_err(|_| {
        let _ = sys::close(theirs);
    })
}

/// `Service::handoff` for a LARGE handoff: `length` bytes, then `count` handles, from `rest`. Whole or nothing.
fn large_handoff(rest: Handle, count: usize, length: usize) -> Option<Handoff> {
    let limit = dross_abi::CHANNEL_DEPTH * dross_abi::MSG_BYTES;
    let mut bytes = Vec::with_capacity(length.min(limit));
    let mut all = Vec::with_capacity(count.min(dross_abi::CHANNEL_DEPTH * dross_abi::MSG_HANDLES));
    let mut chunk = alloc::vec![0u8; dross_abi::MSG_BYTES];
    let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
    let mut whole = length <= limit;
    while whole && (bytes.len() < length || all.len() < count) {
        match sys::channel_read(rest, &mut chunk, &mut handles, 0) {
            Ok((n, 0)) if bytes.len() < length && n > 0 && bytes.len() + n <= length => {
                bytes.extend_from_slice(&chunk[..n]);
            }
            Ok((0, got)) if bytes.len() == length && got > 0 && all.len() + got <= count => {
                all.extend_from_slice(&handles[..got]);
            }
            Ok((_, got)) => {
                for &handle in &handles[..got] { let _ = sys::close(handle); }
                whole = false;
            }
            Err(_) => whole = false,
        }
    }
    let _ = sys::close(rest);
    if !whole {
        // Never a partial handoff: the next run would take a wrong handle for a missing one.
        println!(
            "service: handoff refused: {} of its {length} bytes and {} of its {count} handles arrived; starting cold",
            bytes.len(),
            all.len()
        );
        for handle in all { let _ = sys::close(handle); }
        return None;
    }
    Some(Handoff { bytes, handles: all })
}

/// A handoff built in order: numbers, byte strings and handles. `Reader` takes them back in the same order. Each
/// handle's kind and rights are recorded beside it and the header counts them, so a reader can never take one
/// handle for another.
pub struct Writer {
    pub bytes: Vec<u8>,
    pub handles: Vec<Handle>,
}
impl Default for Writer {
    fn default() -> Self {
        let mut bytes = TYPED.to_vec();
        bytes.extend_from_slice(&0u64.to_le_bytes());
        Self { bytes, handles: Vec::new() }
    }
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
    /// The handle goes with the handoff; it must carry TRANSFER (`Service::stopped` refuses otherwise).
    pub fn handle(&mut self, handle: Handle) -> &mut Self {
        let (kind, rights) = info(handle).unwrap_or((u64::MAX, 0));
        self.u64(kind << 32 | rights as u64);
        self.handles.push(handle);
        if self.bytes.starts_with(TYPED) {
            self.bytes[TYPED.len()..HEADER].copy_from_slice(&(self.handles.len() as u64).to_le_bytes());
        }
        self
    }
}

/// Reads a `Writer`'s handoff back. None at any short or missing field, at a handle whose kind or rights differ
/// from what was recorded, and from the start if the handle count differs: the next run then starts cold.
pub struct Reader<'a> {
    bytes: &'a [u8],
    handles: &'a [Handle],
    at: usize,
    handle: usize,
    typed: bool,
    failed: bool,
}
impl<'a> Reader<'a> {
    pub fn new(handoff: &'a Handoff) -> Self {
        let (bytes, handles) = (&handoff.bytes[..], &handoff.handles[..]);
        if !bytes.starts_with(TYPED) || bytes.len() < HEADER {
            return Self { bytes, handles, at: 0, handle: 0, typed: false, failed: false };
        }
        let count = u64::from_le_bytes(bytes[TYPED.len()..HEADER].try_into().unwrap());
        let failed = count != handles.len() as u64;
        if failed {
            println!("service: handoff refused: {} handles where {count} were written; starting cold", handles.len());
        }
        Self { bytes, handles, at: HEADER, handle: 0, typed: true, failed }
    }
    pub fn u64(&mut self) -> Option<u64> {
        if self.failed { return None; }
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
        if self.failed { return None; }
        let expected = if self.typed { Some(self.u64()?) } else { None };
        let handle = *self.handles.get(self.handle)?;
        if let Some(expected) = expected {
            let (kind, rights) = info(handle)?;
            if kind << 32 | rights as u64 != expected {
                println!("service: handoff refused: handle {} is kind {kind} rights {rights:#x}, written as kind {} rights {:#x}",
                    self.handle, expected >> 32, expected as u32);
                self.failed = true;
                return None;
            }
        }
        self.handle += 1;
        Some(handle)
    }
    /// The next handle, if it is also of `kind` with at least `rights`.
    pub fn handle_of(&mut self, kind: u64, rights: u32) -> Option<Handle> {
        let handle = self.handle()?;
        let (actual, held) = info(handle)?;
        (actual == kind && held & rights == rights).then_some(handle).or_else(|| { self.failed = true; None })
    }
    /// True once every field and handle has been read.
    pub fn done(&self) -> bool {
        !self.failed && self.at == self.bytes.len() && self.handle == self.handles.len()
    }
}
