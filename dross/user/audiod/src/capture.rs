//! Version 2 capture: microphones.
//!
//! A `capture` endpoint is one program's microphone session, and only a
//! program given microphone authority holds one. CAPTURE_START turns the
//! microphones on (if no other session has), CAPTURE_READ returns the frames
//! queued for this session since its last read, and CAPTURE_STOP or closing
//! the endpoint ends it; the microphones go off with the last session. A
//! `monitor` endpoint (the system's microphone indicator) accepts only
//! CAPTURE_STATE and CAPTURE_WATCH: how many sessions are capturing, never
//! audio. CAPTURE_WATCH carries the count the caller last saw in `value` and is
//! answered when the count differs from it, or at the request's deadline.
//!
//! Requests are the 32 bytes `stream` uses (version 2, operation, request ID,
//! absolute deadline within 2 s, value, zero). `value` is CAPTURE_READ's frame
//! limit and zero otherwise. Replies are 32 bytes:
//!
//! | Offset | Field |
//! | --- | --- |
//! | 0 | Version, u32: 2 |
//! | 4 | Status, i32: 0 or a native Error |
//! | 8 | Request ID, u64 |
//! | 16 | CAPTURE_READ: frames that follow; otherwise 0 |
//! | 20 | Channels, u32 |
//! | 24 | Bits 0..16: sessions capturing; bits 16..32: this session's frames dropped since its last read, saturating |
//! | 28 | Sample rate, u32 |
//!
//! CAPTURE_READ's frames follow the header in the same message: S16 LE,
//! interleaved, one channel per microphone. A session that doesn't read keeps
//! only its newest QUEUE_FRAMES. Dropped frames are also how a session sees the
//! microphones' owner being replaced: its endpoint stays open across the
//! restart, and the time the microphones were off is reported as dropped.
use alloc::{collections::VecDeque, vec::Vec};
use dross_abi::Error;

