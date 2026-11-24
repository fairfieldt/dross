//! A program's side of a playback stream that outlives its provider's restarts (ARCHITECTURE.md §2.5: "streams
//! survive a provider restart as a gap, not an error"; DRIVER-RESTART.md, "Clients reconnect").
//!
//! A `stream` endpoint is made by the provider's run, so it dies with that run: the program sees `PeerClosed`, or,
//! when a run hands its endpoints to the next one, the next run may not know the stream and refuses its writes
//! (`NotFound`). `Playback` then drops the old stream and asks for a new one on its factory: a connection to the
//! `audio` service (audiod::factory) made through the program's `audio-view`, the view of that service alone the
//! launcher has the broker make for it. The factory connection ends with the provider's run too; the program then
//! connects through its view again, which the broker answers UNAVAILABLE until the next run has registered. The
//! view is the broker's, so it outlives the launcher's runs as well as the provider's. Meanwhile each write looks
//! for the answer without waiting (but for `QUICK_WAIT` right after asking, which covers a quick restart) and
//! returns its frames as `Wrote::Dropped`: the program hears a gap and goes on writing. An unanswered request is
//! asked again, within `reconnect::Policy`'s bound. Only when the bound has passed, or the view itself has gone,
//! does a write fail. A call waits at most `WRITE_WAIT` and a little for a write's answer, `QUICK_WAIT` for an
//! open's, and `CONNECT_WAIT` for the broker to answer a connection (at once, but for a provider slow to take it).
//!
//! The core is generic over a `Transport` so the reconnect logic is tested on the host; `Channels` is the real one.
use crate::stream::MAX_WRITE_FRAMES;
use alloc::format;
use dross_abi::Error;
use dross_rt::reconnect::Policy;

/// The deadline a STREAM_OPEN carries; an unanswered one is asked again on a new connection.
pub const OPEN_WAIT: u64 = 1_000_000_000;
/// How long past its deadline an open's answer is still looked for.
pub const OPEN_GRACE: u64 = 250_000_000;
/// How long a write waits for the answer to an open it has just asked.
pub const QUICK_WAIT: u64 = 50_000_000;
/// The deadline a STREAM_WRITE carries; its answer is waited for until 100 ms after.
pub const WRITE_WAIT: u64 = 1_000_000_000;
/// How long a connection through the view may wait: past the broker's own bound on a provider taking a connection
/// (2 s), so the broker always answers first. A view whose answer never came is one the broker has retired.
pub const CONNECT_WAIT: u64 = 3_000_000_000;

/// What became of the frames given to `Playback::write`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wrote {
    /// Queued; the stream now holds this many frames.
    Queued(u32),
    /// The stream is full: nothing was queued. Send the same frames again once some have played.
    Full(u32),
    /// The provider is between runs, or slow to answer: these frames were dropped, and the program hears a gap.
    Dropped(u32),
}

/// How a `Playback` reaches its provider: the system's channels, or a fake in tests.
pub trait Transport {
    type Stream;
    /// Monotonic nanoseconds.
    fn now(&self) -> u64;
    /// Whether this transport has anything to open streams with.
    fn can_open(&self) -> bool;
    /// Sends one STREAM_OPEN carrying `deadline`. `PeerClosed` or `BadHandle`: the opener itself has gone.
    fn ask_open(&mut self, id: u64, deadline: u64) -> Result<(), Error>;
    /// The answer to the STREAM_OPEN `id`, waiting until `until` at most; answers to earlier ones are dropped.
    /// Ok(None): none yet. Err: the provider refused it (its status), or the opener has gone.
    fn opened(&mut self, id: u64, until: u64) -> Result<Option<Self::Stream>, Error>;
    /// One STREAM_WRITE and its answer: (status, frames queued). An `Err` is an exchange that failed: `PeerClosed`
    /// or `BadHandle` when the stream's run has gone, `TimedOut` when no answer came.
    fn write(&mut self, stream: &Self::Stream, id: u64, pcm: &[u8], deadline: u64) -> Result<(i32, u32), Error>;
    fn log(&mut self, line: &str);
}

/// Whether an answer on a stream means its run has gone (or never knew it), so a new stream is needed.
pub fn refused(error: Error) -> bool {
    matches!(error, Error::PeerClosed | Error::BadHandle | Error::NotFound)
}

