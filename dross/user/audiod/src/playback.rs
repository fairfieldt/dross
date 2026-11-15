//! A program's side of a playback stream that outlives its provider's restarts (ARCHITECTURE.md §2.5: "streams
//! survive a provider restart as a gap, not an error"; DRIVER-RESTART.md, "Clients reconnect").
//!
//! A `stream` endpoint is made by the provider's run, so it dies with that run: the program sees `PeerClosed`, or,
//! when a run hands its endpoints to the next one, the next run may not know the stream and refuses its writes
//! (`NotFound`). `Playback` then drops the old stream and asks for a new one on the endpoint it opens streams with
//! (an init-wired `factory`, or the launcher's `audio-view`, which the launcher serves from its own factory). The
//! request waits there for the provider's next run; meanwhile each write looks for the answer without waiting (but
//! for `QUICK_WAIT` right after asking, which covers a quick restart) and returns its frames as `Wrote::Dropped`:
//! the program hears a gap and goes on writing. An unanswered request is asked again, within
//! `reconnect::Policy`'s bound. Only when the bound has passed, or there is nothing to open streams with, does a
//! write fail. A call waits at most `WRITE_WAIT` and a little for a write's answer, or `QUICK_WAIT` for an open's.
//!
//! The core is generic over a `Transport` so the reconnect logic is tested on the host; `Channels` is the real one.
use crate::stream::MAX_WRITE_FRAMES;
use alloc::format;
use dross_abi::Error;
use dross_rt::reconnect::Policy;

/// The deadline a STREAM_OPEN carries. A provider that is between runs leaves the request queued on an init-wired
/// factory; its next run answers it if it comes within this, and otherwise it is asked again.
pub const OPEN_WAIT: u64 = 1_000_000_000;
/// How long past its deadline an open's answer is still looked for.
pub const OPEN_GRACE: u64 = 250_000_000;
/// How long a write waits for the answer to an open it has just asked.
pub const QUICK_WAIT: u64 = 50_000_000;
/// The deadline a STREAM_WRITE carries; its answer is waited for until 100 ms after.
pub const WRITE_WAIT: u64 = 1_000_000_000;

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


/// The launcher's side of `audio-view`: what it forwards to its factory. Only STREAM_OPEN, checked as the factory
/// would check it; the reply's handle (the new stream) goes back with the program's own request ID.
pub fn view_request(bytes: &[u8], handles: usize, now: u64) -> Result<crate::stream::Request, Error> {
    use crate::stream::{Endpoint, Request, STREAM_OPEN};
    let request = Request::check(bytes, handles, Endpoint::Factory, now)?;
    if request.op != STREAM_OPEN {
        return Err(Error::InvalidArgs);
    }
    Ok(request)
}

/// A factory's 32-byte reply, with `id` in place of the request ID it carried, or None if it isn't one.
pub fn view_reply(reply: &[u8], id: u64) -> Option<[u8; crate::stream::MESSAGE_BYTES]> {
    let mut out: [u8; crate::stream::MESSAGE_BYTES] = reply.try_into().ok()?;
    if u32::from_le_bytes(out[0..4].try_into().ok()?) != crate::stream::VERSION {
        return None;
    }
    out[8..16].copy_from_slice(&id.to_le_bytes());
    Some(out)
}

/// The request ID a 32-byte reply answers.
pub fn reply_id(reply: &[u8]) -> Option<u64> {
    (reply.len() == crate::stream::MESSAGE_BYTES).then(|| u64::from_le_bytes(reply[8..16].try_into().unwrap()))
}

#[cfg(any(feature = "client", feature = "native"))]
pub use system::{Channels, Views, from_bootstrap};

#[cfg(any(feature = "client", feature = "native"))]
mod system {
    use super::*;
    use crate::stream::{self as st, Request};
    use alloc::vec::Vec;
    use dross_abi::vm;
    use dross_rt::{
        Handle,
        bootstrap::Bootstrap,
        deadline::Deadline,
        owned::{self, BorrowedHandle, Message, OwnedHandle},
        sys,
    };