pub const VERSION: u32 = crate::stream::VERSION;
pub const CAPTURE_START: u32 = 8;
pub const CAPTURE_READ: u32 = 9;
pub const CAPTURE_STOP: u32 = 10;
pub const CAPTURE_STATE: u32 = 11;
pub const CAPTURE_WATCH: u32 = 12;
pub const MESSAGE_BYTES: usize = 32;
pub const RATE: u32 = crate::RATE;
/// Per-session queue bound: one second.
pub const QUEUE_FRAMES: usize = RATE as usize;
/// One reply carries at most this many frames, so it fits a channel message at eight channels.
pub const MAX_READ_FRAMES: u32 = 2048;
pub const MAX_CHANNELS: usize = 8;
pub const MAX_SESSIONS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Endpoint {
    Capture,
    Monitor,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub op: u32,
    pub id: u64,
    pub deadline: u64,
    pub value: u32,
}
impl Request {
    pub fn encode(self) -> [u8; MESSAGE_BYTES] {
        let mut b = [0; MESSAGE_BYTES];
        b[0..4].copy_from_slice(&VERSION.to_le_bytes());
        b[4..8].copy_from_slice(&self.op.to_le_bytes());
        b[8..16].copy_from_slice(&self.id.to_le_bytes());
        b[16..24].copy_from_slice(&self.deadline.to_le_bytes());
        b[24..28].copy_from_slice(&self.value.to_le_bytes());
        b
    }
    /// Shape, endpoint permission, handle count and deadline, before anything else.
    pub fn check(bytes: &[u8], handles: usize, endpoint: Endpoint, now: u64) -> Result<Self, Error> {
        if bytes.len() != MESSAGE_BYTES || handles != 0 {
            return Err(Error::InvalidArgs);
        }
        let w = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let r = Self {
            op: w(4),
            id: u64::from_le_bytes(bytes[8..16].try_into().unwrap()),
            deadline: u64::from_le_bytes(bytes[16..24].try_into().unwrap()),
            value: w(24),
        };
        let allowed = match endpoint {
            Endpoint::Capture => matches!(r.op, CAPTURE_START | CAPTURE_READ | CAPTURE_STOP | CAPTURE_STATE),
            Endpoint::Monitor => matches!(r.op, CAPTURE_STATE | CAPTURE_WATCH),
        };
        let fields = match r.op {
            CAPTURE_READ => (1..=MAX_READ_FRAMES).contains(&r.value),
            CAPTURE_WATCH => r.value <= MAX_SESSIONS as u32,
            _ => r.value == 0,
        };
        if w(0) != VERSION || w(28) != 0 || !allowed || !fields {
            return Err(Error::InvalidArgs);
        }
        if r.deadline <= now {
            return Err(Error::TimedOut);
        }
        if r.deadline > now.saturating_add(2_000_000_000) {
            return Err(Error::OutOfRange);
        }
        Ok(r)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reply {
    pub status: i32,
    pub id: u64,
    pub frames: u32,
    pub channels: u32,
    pub capturing: u16,
    pub dropped: u16,
    pub rate: u32,
}
impl Reply {
    pub fn encode(self) -> [u8; MESSAGE_BYTES] {
        let mut b = [0; MESSAGE_BYTES];
        b[0..4].copy_from_slice(&VERSION.to_le_bytes());
        b[4..8].copy_from_slice(&self.status.to_le_bytes());
        b[8..16].copy_from_slice(&self.id.to_le_bytes());
        b[16..20].copy_from_slice(&self.frames.to_le_bytes());
        b[20..24].copy_from_slice(&self.channels.to_le_bytes());
        b[24..26].copy_from_slice(&self.capturing.to_le_bytes());
        b[26..28].copy_from_slice(&self.dropped.to_le_bytes());
        b[28..32].copy_from_slice(&self.rate.to_le_bytes());
        b
    }
    /// The header and the samples that follow it.
    pub fn decode(bytes: &[u8]) -> Option<(Self, &[u8])> {
        if bytes.len() < MESSAGE_BYTES {
            return None;
        }
        let w = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let reply = Self {
            status: w(4) as i32,
            id: u64::from_le_bytes(bytes[8..16].try_into().unwrap()),
            frames: w(16),
            channels: w(20),
            capturing: w(24) as u16,
            dropped: (w(24) >> 16) as u16,
            rate: w(28),
        };
        let samples = &bytes[MESSAGE_BYTES..];
        (w(0) == VERSION
            && reply.channels as usize <= MAX_CHANNELS
            && samples.len() == reply.frames as usize * reply.channels as usize * 2)
            .then_some((reply, samples))
    }
}

struct Session {
    key: u64,
    endpoint: Endpoint,
    capturing: bool,
    queue: VecDeque<i16>,
    dropped: u16,
    /// An unanswered CAPTURE_WATCH: its request.
    watch: Option<Request>,
}

/// Every open endpoint's state. The hardware owner turns the microphones on
/// exactly while `capturing()` is nonzero and feeds what they produce to `push`.
pub struct Captures {
    channels: usize,
    sessions: Vec<Session>,
}
impl Captures {
    pub fn new(channels: usize) -> Self {
        assert!((1..=MAX_CHANNELS).contains(&channels));
        Self { channels, sessions: Vec::new() }
    }
    /// A new endpoint, identified by the owner's `key`.
    pub fn open(&mut self, key: u64, endpoint: Endpoint) -> Result<(), Error> {
        if self.sessions.iter().any(|s| s.key == key) {
            return Err(Error::InvalidArgs);
        }
        if self.sessions.iter().filter(|s| s.endpoint == endpoint).count() >= MAX_SESSIONS {
            return Err(Error::NoResources);
        }
        self.sessions.push(Session { key, endpoint, capturing: false, queue: VecDeque::new(), dropped: 0, watch: None });
        Ok(())
    }
    /// The endpoint closed: its session ends and its queued audio is discarded.
    pub fn close(&mut self, key: u64) {
        self.sessions.retain(|s| s.key != key);
    }
    /// The kind of endpoint `key` is; an unknown key gets the monitor's permissions.
    pub fn kind(&self, key: u64) -> Endpoint {
        self.sessions.iter().find(|s| s.key == key).map_or(Endpoint::Monitor, |s| s.endpoint)
    }
    pub fn capturing(&self) -> usize {
        self.sessions.iter().filter(|s| s.capturing).count()
    }
    /// Whole interleaved frames from the microphones, to every capturing session.
    pub fn push(&mut self, samples: &[i16]) {
        let limit = QUEUE_FRAMES * self.channels;
        for session in self.sessions.iter_mut().filter(|s| s.capturing) {
            session.queue.extend(samples.iter().copied());
            let excess = session.queue.len().saturating_sub(limit).next_multiple_of(self.channels);
            if excess > 0 {
                session.queue.drain(..excess.min(session.queue.len()));
                session.dropped = session.dropped.saturating_add((excess / self.channels).min(u16::MAX as usize) as u16);
            }
        }
    }
    /// Every session, for an owner's restart handoff: key, kind and whether it is capturing.
    pub fn sessions(&self) -> Vec<(u64, Endpoint, bool)> {
        self.sessions.iter().map(|s| (s.key, s.endpoint, s.capturing)).collect()
    }
    /// A session an earlier run of the owner handed over, with its endpoint still open.
    pub fn restore(&mut self, key: u64, endpoint: Endpoint, capturing: bool) -> Result<(), Error> {
        self.open(key, endpoint)?;
        self.sessions.last_mut().unwrap().capturing = capturing;
        Ok(())
    }
    /// The microphones were off for `frames` while sessions stayed open (the owner restarted): each capturing
    /// session's next read reports them as dropped, so a recording can keep its time.
    pub fn gap(&mut self, frames: u64) {
        for session in self.sessions.iter_mut().filter(|s| s.capturing) {
            session.dropped = session.dropped.saturating_add(frames.min(u16::MAX as u64) as u16);
        }
    }
    /// The microphones failed: every session stops, as if each had sent CAPTURE_STOP.
    pub fn stop_all(&mut self) {
        for session in &mut self.sessions {
            session.capturing = false;
            session.queue.clear();
        }
    }
    /// When the earliest held CAPTURE_WATCH is due an answer even if nothing changes: for an owner that sleeps until
    /// something happens.
    pub fn next_watch(&self) -> Option<u64> {
        self.sessions.iter().filter_map(|s| s.watch.map(|w| w.deadline)).min()
    }
    /// Replies now due to held CAPTURE_WATCH requests, by endpoint key.
    pub fn watches(&mut self, now: u64) -> Vec<(u64, Vec<u8>)> {
        let capturing = self.capturing();
        let channels = self.channels as u32;
        let mut due = Vec::new();
        for session in &mut self.sessions {
            if let Some(watch) = session.watch.filter(|w| w.value as usize != capturing || now >= w.deadline) {
                session.watch = None;
                let reply = Reply { status: 0, id: watch.id, frames: 0, channels, capturing: capturing as u16, dropped: 0, rate: RATE };
                due.push((session.key, reply.encode().to_vec()));
            }
        }
        due
    }
    /// One checked request from endpoint `key`: the reply message, or `None`
    /// for a CAPTURE_WATCH that `watches` answers later.
    pub fn handle(&mut self, key: u64, request: Request) -> Option<Vec<u8>> {
        let channels = self.channels;
        let mut reply = Reply { status: 0, id: request.id, frames: 0, channels: channels as u32, capturing: 0, dropped: 0, rate: RATE };
        let mut samples = Vec::new();
        match self.sessions.iter_mut().find(|s| s.key == key) {
            None => reply.status = Error::BadHandle as i32,
            Some(session) => match request.op {
                // One at a time: a second watch while one is held is refused.
                CAPTURE_WATCH if session.watch.is_some() => reply.status = Error::Busy as i32,
                CAPTURE_WATCH => {
                    session.watch = Some(request);
                    return None;
                }
                CAPTURE_START => session.capturing = true,
                CAPTURE_STOP => {
                    session.capturing = false;
                    session.queue.clear();
                }
                // Not started.
                CAPTURE_READ if !session.capturing => reply.status = Error::ShouldWait as i32,
                CAPTURE_READ => {
                    let frames = (session.queue.len() / channels).min(request.value as usize);
                    samples.reserve(frames * channels * 2);
                    for sample in session.queue.drain(..frames * channels) {
                        samples.extend_from_slice(&sample.to_le_bytes());
                    }
                    reply.frames = frames as u32;
                    reply.dropped = core::mem::take(&mut session.dropped);
                }
                _ => {}
            },
        }
        reply.capturing = self.capturing().min(u16::MAX as usize) as u16;
        let mut message = reply.encode().to_vec();
        message.extend_from_slice(&samples);
        Some(message)
    }
    /// A request that failed its check.
    pub fn refuse(&self, id: u64, error: Error) -> Vec<u8> {
        Reply { status: error as i32, id, frames: 0, channels: self.channels as u32, capturing: self.capturing() as u16, dropped: 0, rate: RATE }
            .encode()
            .to_vec()
    }
}

/// A microphone sample as S16: full scale maps to full scale, anything beyond saturates.
pub fn s16(sample: f32) -> i16 {
    if sample.is_nan() {
        return 0;
    }
    let scaled = sample * 32768.0;
    if scaled >= 32767.0 {
        i16::MAX
    } else if scaled <= -32768.0 {
        i16::MIN
    } else {
        // Round half away from zero without `std`.
        (scaled + if scaled < 0.0 { -0.5 } else { 0.5 }) as i16
    }
}

/// The `microphone` (capture) and `microphone/state` (monitor) broker services over a `Captures`.
/// The hardware owner calls `poll`, powers its microphones while `captures.capturing()` is nonzero and feeds
/// `captures.push`.
#[cfg(any(feature = "client", feature = "native"))]
pub mod server {
    use super::*;
    use dross_rt::{
        Handle,
        deadline::{Deadline, Duration},
        owned::{self, Channel, OwnedHandle},
        protocol::{directory, schema},
        sys,
    };

    pub struct Server {
        providers: Vec<(OwnedHandle, Endpoint)>,
        clients: Vec<(u64, OwnedHandle)>,
        pub captures: Captures,
        next: u64,
        /// Where offers and requests are signalled (`bind`), for an owner that waits rather than polls.
        notify: Option<(Handle, u64)>,
    }
    impl Server {
        /// Registers both names on the broker admin connection `admin`, which this takes.
        /// `resumed`: an earlier run of this program registered on the same connection (an init `service`).
        pub fn register(admin: Handle, channels: usize, resumed: bool) -> Result<Self, Error> {
            // SAFETY: init gave this channel end to this process alone.
            let admin = unsafe { OwnedHandle::from_raw(admin) };
            let mut admin = if resumed { directory::Client::resumed(admin) } else { directory::Client::new(admin) };
            let mut providers = Vec::new();
            for (name, kind) in [("microphone", Endpoint::Capture), ("microphone/state", Endpoint::Monitor)] {
                let (ours, theirs) = Channel::pair()?;
                admin
                    .register(name, schema::PROTOCOL_MICROPHONE, directory::ENDPOINT_RIGHTS, theirs.into_untyped(), Deadline::from_now(Duration::from_secs(10)))
                    .map_err(|_| Error::NotFound)?;
                providers.push((ours.into_untyped(), kind));
            }
            // The admin connection stays open for as long as the services exist.
            core::mem::forget(admin);
            Ok(Self { providers, clients: Vec::new(), captures: Captures::new(channels), next: 1, notify: None })
        }
        /// For the owner's restart: the provider channels and every open endpoint go to the next run, so no
        /// program's connection closes and none has to connect again. Queued audio and a held watch do not go:
        /// a capturing session reads a gap, and a watcher's request times out and is sent again.
        pub fn hand_over(&self, w: &mut dross_rt::service::Writer) {
            w.u64(self.next).u64(self.providers.len() as u64);
            for (provider, kind) in &self.providers {
                w.u64((*kind == Endpoint::Capture) as u64).handle(provider.as_handle().as_raw());
            }
            let sessions = self.captures.sessions();
            w.u64(self.clients.len() as u64);
            for (key, endpoint) in &self.clients {
                let (_, kind, capturing) = sessions.iter().find(|s| s.0 == *key).copied().unwrap_or((*key, Endpoint::Monitor, false));
                w.u64(*key).u64((kind == Endpoint::Capture) as u64).u64(capturing as u64).handle(endpoint.as_handle().as_raw());
            }
        }
        /// The server an earlier run handed over. None if the handoff does not read.
        pub fn resume(r: &mut dross_rt::service::Reader, channels: usize) -> Option<Self> {
            let kind = |capture: u64| if capture != 0 { Endpoint::Capture } else { Endpoint::Monitor };
            let next = r.u64()?;
            let mut providers = Vec::new();
            for _ in 0..r.u64()? {
                let provider = kind(r.u64()?);
                // SAFETY: the handoff moved this handle to this process alone.
                providers.push((unsafe { OwnedHandle::from_raw(r.handle()?) }, provider));
            }
            let mut captures = Captures::new(channels);
            let mut clients = Vec::new();
            for _ in 0..r.u64()? {
                let (key, endpoint, capturing) = (r.u64()?, kind(r.u64()?), r.u64()? != 0);
                // SAFETY: as above.
                let handle = unsafe { OwnedHandle::from_raw(r.handle()?) };
                captures.restore(key, endpoint, capturing).ok()?;
                clients.push((key, handle));
            }
            Some(Self { providers, clients, captures, next, notify: None })
        }
        /// Signals `bits` on `notify` for every offer and request from now on, this server's endpoints and those it
        /// accepts later, so the owner can wait on `notify` (and `Captures::next_watch`) instead of polling.
        pub fn bind(&mut self, notify: Handle, bits: u64) -> Result<(), Error> {
            for (provider, _) in &self.providers {
                sys::channel_bind(provider.as_handle().as_raw(), notify, bits)?;
            }
            for (_, endpoint) in &self.clients {
                sys::channel_bind(endpoint.as_handle().as_raw(), notify, bits)?;
            }
            self.notify = Some((notify, bits));
            Ok(())
        }
        /// Accepts offered endpoints and answers every pending request.
        pub fn poll(&mut self) {
            for (provider, kind) in &self.providers {
                while let Ok(message) = owned::receive(provider.as_handle(), Deadline::IMMEDIATE) {
                    let Ok(offer) = directory::decode_offer(message) else { continue };
                    let key = self.next;
                    let status = match self.captures.open(key, *kind) {
                        Ok(()) => {
                            self.next += 1;
                            if let Some((notify, bits)) = self.notify {
                                let _ = sys::channel_bind(offer.endpoint.as_handle().as_raw(), notify, bits);
                            }
                            self.clients.push((key, offer.endpoint));
                            0
                        }
                        Err(_) => schema::STATUS_LIMIT,
                    };
                    if let Ok(reply) = directory::offer_reply(offer.id, status) {
                        let _ = owned::try_send(provider.as_handle(), reply);
                    }
                }
            }
            let now = sys::clock();
            let mut closed = Vec::new();
            for (key, endpoint) in &self.clients {
                let raw = endpoint.as_handle().as_raw();
                let mut bytes = [0u8; 64];
                let mut handles = [Handle(0); 4];
                loop {
                    match sys::channel_read(raw, &mut bytes, &mut handles, 0) {
                        Ok((length, count)) => {
                            for handle in &handles[..count] {
                                let _ = sys::close(*handle);
                            }
                            let id = if length >= 16 { u64::from_le_bytes(bytes[8..16].try_into().unwrap()) } else { 0 };
                            let reply = match Request::check(&bytes[..length], count, self.captures.kind(*key), now) {
                                Ok(request) => self.captures.handle(*key, request),
                                Err(error) => Some(self.captures.refuse(id, error)),
                            };
                            if reply.is_some_and(|reply| sys::channel_write(raw, &reply, &[]).is_err()) {
                                closed.push(*key);
                                break;
                            }
                        }
                        Err(Error::ShouldWait | Error::TimedOut) => break,
                        Err(_) => {
                            closed.push(*key);
                            break;
                        }
                    }
                }
            }
            for key in closed {
                self.close(key);
            }
            self.watches();
        }
        /// Sends the watch replies now due.
        pub fn watches(&mut self) {
            for (key, reply) in self.captures.watches(sys::clock()) {
                let failed = self.clients.iter().find(|c| c.0 == key).is_some_and(|c| sys::channel_write(c.1.as_handle().as_raw(), &reply, &[]).is_err());
                if failed {
                    self.close(key);
                }
            }
        }
        fn close(&mut self, key: u64) {
            self.captures.close(key);
            self.clients.retain(|c| c.0 != key);
        }
    }
}

/// A program's side of a capture or monitor endpoint. One call at a time per endpoint.
#[cfg(any(feature = "client", feature = "native"))]
pub mod client {
    use super::*;
    use core::sync::atomic::{AtomicU64, Ordering};
    use dross_rt::{Handle, sys};
    static NEXT: AtomicU64 = AtomicU64::new(1);

    /// `deadline` is absolute monotonic nanoseconds, at most 2 s away.
    fn call(endpoint: Handle, op: u32, value: u32, deadline: u64) -> Result<(Reply, Vec<u8>), Error> {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        sys::channel_write(endpoint, &Request { op, id, deadline, value }.encode(), &[])?;
        let mut bytes = alloc::vec![0u8; MESSAGE_BYTES + MAX_READ_FRAMES as usize * MAX_CHANNELS * 2];
        let mut handles = [Handle(0); 1];
        // The service answers a watch at its deadline: allow the reply a little longer.
        let (length, count) = sys::channel_read(endpoint, &mut bytes, &mut handles, deadline.saturating_add(250_000_000))?;
        for handle in &handles[..count] {
            let _ = sys::close(*handle);
        }
        let (reply, samples) = Reply::decode(&bytes[..length]).ok_or(Error::InvalidArgs)?;
        if reply.id != id || count != 0 {
            return Err(Error::InvalidArgs);
        }
        match reply.status {
            0 => Ok((reply, samples.to_vec())),
            status => Err(Error::from_status(status as i64).unwrap_or(Error::InvalidArgs)),
        }
    }
    /// How many sessions are capturing now. Nonzero: show the microphone indicator.
    pub fn state(endpoint: Handle, deadline: u64) -> Result<u16, Error> {
        Ok(call(endpoint, CAPTURE_STATE, 0, deadline)?.0.capturing)
    }
    /// Device format and current state without enabling capture.
    pub fn information(endpoint: Handle, deadline: u64) -> Result<Reply, Error> {
        Ok(call(endpoint, CAPTURE_STATE, 0, deadline)?.0)
    }
    /// As `state`, returning when the count differs from `seen` or at `deadline`.
    pub fn watch(endpoint: Handle, seen: u16, deadline: u64) -> Result<u16, Error> {
        Ok(call(endpoint, CAPTURE_WATCH, (seen as u32).min(MAX_SESSIONS as u32), deadline)?.0.capturing)
    }
    pub fn start(endpoint: Handle, deadline: u64) -> Result<Reply, Error> {
        Ok(call(endpoint, CAPTURE_START, 0, deadline)?.0)
    }
    pub fn stop(endpoint: Handle, deadline: u64) -> Result<(), Error> {
        call(endpoint, CAPTURE_STOP, 0, deadline).map(|_| ())
    }
    /// Up to `frames` queued frames: the reply and its S16 LE interleaved samples.
    pub fn read(endpoint: Handle, frames: u32, deadline: u64) -> Result<(Reply, Vec<u8>), Error> {
        call(endpoint, CAPTURE_READ, frames, deadline)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const NOW: u64 = 1_000_000_000;
    fn request(op: u32, value: u32) -> Request {
        Request { op, id: 7, deadline: NOW + 1_000_000, value }
    }
    #[test]
    fn a_monitor_endpoint_can_only_ask_whether_capture_runs() {
        for op in [CAPTURE_START, CAPTURE_READ, CAPTURE_STOP] {
            let value = (op == CAPTURE_READ) as u32;
            assert!(Request::check(&request(op, value).encode(), 0, Endpoint::Capture, NOW).is_ok());
            assert_eq!(Request::check(&request(op, value).encode(), 0, Endpoint::Monitor, NOW), Err(Error::InvalidArgs));
        }
        assert!(Request::check(&request(CAPTURE_STATE, 0).encode(), 0, Endpoint::Monitor, NOW).is_ok());
        // Playback's operations, handles, stale and far deadlines, and oversized reads are refused.
        assert_eq!(Request::check(&request(crate::stream::STREAM_WRITE, 1).encode(), 0, Endpoint::Capture, NOW), Err(Error::InvalidArgs));
        assert_eq!(Request::check(&request(CAPTURE_STATE, 0).encode(), 1, Endpoint::Capture, NOW), Err(Error::InvalidArgs));
        assert_eq!(Request::check(&request(CAPTURE_READ, MAX_READ_FRAMES + 1).encode(), 0, Endpoint::Capture, NOW), Err(Error::InvalidArgs));
        assert_eq!(Request::check(&request(CAPTURE_READ, 0).encode(), 0, Endpoint::Capture, NOW), Err(Error::InvalidArgs));
        let mut late = request(CAPTURE_STATE, 0);
        late.deadline = NOW;
        assert_eq!(Request::check(&late.encode(), 0, Endpoint::Capture, NOW), Err(Error::TimedOut));
        late.deadline = NOW + 2_000_000_001;
        assert_eq!(Request::check(&late.encode(), 0, Endpoint::Capture, NOW), Err(Error::OutOfRange));
    }
    #[test]
    fn microphones_are_wanted_exactly_while_a_session_captures() {
        let mut captures = Captures::new(3);
        captures.open(1, Endpoint::Capture).unwrap();
        captures.open(2, Endpoint::Capture).unwrap();
        captures.open(9, Endpoint::Monitor).unwrap();
        assert_eq!(captures.open(1, Endpoint::Capture), Err(Error::InvalidArgs));
        assert_eq!(captures.capturing(), 0);
        // Nothing is queued for anyone before a start.
        captures.push(&[1, 2, 3]);
        let reply = captures.handle(1, request(CAPTURE_READ, 16)).unwrap();
        assert_eq!(Reply::decode(&reply).unwrap().0.status, Error::ShouldWait as i32);
        captures.handle(1, request(CAPTURE_START, 0));
        assert_eq!(captures.capturing(), 1);
        captures.push(&[1, 2, 3, 4, 5, 6]);
        captures.handle(2, request(CAPTURE_START, 0));
        captures.push(&[7, 8, 9]);
        let message = captures.handle(1, request(CAPTURE_READ, 2)).unwrap();
        let (reply, samples) = Reply::decode(&message).unwrap();
        assert_eq!((reply.frames, reply.channels, reply.capturing, reply.rate), (2, 3, 2, RATE));
        assert_eq!(samples, [1, 0, 2, 0, 3, 0, 4, 0, 5, 0, 6, 0]);
        let message = captures.handle(2, request(CAPTURE_READ, 16)).unwrap();
        assert_eq!(Reply::decode(&message).unwrap().1, [7, 0, 8, 0, 9, 0]);
        // The monitor sees the count and never samples.
        let (state, samples) = { let m = captures.handle(9, request(CAPTURE_STATE, 0)).unwrap(); let (r, s) = Reply::decode(&m).unwrap(); (r, s.to_vec()) };
        assert_eq!((state.capturing, state.frames, samples.len()), (2, 0, 0));
        // Stop discards what was queued; a closed endpoint stops too.
        captures.handle(1, request(CAPTURE_STOP, 0));
        assert_eq!(captures.capturing(), 1);
        captures.close(2);
        assert_eq!(captures.capturing(), 0);
        captures.handle(1, request(CAPTURE_START, 0));
        let message = captures.handle(1, request(CAPTURE_READ, 16)).unwrap();
        assert_eq!(Reply::decode(&message).unwrap().0.frames, 0);
        assert_eq!(Reply::decode(&captures.handle(5, request(CAPTURE_STATE, 0)).unwrap()).unwrap().0.status, Error::BadHandle as i32);
    }
    #[test]
    fn an_unread_session_keeps_only_its_newest_second() {
        let mut captures = Captures::new(2);
        captures.open(1, Endpoint::Capture).unwrap();
        captures.handle(1, request(CAPTURE_START, 0));
        let block: Vec<i16> = (0..2 * 1000).map(|i| (i / 2) as i16).collect();
        for _ in 0..50 {
            captures.push(&block);
        }
        let message = captures.handle(1, request(CAPTURE_READ, 4)).unwrap();
        let (reply, samples) = Reply::decode(&message).unwrap();
        assert_eq!((reply.frames, reply.dropped), (4, 2000));
        // 50,000 frames pushed, 48,000 kept: the oldest kept is frame 0 of the third block.
        assert_eq!(samples, [0, 0, 0, 0, 1, 0, 1, 0, 2, 0, 2, 0, 3, 0, 3, 0]);
        for key in 2..2 + MAX_SESSIONS as u64 - 1 {
            captures.open(key, Endpoint::Capture).unwrap();
        }
        assert_eq!(captures.open(99, Endpoint::Capture), Err(Error::NoResources));
    }
    #[test]
    fn a_watch_is_answered_when_the_count_changes_or_its_deadline_passes() {
        let mut captures = Captures::new(3);
        captures.open(1, Endpoint::Capture).unwrap();
        captures.open(9, Endpoint::Monitor).unwrap();
        assert!(Request::check(&request(CAPTURE_WATCH, 0).encode(), 0, Endpoint::Monitor, NOW).is_ok());
        assert_eq!(Request::check(&request(CAPTURE_WATCH, 0).encode(), 0, Endpoint::Capture, NOW), Err(Error::InvalidArgs));
        assert_eq!(captures.next_watch(), None);
        assert!(captures.handle(9, request(CAPTURE_WATCH, 0)).is_none());
        assert_eq!(captures.next_watch(), Some(NOW + 1_000_000));
        assert!(captures.watches(NOW).is_empty());
        let busy = captures.handle(9, request(CAPTURE_WATCH, 0)).unwrap();
        assert_eq!(Reply::decode(&busy).unwrap().0.status, Error::Busy as i32);
        captures.handle(1, request(CAPTURE_START, 0));
        let due = captures.watches(NOW);
        assert_eq!((due.len(), captures.next_watch()), (1, None));
        let (reply, samples) = Reply::decode(&due[0].1).unwrap();
        assert_eq!((due[0].0, reply.id, reply.capturing, samples.len()), (9, 7, 1, 0));
        // Seen 1, still 1: held until the deadline.
        assert!(captures.handle(9, request(CAPTURE_WATCH, 1)).is_none());
        assert!(captures.watches(NOW + 999_999).is_empty());
        assert_eq!(Reply::decode(&captures.watches(NOW + 1_000_000)[0].1).unwrap().0.capturing, 1);
        // A stale count is answered at once.
        assert!(captures.handle(9, request(CAPTURE_WATCH, 0)).is_none());
        assert_eq!(captures.watches(NOW).len(), 1);
        captures.stop_all();
        assert_eq!(captures.capturing(), 0);
    }
    #[test]
    fn sessions_survive_an_owner_restart_with_a_gap() {
        let mut before = Captures::new(3);
        before.open(1, Endpoint::Capture).unwrap();
        before.open(2, Endpoint::Capture).unwrap();
        before.open(9, Endpoint::Monitor).unwrap();
        before.handle(1, request(CAPTURE_START, 0));
        before.push(&[1, 2, 3]);
        let mut after = Captures::new(3);
        for (key, endpoint, capturing) in before.sessions() {
            after.restore(key, endpoint, capturing).unwrap();
        }
        assert_eq!((after.capturing(), after.kind(2), after.kind(9)), (1, Endpoint::Capture, Endpoint::Monitor));
        // What was queued is gone; the time the microphones were off is reported once, to the capturing session.
        after.gap(4800);
        after.push(&[7, 8, 9]);
        let message = after.handle(1, request(CAPTURE_READ, 16)).unwrap();
        let (reply, samples) = Reply::decode(&message).unwrap();
        assert_eq!((reply.frames, reply.dropped, samples), (1, 4800, &[7u8, 0, 8, 0, 9, 0][..]));
        assert_eq!(Reply::decode(&after.handle(1, request(CAPTURE_READ, 16)).unwrap()).unwrap().0.dropped, 0);
        after.handle(2, request(CAPTURE_START, 0));
        assert_eq!(Reply::decode(&after.handle(2, request(CAPTURE_READ, 16)).unwrap()).unwrap().0.dropped, 0);
        assert_eq!(after.restore(1, Endpoint::Capture, false), Err(Error::InvalidArgs));
    }
    #[test]
    fn samples_convert_with_saturation() {
        assert_eq!([s16(0.0), s16(0.5), s16(-0.5), s16(1.0), s16(-1.0), s16(3.0), s16(-3.0), s16(f32::NAN)], [0, 16384, -16384, 32767, -32768, 32767, -32768, 0]);
        assert_eq!(s16(1.4 / 32768.0), 1);
        assert_eq!(s16(-1.6 / 32768.0), -2);
    }
}