/// Whether a refused write may go through later: the provider was slow (the request outlived its deadline) or
/// short of memory. The frames are dropped; the stream is kept.
fn transient(error: Error) -> bool {
    matches!(error, Error::TimedOut | Error::ShouldWait | Error::NoMemory | Error::Busy)
}

/// Since a stream was lost (or the first open failed): when, the next try, and how much was dropped.
#[derive(Clone, Copy, Debug)]
struct Gap {
    since: u64,
    next_try: u64,
    dropped: u64,
    /// A stream was lost (rather than none opened yet): its return is logged.
    lost: bool,
}

pub struct Playback<T: Transport> {
    transport: T,
    stream: Option<T::Stream>,
    policy: Policy,
    next_id: u64,
    gap: Option<Gap>,
    /// The STREAM_OPEN asked and not yet answered: its ID and deadline.
    pending: Option<(u64, u64)>,
    /// The bound passed, or the opener went: every write fails from now on.
    gone: bool,
    /// Gaps so far that ended with a new stream.
    pub recovered: u32,
}

impl<T: Transport> Playback<T> {
    /// `stream`, if the program was given one; without, the first write opens one.
    pub fn new(transport: T, stream: Option<T::Stream>, policy: Policy) -> Self {
        Self { transport, stream, policy, next_id: 1, gap: None, pending: None, gone: false, recovered: 0 }
    }
    pub fn transport(&self) -> &T {
        &self.transport
    }
    /// Whether there is a stream now (false while between runs).
    pub fn connected(&self) -> bool {
        self.stream.is_some()
    }
    /// Whether writes can still succeed: false once the reconnect bound has passed or the opener has gone.
    pub fn alive(&self) -> bool {
        !self.gone
    }
    fn id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// Writes 48 kHz S16 LE stereo frames, at most one second of them. See `Wrote`. Fails only on frames the
    /// protocol can't carry, an answer that isn't about the provider's run, or when no new stream can be had.
    pub fn write(&mut self, pcm: &[u8]) -> Result<Wrote, Error> {
        let frames = pcm.len() / crate::FRAME_BYTES as usize;
        if pcm.is_empty() || pcm.len() % crate::FRAME_BYTES as usize != 0 || frames > MAX_WRITE_FRAMES as usize {
            return Err(Error::InvalidArgs);
        }
        let frames = frames as u32;
        // At most two streams per call: the one held, and a new one if that has gone.
        for _ in 0..2 {
            if self.stream.is_none() && !self.reopen()? {
                return Ok(self.dropped(frames));
            }
            let id = self.id();
            let deadline = self.transport.now().saturating_add(WRITE_WAIT);
            let stream = self.stream.as_ref().expect("a stream");
            match self.transport.write(stream, id, pcm, deadline) {
                Ok((0, queued)) => return Ok(Wrote::Queued(queued)),
                Ok((status, queued)) if status == Error::ShouldWait as i32 => return Ok(Wrote::Full(queued)),
                Ok((status, _)) => match Error::from_status(status as i64).unwrap_or(Error::InvalidArgs) {
                    error if refused(error) => self.lose(error),
                    error if transient(error) => return Ok(self.dropped(frames)),
                    error => return Err(error),
                },
                Err(error) if transient(error) => return Ok(self.dropped(frames)),
                Err(error) if refused(error) => self.lose(error),
                Err(error) => return Err(error),
            }
        }
        Ok(self.dropped(frames))
    }

    fn dropped(&mut self, frames: u32) -> Wrote {
        if let Some(gap) = &mut self.gap {
            gap.dropped += frames as u64;
        }
        Wrote::Dropped(frames)
    }

    /// The stream's run has gone: what it held goes with it, and a gap starts.
    fn lose(&mut self, why: Error) {
        self.stream = None;
        let now = self.transport.now();
        self.gap = Some(Gap { since: now, next_try: now, dropped: 0, lost: true });
        self.transport.log(&format!("audio stream: lost ({why:?}); opening another"));
    }