    /// A stream and its opener over the system's channels.
    pub struct Channels {
        opener: Option<OwnedHandle>,
    }
    impl Channels {
        /// `opener`: a `factory` endpoint, or the launcher's `audio-view`.
        pub fn new(opener: Option<OwnedHandle>) -> Self {
            Self { opener }
        }
    }

    /// The `audio` stream and `audio-view` opener the launcher gives a program, taken from its bootstrap. None if
    /// it has neither. The handles become the `Playback`'s.
    pub fn from_bootstrap(b: &Bootstrap) -> Option<Playback<Channels>> {
        let (stream, view) = (b.handle("audio"), b.handle("audio-view"));
        if stream.is_none() && view.is_none() {
            return None;
        }
        // SAFETY: the launcher moved these to this program, and only this takes them.
        Some(unsafe { Playback::from_handles(stream, view) })
    }

    impl Playback<Channels> {
        /// A playback over a `stream` and an `opener` (a factory, or the launcher's `audio-view`), with the
        /// default bound. For a program that keeps the raw handles until the thread that plays takes them.
        ///
        /// # Safety
        /// Each handle must be a channel this process owns and nothing else uses or closes.
        pub unsafe fn from_handles(stream: Option<Handle>, opener: Option<Handle>) -> Self {
            // SAFETY: the caller's.
            let own = |h: Option<Handle>| h.map(|h| unsafe { OwnedHandle::from_raw(h) });
            Playback::new(Channels::new(own(opener)), own(stream), Policy::default())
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
            self.opener.is_some()
        }
        fn ask_open(&mut self, id: u64, deadline: u64) -> Result<(), Error> {
            let opener = self.opener.as_ref().ok_or(Error::BadHandle)?.as_handle().as_raw();
            let request = Request { op: st::STREAM_OPEN, id, deadline, value: 0, flag: 0 };
            sys::channel_write(opener, &request.encode(), &[])
        }
        fn opened(&mut self, id: u64, until: u64) -> Result<Option<OwnedHandle>, Error> {
            let opener = self.opener.as_ref().ok_or(Error::BadHandle)?.as_handle().as_raw();
            let mut reply = match answer(opener, id, until) {
                Ok(reply) => reply,
                Err(Error::TimedOut | Error::ShouldWait) => return Ok(None),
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

    /// Up to this many programs hold an `audio-view` at once.
    pub const MAX_VIEWS: usize = 32;
    const CONTROL_BIT: u64 = 1;
    const VIEW_BIT: u64 = 2;

    /// The launcher's views of its audio factory: one channel per program, served on a thread of their own, so a
    /// program can open a new stream after the provider restarts (its old one dies with the provider's run). A
    /// view answers STREAM_OPEN alone, one request at a time, each bounded by its own deadline.
    pub struct Views {
        control: Handle,
    }
    impl Views {
        /// Serves views of `factory`, which the thread takes over: nothing else may read it.
        pub fn start(factory: Handle) -> Result<Self, Error> {
            let (control, theirs) = sys::channel_create()?;
            let notify = sys::notify_create()?;
            sys::channel_bind(theirs, notify, CONTROL_BIT)?;
            dross_rt::thread::spawn(dross_rt::thread::ANY_CPU, move || serve(factory, theirs, notify))
                .map(|thread| {
                    let _ = sys::close(thread);
                })?;
            Ok(Self { control })
        }
        /// A new view, for one program: the end to give it.
        pub fn view(&self) -> Result<Handle, Error> {
            let (ours, theirs) = sys::channel_create()?;
            if let Err(error) = sys::channel_write(self.control, b"view", &[ours]) {
                let _ = sys::close(ours);
                let _ = sys::close(theirs);
                return Err(error);
            }
            Ok(theirs)
        }
    }

    fn serve(factory: Handle, control: Handle, notify: Handle) {
        let mut views: Vec<Handle> = Vec::new();
        let mut next = 1u64;
        loop {
            let _ = sys::notify_wait(notify, dross_abi::FOREVER);
            let mut handles = [Handle(0); 1];
            loop {
                match sys::channel_read(control, &mut [0u8; 8], &mut handles, 0) {
                    Ok((_, 1)) if views.len() < MAX_VIEWS && sys::channel_bind(handles[0], notify, VIEW_BIT).is_ok() => {
                        views.push(handles[0]);
                    }
                    Ok((_, 1)) => {
                        let _ = sys::close(handles[0]);
                    }
                    Ok(_) => {}
                    Err(Error::PeerClosed) => return,
                    Err(_) => break,
                }
            }
            views.retain(|&view| {
                let open = answer_view(factory, view, &mut next);
                if !open {
                    let _ = sys::close(view);
                }
                open
            });
        }
    }

    /// Answers what one view has asked; false once its program has gone.
    fn answer_view(factory: Handle, view: Handle, next: &mut u64) -> bool {
        loop {
            let mut bytes = [0u8; 64];
            let mut handles = [Handle(0); 1];
            let (n, count) = match sys::channel_read(view, &mut bytes, &mut handles, 0) {
                Ok(read) => read,
                Err(Error::PeerClosed | Error::BadHandle) => return false,
                Err(_) => return true,
            };
            for handle in &handles[..count] {
                let _ = sys::close(*handle);
            }
            let theirs = reply_id(&bytes[..n]).unwrap_or(0);
            let now = sys::clock();
            let reply = match view_request(&bytes[..n], count, now) {
                Err(error) => Err(error),
                Ok(request) => {
                    let id = *next;
                    *next += 1;
                    let forwarded = Request { id, ..request };
                    sys::channel_write(factory, &forwarded.encode(), &[])
                        .and_then(|()| answer(factory, id, request.deadline.saturating_add(OPEN_GRACE)))
                }
            };
            let sent = match reply {
                Ok(mut message) => match view_reply(message.bytes(), theirs) {
                    Some(bytes) => {
                        let stream = message.take_handle(0);
                        let raw: Vec<Handle> = stream.into_iter().map(OwnedHandle::into_raw).collect();
                        let sent = sys::channel_write(view, &bytes, &raw);
                        if sent.is_err() {
                            for &handle in &raw {
                                let _ = sys::close(handle);
                            }
                        }
                        sent
                    }
                    None => refuse(view, theirs, Error::InvalidArgs),
                },
                Err(error) => refuse(view, theirs, error),
            };
            if matches!(sent, Err(Error::PeerClosed | Error::BadHandle)) {
                return false;
            }
        }
    }

    fn refuse(view: Handle, id: u64, error: Error) -> Result<(), Error> {
        sys::channel_write(view, &st::reply(id, error as i32, 0, st::Volume::DEFAULT), &[])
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

    #[test]
    fn a_view_forwards_stream_open_alone_and_answers_with_the_programs_id() {
        use crate::stream::{Request, STREAM_OPEN, STREAM_WRITE, VOLUME_SET};
        let now = 1_000;
        let ask = |op, value| Request { op, id: 77, deadline: now + 500_000_000, value, flag: 0 }.encode();
        assert_eq!(view_request(&ask(STREAM_OPEN, 0), 0, now).map(|r| r.id), Ok(77));
        assert_eq!(view_request(&ask(STREAM_OPEN, 0), 1, now), Err(Error::InvalidArgs));
        assert_eq!(view_request(&ask(STREAM_WRITE, 480), 1, now), Err(Error::InvalidArgs));
        assert_eq!(view_request(&ask(VOLUME_SET, 10), 0, now), Err(Error::InvalidArgs));
        assert_eq!(view_request(&crate::stream::reply(5, 0, 0, crate::stream::Volume::DEFAULT), 0, now).ok(), None);
        let reply = crate::stream::reply(9001, 0, 0, crate::stream::Volume::DEFAULT);
        let forwarded = view_reply(&reply, 77).unwrap();
        assert_eq!(reply_id(&forwarded), Some(77));
        assert_eq!(forwarded[..8], reply[..8]);
        assert_eq!(forwarded[16..], reply[16..]);
        assert_eq!(view_reply(&reply[..31], 77), None);
    }
}