    /// Looks for a new stream, asking for one if due. Ok(false): none yet (the frames are dropped). Err: never.
    fn reopen(&mut self) -> Result<bool, Error> {
        if self.gone {
            return Err(Error::PeerClosed);
        }
        let now = self.transport.now();
        if !self.transport.can_open() {
            return self.give_up(now, Error::PeerClosed, "nothing to open another with");
        }
        let gap = *self.gap.get_or_insert(Gap { since: now, next_try: now, dropped: 0, lost: false });
        if now.saturating_sub(gap.since) > self.policy.total.as_nanos() {
            return self.give_up(now, Error::PeerClosed, "no provider within the bound");
        }
        let (id, deadline, wait) = match self.pending {
            Some((id, deadline)) => (id, deadline, now),
            None if now < gap.next_try => return Ok(false),
            None => {
                let (id, deadline) = (self.id(), now.saturating_add(OPEN_WAIT));
                match self.transport.ask_open(id, deadline) {
                    Ok(()) => self.pending = Some((id, deadline)),
                    Err(error @ (Error::PeerClosed | Error::BadHandle)) => {
                        return self.give_up(now, error, "the opener has gone");
                    }
                    Err(_) => return Ok(self.try_later()),
                }
                (id, deadline, now.saturating_add(QUICK_WAIT))
            }
        };
        match self.transport.opened(id, wait) {
            Ok(Some(stream)) => {
                self.stream = Some(stream);
                self.pending = None;
                self.gap = None;
                if gap.lost {
                    self.recovered += 1;
                    let ms = self.transport.now().saturating_sub(gap.since) / 1_000_000;
                    self.transport.log(&format!(
                        "audio stream: a new stream after a gap of {ms} ms, {} frames dropped",
                        gap.dropped
                    ));
                }
                Ok(true)
            }
            Ok(None) if self.transport.now() < deadline.saturating_add(OPEN_GRACE) => Ok(false),
            Ok(None) => Ok(self.try_later()),
            Err(error @ (Error::PeerClosed | Error::BadHandle)) => self.give_up(now, error, "the opener has gone"),
            Err(_) => Ok(self.try_later()),
        }
    }

    /// The open asked (if any) is given up on; the next goes after the policy's pause.
    fn try_later(&mut self) -> bool {
        self.pending = None;
        let next_try = self.transport.now().saturating_add(self.policy.pause.as_nanos());
        if let Some(gap) = &mut self.gap {
            gap.next_try = next_try;
        }
        false
    }

    fn give_up(&mut self, now: u64, error: Error, why: &str) -> Result<bool, Error> {
        if !self.gone {
            self.gone = true;
            let ms = self.gap.map_or(0, |gap| now.saturating_sub(gap.since) / 1_000_000);
            self.transport.log(&format!("audio stream: ended after {ms} ms without one: {why}"));
        }
        self.stream = None;
        self.pending = None;
        Err(error)
    }
}


/// The request ID a 32-byte reply answers.
pub fn reply_id(reply: &[u8]) -> Option<u64> {
    (reply.len() == crate::stream::MESSAGE_BYTES).then(|| u64::from_le_bytes(reply[8..16].try_into().unwrap()))
}

#[cfg(any(feature = "client", feature = "native"))]
pub use system::{Channels, from_bootstrap};

#[cfg(any(feature = "client", feature = "native"))]
mod system {
    use super::*;
    use crate::stream::{self as st, Request};
    use dross_abi::vm;
    use dross_rt::{
        Handle,
        bootstrap::Bootstrap,
        deadline::Deadline,
        owned::{self, BorrowedHandle, Message, OwnedHandle},
        protocol::{
            directory::{self, ClientError},
            schema,
        },
        reconnect, sys,
    };

    /// A program's view of the `audio` service, and its factory connection through it, over the system's channels.
    pub struct Channels {
        /// None once the broker has retired it: nothing can be opened any more.
        view: Option<directory::Client>,
        /// None until connected, and again once the provider's run it reached has gone.
        factory: Option<OwnedHandle>,
    }
    impl Channels {
        /// `view`: the program's `audio-view`.
        pub fn new(view: Option<OwnedHandle>) -> Self {
            Self { view: view.map(directory::Client::new), factory: None }
        }

        /// The factory, connecting through the view if there is none. `ShouldWait`: no provider to reach yet (between
        /// runs, or slow to take the connection); `PeerClosed`: the view has gone.
        fn factory(&mut self) -> Result<Handle, Error> {
            if let Some(factory) = &self.factory {
                return Ok(factory.as_handle().as_raw());
            }
            let view = self.view.as_mut().ok_or(Error::PeerClosed)?;
            let until = Deadline::from_now(dross_rt::deadline::Duration::from_nanos(CONNECT_WAIT));
            match view.connect(crate::factory::NAME, schema::PROTOCOL_AUDIO, directory::ENDPOINT_RIGHTS, until) {
                Ok(connection) => {
                    let raw = connection.endpoint.as_handle().as_raw();
                    self.factory = Some(connection.endpoint);
                    Ok(raw)
                }
                Err(error) if reconnect::retryable(&error) => Err(Error::ShouldWait),
                // Refused for now (the provider is full or timed out taking it): another try, within the bound.
                Err(ClientError::Status(_)) => Err(Error::ShouldWait),
                Err(error) => {
                    sys::log(&alloc::format!("audio stream: the view has gone: {error:?}"));
                    self.view = None;
                    Err(Error::PeerClosed)
                }
            }
        }
    }

    /// A playback through the `audio-view` the launcher gives a program, taken from its bootstrap, or None if it has
    /// none. The view becomes the `Playback`'s.
    pub fn from_bootstrap(b: &Bootstrap) -> Option<Playback<Channels>> {
        // SAFETY: the launcher moved the view to this program, and only this takes it.
        b.handle("audio-view").map(|view| unsafe { Playback::from_view(view) })
    }

    impl Playback<Channels> {
        /// Open a real stream without submitting samples. False means a bounded
        /// provider restart is still in progress; retry without inventing audio.
        pub fn connect(&mut self) -> Result<bool, Error> {
            if self.connected() { Ok(true) } else { self.reopen() }
        }

        /// Discard queued samples by closing this private stream. A subsequent
        /// write opens a fresh stream through the retained delegated factory.
        pub fn discard_queued(&mut self) {
            self.stream = None;
            self.pending = None;
            self.gap = None;
        }

        /// Read the provider's queue, used to finish an exact drain before
        /// suspending. A disappeared provider has no surviving queued samples.
        pub fn queued_frames(&mut self) -> Result<u32, Error> {
            let id = self.id();
            let Some(stream) = &self.stream else { return Ok(0) };
            let channel = stream.as_handle().as_raw();
            let deadline = sys::clock().saturating_add(WRITE_WAIT);
            let result = (|| {
                sys::channel_write(channel, &Request { op: st::STREAM_STATUS, id, deadline, value: 0, flag: 0 }.encode(), &[])?;
                let reply = answer(channel, id, deadline.saturating_add(100_000_000))?;
                let bytes = reply.bytes();
                if bytes.len() < 20 || reply.handles_len() != 0 { return Err(Error::InvalidArgs); }
                let status = i32::from_le_bytes(bytes[4..8].try_into().unwrap());
                if status != 0 { return Err(Error::from_status(status as i64).unwrap_or(Error::InvalidArgs)); }
                Ok(u32::from_le_bytes(bytes[16..20].try_into().unwrap()))
            })();
            match result {
                Err(error) if refused(error) => { self.lose(error); Ok(0) }
                result => result,
            }
        }

        /// A playback through the `audio-view` `view`, with the default bound. For a program that keeps the raw
        /// handle until the thread that plays takes it.
        ///
        /// # Safety
        /// `view` must be a channel this process owns and nothing else uses or closes.
        pub unsafe fn from_view(view: Handle) -> Self {
            // SAFETY: the caller's.
            Playback::new(Channels::new(Some(unsafe { OwnedHandle::from_raw(view) })), None, Policy::default())
        }
    }

    /// Reads until the answer to `id` comes, dropping answers to earlier requests (with any handle they carry).
    fn answer(channel: Handle, id: u64, deadline: u64) -> Result<Message, Error> {
        // SAFETY: borrowed for this call only; the caller owns the channel and keeps it open.
        let borrowed = unsafe { BorrowedHandle::<owned::Untyped>::from_raw(channel) };
        loop {
            let message = owned::receive(borrowed, Deadline::at_monotonic_ns(deadline))?;
            if reply_id(message.bytes()) == Some(id) {
                return Ok(message);
            }
        }
    }

    impl Transport for Channels {
        type Stream = OwnedHandle;
        fn now(&self) -> u64 {
            sys::clock()
        }
        fn can_open(&self) -> bool {
            self.view.is_some()
        }
        fn ask_open(&mut self, id: u64, deadline: u64) -> Result<(), Error> {
            let request = Request { op: st::STREAM_OPEN, id, deadline, value: 0, flag: 0 };
            // A factory whose run has gone is dropped, and one more connection made at once.
            for _ in 0..2 {
                match sys::channel_write(self.factory()?, &request.encode(), &[]) {
                    Err(Error::PeerClosed | Error::BadHandle) => self.factory = None,
                    sent => return sent,
                }
            }
            Err(Error::ShouldWait)
        }
        fn opened(&mut self, id: u64, until: u64) -> Result<Option<OwnedHandle>, Error> {
            let Some(factory) = &self.factory else { return Err(Error::ShouldWait) };
            let mut reply = match answer(factory.as_handle().as_raw(), id, until) {
                Ok(reply) => reply,
                Err(Error::TimedOut | Error::ShouldWait) => return Ok(None),
                // The run it reached has gone: the next try connects again.
                Err(Error::PeerClosed | Error::BadHandle) => {
                    self.factory = None;
                    return Err(Error::ShouldWait);
                }
                Err(error) => return Err(error),
            };
            let status = i32::from_le_bytes(reply.bytes()[4..8].try_into().unwrap());
            if status != 0 {
                return Err(Error::from_status(status as i64).unwrap_or(Error::InvalidArgs));
            }
            reply.take_handle(0).map(Some).ok_or(Error::InvalidArgs)
        }
        fn write(&mut self, stream: &OwnedHandle, id: u64, pcm: &[u8], deadline: u64) -> Result<(i32, u32), Error> {
            let size = (pcm.len() as u64).div_ceil(4096) * 4096;
            let memory = owned::Memory::create(size, vm::READ | vm::WRITE)?;
            {
                let map = memory.map(0, size, vm::READ | vm::WRITE)?;
                let at = map.as_mut_ptr().ok_or(Error::AccessDenied)?;
                // SAFETY: the fresh mapping is `size` bytes, at least the PCM's length.
                unsafe { core::ptr::copy_nonoverlapping(pcm.as_ptr(), at, pcm.len()) };
            }
            let request = Request { op: st::STREAM_WRITE, id, deadline, value: (pcm.len() / 4) as u32, flag: 0 };
            let mut message = Message::try_from_bytes(&request.encode())?;
            message.try_push_handle(memory.into_untyped()).map_err(|e| e.error)?;
            owned::try_send(stream.as_handle(), message).map_err(|e| e.error)?;
            let reply = answer(stream.as_handle().as_raw(), id, deadline.saturating_add(100_000_000))?;
            let b = reply.bytes();
            Ok((i32::from_le_bytes(b[4..8].try_into().unwrap()), u32::from_le_bytes(b[16..20].try_into().unwrap())))
        }
        fn log(&mut self, line: &str) {
            sys::log(line);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use alloc::{string::String, vec::Vec};
    use core::cell::Cell;
    use dross_rt::deadline::Duration;

    /// A provider whose runs end and start on cue. A STREAM_OPEN waits on the factory until a run answers it: at
    /// once if the run is there, late (TimedOut) if its deadline passed first. Each answer costs `open_ns` of the
    /// clock; a stream is the run that made it and its number there.
    #[derive(Default)]
    struct Fake {
        now: Cell<u64>,
        /// The current run, or None between runs.
        run: Option<u32>,
        /// The streams the current run knows (a run handed earlier streams doesn't know them).
        known: Vec<(u32, u32)>,
        /// Frames each run received.
        received: Vec<(u32, u64)>,
        /// STREAM_OPENs asked and not answered: ID and deadline.
        asked: Vec<(u64, u64)>,
        opener: bool,
        opens: u32,
        open_ns: u64,
        full: bool,
        /// Writes are answered TimedOut, as a run answers one that waited past its deadline.
        late: bool,
        handed_over: bool,
        logs: Vec<String>,
    }
    impl Fake {
        fn with_run() -> Self {
            Self { run: Some(1), opener: true, open_ns: 1_000_000, ..Self::default() }
        }
        fn advance(&self, ns: u64) {
            self.now.set(self.now.get() + ns);
        }
        fn logged(&self, part: &str) -> bool {
            self.logs.iter().any(|l| l.contains(part))
        }
        fn received(&self, run: u32) -> u64 {
            self.received.iter().filter(|r| r.0 == run).map(|r| r.1).sum()
        }
    }
    impl Transport for Fake {
        type Stream = (u32, u32);
        fn now(&self) -> u64 {
            self.now.get()
        }
        fn can_open(&self) -> bool {
            self.opener
        }
        fn ask_open(&mut self, id: u64, deadline: u64) -> Result<(), Error> {
            assert!(deadline - self.now() <= OPEN_WAIT);
            self.opens += 1;
            if !self.opener {
                return Err(Error::PeerClosed);
            }
            self.asked.push((id, deadline));
            Ok(())
        }
        fn opened(&mut self, id: u64, until: u64) -> Result<Option<(u32, u32)>, Error> {
            let Some(at) = self.asked.iter().position(|a| a.0 == id) else { return Ok(None) };
            let Some(run) = self.run else {
                // Nobody to answer: the call waits as long as it may.
                self.now.set(self.now().max(until));
                return Ok(None);
            };
            let (_, deadline) = self.asked.remove(at);
            if self.now() > deadline {
                return Err(Error::TimedOut);
            }
            self.advance(self.open_ns);
            let stream = (run, self.opens);
            self.known.push(stream);
            Ok(Some(stream))
        }
        fn write(&mut self, stream: &(u32, u32), _id: u64, pcm: &[u8], _deadline: u64) -> Result<(i32, u32), Error> {
            if self.run != Some(stream.0) && !(self.handed_over && self.run.is_some()) {
                return Err(Error::PeerClosed);
            }
            let run = self.run.unwrap();
            if !self.known.contains(stream) {
                return Ok((Error::NotFound as i32, 0));
            }
            if self.late {
                return Ok((Error::TimedOut as i32, 0));
            }
            if self.full {
                return Ok((Error::ShouldWait as i32, 24_000));
            }
            let frames = (pcm.len() / 4) as u64;
            self.received.push((run, frames));
            Ok((0, frames as u32))
        }
        fn log(&mut self, line: &str) {
            self.logs.push(String::from(line));
        }
    }

    const CHUNK: [u8; 4 * 480] = [0; 4 * 480];

    /// Ten milliseconds of audio a write, as a program paces itself. No write may wait longer than a quick open.
    fn play(p: &mut Playback<Fake>, writes: usize) -> Vec<Wrote> {
        (0..writes)
            .map(|_| {
                let before = p.transport.now();
                let wrote = p.write(&CHUNK).expect("no error across a restart");
                assert!(p.transport.now() - before <= QUICK_WAIT + p.transport.open_ns, "a write waited");
                p.transport.advance(10_000_000);
                wrote
            })
            .collect()
    }

    #[test]
    fn a_closed_stream_becomes_a_gap_then_a_new_stream_on_the_next_run() {
        let mut p = Playback::new(Fake::with_run(), None, Policy::default());
        assert!(play(&mut p, 5).iter().all(|w| *w == Wrote::Queued(480)));
        assert_eq!(p.transport.received(1), 2400);
        // The provider stops: its streams close. Its next run comes while the open waits on the factory.
        p.transport.run = None;
        p.transport.known.clear();
        let between = play(&mut p, 5);
        assert!(between.iter().all(|w| *w == Wrote::Dropped(480)), "{between:?}");
        assert!(p.transport.logged("lost (PeerClosed)"));
        assert!(!p.connected() && p.alive());
        p.transport.run = Some(2);
        let after = play(&mut p, 10);
        assert!(after.iter().all(|w| *w == Wrote::Queued(480)), "{after:?}");
        assert_eq!(p.transport.received(2), 4800);
        assert!(p.transport.logged("frames dropped"), "{:?}", p.transport.logs);
        assert_eq!((p.recovered, p.transport.opens), (1, 2));
    }

    #[test]
    fn a_stream_the_new_run_refuses_is_replaced_at_once() {
        let mut p = Playback::new(Fake::with_run(), None, Policy::default());
        play(&mut p, 2);
        // Run 2 took run 1's endpoints over but doesn't know their streams.
        p.transport.handed_over = true;
        p.transport.run = Some(2);
        p.transport.known.clear();
        // The refused write goes again on a new stream from run 2, in the same call: no frames are lost.
        assert_eq!(p.write(&CHUNK), Ok(Wrote::Queued(480)));
        assert!(p.transport.logged("lost (NotFound)"));
        assert!(p.transport.logged("after a gap of 1 ms, 0 frames dropped"), "{:?}", p.transport.logs);
        assert_eq!(p.transport.received(2), 480);
    }

    #[test]
    fn a_slow_run_is_a_gap_and_a_late_answer_is_asked_again() {
        let mut p = Playback::new(Fake::with_run(), None, Policy::default());
        play(&mut p, 1);
        p.transport.run = None;
        let start = p.transport.now();
        // The next run comes 1.1 s on: past the first open's deadline, before it is given up on.
        while p.transport.now() - start < 1_100_000_000 {
            assert_eq!(play(&mut p, 1), [Wrote::Dropped(480)]);
        }
        p.transport.run = Some(2);
        let after = play(&mut p, 40);
        // That open is answered TimedOut; the next is asked after the pause, and answered.
        assert!(after.iter().rev().take(10).all(|w| *w == Wrote::Queued(480)), "{after:?}");
        assert_eq!(p.transport.opens, 3);
        let dropped = after.iter().filter(|w| matches!(w, Wrote::Dropped(_))).count();
        assert!((15..=25).contains(&dropped), "{dropped} dropped after the run came");
        assert_eq!(p.recovered, 1);
        assert!(p.transport.logged("after a gap of 13"), "{:?}", p.transport.logs);
    }

    #[test]
    fn tries_are_spaced_and_never_wait_long() {
        let mut p = Playback::new(Fake::with_run(), None, Policy::default());
        play(&mut p, 1);
        p.transport.run = None;
        let opens = p.transport.opens;
        let start = p.transport.now();
        // 2 s with nobody there: an open is looked for until its deadline and a grace, then asked again 200 ms on.
        while p.transport.now() - start < 2_000_000_000 {
            assert_eq!(play(&mut p, 1), [Wrote::Dropped(480)]);
        }
        assert_eq!(p.transport.opens - opens, 2);
    }

    #[test]
    fn a_provider_that_never_comes_back_ends_the_stream_within_the_bound() {
        let policy = Policy { total: Duration::from_secs(3), pause: Duration::from_millis(200), per_call: Duration::from_secs(1) };
        let mut p = Playback::new(Fake::with_run(), None, policy);
        play(&mut p, 1);
        p.transport.run = None;
        let start = p.transport.now();
        let error = loop {
            match p.write(&CHUNK) {
                Ok(Wrote::Dropped(_)) => p.transport.advance(10_000_000),
                Ok(other) => panic!("{other:?}"),
                Err(error) => break error,
            }
        };
        assert_eq!(error, Error::PeerClosed);
        let elapsed = p.transport.now() - start;
        assert!(elapsed <= policy.total.as_nanos() + QUICK_WAIT + 20_000_000, "{elapsed}");
        assert!(!p.alive());
        assert!(p.transport.logged("ended after"));
        // It stays ended, at once, even if a provider appears.
        p.transport.run = Some(2);
        let opens = p.transport.opens;
        assert_eq!(p.write(&CHUNK), Err(Error::PeerClosed));
        assert_eq!(p.transport.opens, opens);
    }

    #[test]
    fn without_an_opener_a_lost_stream_is_the_end() {
        let mut fake = Fake::with_run();
        fake.known.push((1, 0));
        fake.opener = false;
        let mut p = Playback::new(fake, Some((1, 0)), Policy::default());
        assert_eq!(p.write(&CHUNK), Ok(Wrote::Queued(480)));
        p.transport.run = Some(2);
        assert_eq!(p.write(&CHUNK), Err(Error::PeerClosed));
        assert!(p.transport.logged("nothing to open another with"));
        assert_eq!(p.transport.opens, 0);
    }

    #[test]
    fn a_late_write_is_dropped_and_the_stream_kept() {
        let mut p = Playback::new(Fake::with_run(), None, Policy::default());
        play(&mut p, 1);
        p.transport.late = true;
        assert_eq!(play(&mut p, 1), [Wrote::Dropped(480)]);
        p.transport.late = false;
        assert_eq!(play(&mut p, 1), [Wrote::Queued(480)]);
        assert_eq!(p.transport.opens, 1);
        assert!(p.transport.logs.is_empty());
    }

    #[test]
    fn a_full_stream_and_bad_frames_are_the_programs_to_handle() {
        let mut p = Playback::new(Fake::with_run(), None, Policy::default());
        p.transport.full = true;
        assert_eq!(p.write(&CHUNK), Ok(Wrote::Full(24_000)));
        assert!(p.connected());
        assert_eq!(p.write(&[0; 3]), Err(Error::InvalidArgs));
        assert_eq!(p.write(&[]), Err(Error::InvalidArgs));
        assert_eq!(p.write(&alloc::vec![0; 4 * 48_001]), Err(Error::InvalidArgs));
        assert!(p.transport.logs.is_empty());
    }
}
