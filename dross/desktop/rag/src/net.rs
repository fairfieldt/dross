//! The exchange with qoi: one request at a time, on a thread of its own (2.4).
//!
//! [`Client`] carries out one [`request::Request`] and answers with a [`request::Answer`].
//! It knows nothing about windows or listings. [`Net`] runs it on a thread with the
//! queue's rules: in order, one at a time, a picture behind anything else, and only one
//! groups, listing or thread waiting at once.
//!
//! Nothing here retries, and nothing here is interrupted. A reply the user stopped
//! waiting for still comes back with the generation it was asked for, and the model drops
//! it (2.4).

use crate::{
    api::{self, Write},
    request::{self, Answer, Failure, Request},
};
use alloc::{boxed::Box, collections::VecDeque, format, string::String, sync::Arc, vec, vec::Vec};
use core::time::Duration;
use oscar_http::{Connector, Error, Phases, pool::Pool};

/// A JSON reply no bigger than this (2.4). A page of posts is a few hundred KiB;
/// anything near a megabyte more than that isn't the answer.
pub const MAX_JSON: usize = 4 << 20;
/// A picture no bigger than this (2.4).
pub const MAX_PICTURE: usize = 3 << 20;
/// How long to wait for a connection (2.4).
pub const CONNECT: Duration = Duration::from_secs(10);
/// How long to wait for an answer (2.4).
pub const ANSWER: Duration = Duration::from_secs(30);

/// One thing for the thread to do, with what its answer belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Job {
    pub id: u64,
    pub generation: u64,
    pub request: Request,
}

impl Job {
    pub fn new(generation: u64, request: Request) -> Self {
        Self {
            id: 0,
            generation,
            request,
        }
    }
}

/// What a request is about, for the queue's rules (2.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane {
    /// The groups pane: who is signed in, what they're subscribed to, which account.
    Groups,
    /// A list of posts, or what a group calls itself.
    Listing,
    /// One post and its comments.
    Thread,
    /// A write, which is never replaced by a newer one: the user meant it.
    Other,
    /// A picture, which waits behind all of them.
    Picture,
}

/// Which lane a request belongs to.
pub fn lane(request: &Request) -> Lane {
    use Request::*;
    match request {
        Health | Me | Accounts | SelectAccount { .. } | Subs => Lane::Groups,
        Listing { .. } | User { .. } | Search { .. } | About { .. } => Lane::Listing,
        Comments { .. } | More { .. } => Lane::Thread,
        Picture { .. } => Lane::Picture,
        Vote { .. } | Comment { .. } | Submit { .. } | Subscribe { .. } => Lane::Other,
    }
}

/// The queue in front of the thread: what's waiting, in the order it will be done.
///
/// It's a type of its own because those rules are the interesting half of 2.4, and a
/// thread waiting on a socket is no way to look at them.
#[derive(Default)]
pub struct Queue {
    waiting: VecDeque<Job>,
}

/// Whether a newer asking makes an unsent older one not worth doing (2.4).
///
/// A list and a thread are one thing whatever they're about: the person has moved on,
/// so what was on its way is already the wrong answer. Who is signed in, what they are
/// subscribed to and which accounts there are are three questions, and asking one of
/// them again doesn't make the others pointless — a window that opens asks all three
/// at once (1.4, 1.11), and dropping two of them leaves the groups pane forever half.
fn replaces(old: &Request, newer: &Request) -> bool {
    use Lane::*;
    match (lane(old), lane(newer)) {
        (Listing, Listing) | (Thread, Thread) => true,
        (Groups, Groups) => core::mem::discriminant(old) == core::mem::discriminant(newer),
        _ => false,
    }
}

impl Queue {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn len(&self) -> usize {
        self.waiting.len()
    }
    pub fn is_empty(&self) -> bool {
        self.waiting.is_empty()
    }
    /// Adds a job. A newer listing or thread takes the place of the one it was waiting
    /// for, and so does a newer asking of the same question about the groups pane:
    /// the user asked again, and the older answer is already wrong.
    pub fn push(&mut self, job: Job) {
        let asked = lane(&job.request);
        self.waiting
            .retain(|old| !replaces(&old.request, &job.request));
        // A picture goes behind what's waiting, and behind anything that comes after it
        // too: it is the one thing that may wait.
        if asked == Lane::Picture {
            return self.waiting.push_back(job);
        }
        match self
            .waiting
            .iter()
            .position(|old| lane(&old.request) == Lane::Picture)
        {
            Some(first) => self.waiting.insert(first, job),
            None => self.waiting.push_back(job),
        }
    }
    /// The next thing to do, or nothing.
    pub fn take(&mut self) -> Option<Job> {
        self.waiting.pop_front()
    }
}

/// What a status and a body mean for one kind of request. The status says whether it
/// worked; the kind says what the bytes are (2.2). Nothing here is a network thing, so a
/// test can ask it directly.
pub fn interpret(request: &Request, status: u16, bytes: &[u8]) -> Answer {
    if status >= 400 {
        // The body says why when it can. One that isn't JSON still says its status.
        let value = api::parse(bytes).unwrap_or(serde_json::Value::Null);
        return Answer::Failed(Failure::Api(api::error(status, &value)));
    }
    // A write that answered nothing said it did it by answering nothing (2.2).
    if status == 204 {
        return Answer::Wrote(Box::new(Write::Done { made: None }));
    }
    use Request::*;
    if let Picture { .. } = request {
        return Answer::Picture(bytes.to_vec());
    }
    let value = match api::parse(bytes) {
        Ok(value) => value,
        Err(why) => return Answer::Failed(why.into()),
    };
    let unreadable = Answer::Failed(Failure::Unreadable);
    match request {
        Health => {
            if api::health(&value) {
                Answer::Health
            } else {
                unreadable
            }
        }
        Me => api::me(&value).map_or(unreadable, |me| Answer::Me(Box::new(me))),
        Accounts | SelectAccount { .. } => api::accounts(&value)
            .map_or(unreadable, |accounts| Answer::Accounts(Box::new(accounts))),
        Subs => api::subs(&value).map_or(unreadable, Answer::Subs),
        Listing { .. } | User { .. } | Search { .. } => {
            api::listing(&value).map_or(unreadable, |listing| Answer::Listing(Box::new(listing)))
        }
        Comments { .. } => {
            api::thread(&value).map_or(unreadable, |thread| Answer::Thread(Box::new(thread)))
        }
        More { .. } => api::things(&value).map_or(unreadable, Answer::More),
        About { .. } => {
            api::about(&value).map_or(unreadable, |about| Answer::About(Box::new(about)))
        }
        Vote { .. } | Comment { .. } | Submit { .. } | Subscribe { .. } => {
            api::write(&value).map_or(unreadable, |write| Answer::Wrote(Box::new(write)))
        }
        Picture { .. } => unreachable!("a picture is bytes, not JSON"),
    }
}

/// What went wrong on the way, in the terms 1.11 has words for.
pub fn failed(why: &Error) -> Failure {
    match why {
        Error::Connect(_) => Failure::Unreachable,
        // A connection that ran out its time is the one thing here that isn't just
        // dropped, and it says so in the peer's words rather than as a type.
        Error::Io(why) if timed_out(why) => Failure::TimedOut,
        Error::Io(_) => Failure::Unreachable,
        Error::Protocol("body too long") => Failure::TooBig,
        // A body that ended before its length, or a head that never came: the peer
        // stopped answering, which is the connection dropping (1.11).
        Error::Protocol("short HTTP body" | "short HTTP chunk") => Failure::Unreachable,
        // The connection ended before an answer: the same thing from the other side.
        Error::Closed => Failure::Unreachable,
        // The head wasn't HTTP at all.
        Error::Protocol(_) => Failure::Unreadable,
        // Nothing here asks without waiting; if it ever does, it's a dropped connection.
        Error::WouldBlock => Failure::Unreachable,
    }
}

/// Whether an I/O error is a connection running out of its time. Both a host's TCP and
/// dross's say it in words rather than in a type.
fn timed_out(why: &str) -> bool {
    let words = why.to_ascii_lowercase();
    words.contains("timed out") || words.contains("timeout") || words.contains("would block")
}

/// What one exchange took, in whole milliseconds, in the same parts for every kind of
/// request. `connect` is zero when the connection was one already had, which is the one
/// number that says whether keeping them is working; `waiting` is the server thinking,
/// and `body` is the wire. Together they say where the time went without being argued
/// about (2.4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cost {
    pub connect: u64,
    pub waiting: u64,
    pub body: u64,
    pub reused: bool,
}

/// One line for the log: what was asked, what came back, how much, how long, and where
/// that long went (2.4). Never a title, a name, a body or the query of an address —
/// none of those are here.
pub fn said(request: &Request, status: u16, bytes: usize, millis: u64, cost: Cost) -> String {
    let Cost {
        connect,
        waiting,
        body,
        reused,
    } = cost;
    let held = if reused { "kept" } else { "new" };
    format!(
        "rag: {} {status} {bytes}B {millis}ms {held} connect {connect}ms wait {waiting}ms body {body}ms",
        kind(request)
    )
}
/// The line for a request that never got a status.
pub fn said_failed(request: &Request, why: &Failure, millis: u64) -> String {
    format!("rag: {} {} {millis}ms", kind(request), tag(why))
}

/// What kind of request it was, as one word.
pub fn kind(request: &Request) -> &'static str {
    use Request::*;
    match request {
        Health => "health",
        Me => "me",
        Accounts => "accounts",
        SelectAccount { .. } => "account",
        Subs => "subs",
        Listing { .. } => "listing",
        User { .. } => "user",
        Search { .. } => "search",
        Comments { .. } => "thread",
        More { .. } => "more",
        About { .. } => "about",
        Vote { .. } => "vote",
        Comment { .. } => "comment",
        Submit { .. } => "submit",
        Subscribe { .. } => "subscribe",
        Picture { .. } => "picture",
    }
}

/// What went wrong, as one word, for the log. The words a person sees come from the
/// same failure (1.11), but not in the log.
pub fn tag(why: &Failure) -> &'static str {
    match why {
        Failure::Api(error) => match error.code {
            Some(api::Code::RateLimited) => "rate-limited",
            Some(api::Code::Reauth) => "reauth",
            Some(api::Code::Blocked) | Some(api::Code::Challenge) => "blocked",
            Some(api::Code::Forbidden) => "forbidden",
            Some(api::Code::NotFound) => "not-found",
            Some(api::Code::Upstream) | None => "upstream",
        },
        Failure::Unreadable => "unreadable",
        Failure::Unreachable => "unreachable",
        Failure::TimedOut => "timed-out",
        Failure::TooBig => "too-big",
        Failure::NoServer => "no-server",
        Failure::Certificate => "certificate",
    }
}

/// Carries requests out over connections that are kept to one address, so that the
/// second request to a server isn't a second TCP handshake and a second TLS handshake.
///
/// It never asks again for something a server was seen to receive. A connection that had
/// been kept and has since been closed is not that: nobody read the request, so sending
/// it again on a fresh connection is asking once.
pub struct Client<C: Connector> {
    pool: Pool<C>,
    /// How long to wait for each part of an exchange (2.4). A test asks for a short one.
    pub timeouts: oscar_http::Timeouts,
    /// Nanoseconds on a clock that only goes forward, for the log's milliseconds.
    pub clock: fn() -> u64,
    /// Says one line per exchange (2.4). Nothing else here writes to the log.
    pub log: Option<fn(&str)>,
}

impl<C: Connector> Client<C> {
    pub fn new(connector: C, address: String) -> Self {
        Self {
            pool: Pool::new(connector, address, platform::clock),
            timeouts: oscar_http::Timeouts {
                connect: CONNECT,
                read: ANSWER,
                write: ANSWER,
            },
            clock: platform::clock,
            log: None,
        }
    }
    pub fn address(&self) -> &str {
        self.pool.address()
    }
    /// Where to ask next. An address that doesn't answer is found out by the Server
    /// dialog, which then sets this (1.11).
    pub fn set_address(&mut self, address: String) {
        self.pool.set_address(address);
    }
    /// One request, start to finish. This waits for the network, so it belongs on the
    /// network thread and nowhere else. It never asks a server twice for what it was
    /// seen to receive (2.4); a connection that had gone quiet in the meantime is not
    /// that, and is asked again on a fresh one.
    pub fn ask(&mut self, job: &Job) -> Answer {
        let began = (self.clock)();
        // What came back on the wire, and what each part of it cost, for the log line
        // (2.4). A request that never got an answer has neither to say.
        let mut read = 0;
        let mut cost = Cost::default();
        let answer = self.once(&job.request, &mut read, &mut cost);
        let millis = ((self.clock)().saturating_sub(began)) / 1_000_000;
        if let Some(log) = self.log {
            match &answer {
                Answer::Failed(why) => log(&said_failed(&job.request, why, millis)),
                answer => {
                    let (status, bytes) = match (request_status(answer), answer) {
                        (Some(status), Answer::Picture(bytes)) => (status, bytes.len()),
                        (Some(status), _) => (status, read),
                        (None, _) => (0, 0),
                    };
                    log(&said(&job.request, status, bytes, millis, cost));
                }
            }
        }
        answer
    }

    fn once(&mut self, request: &Request, read: &mut usize, cost: &mut Cost) -> Answer {
        // Out of time is said by the clock, not by the peer's words for it: a host's TCP
        // and dross's describe the same wait in different sentences.
        fn late(why: &Error, began: u64, now: u64, allowed: Duration) -> Failure {
            if now.saturating_sub(began) >= allowed.as_nanos() as u64 {
                Failure::TimedOut
            } else {
                failed(why)
            }
        }
        // A request whose names aren't names was never going to be understood (2.2).
        let Some(exchange) = request.exchange() else {
            return Answer::Failed(Failure::Unreadable);
        };
        if self.pool.address().is_empty() {
            return Answer::Failed(Failure::NoServer);
        }
        let mut headers: Vec<(&str, &str)> = vec![("Accept", exchange.accept)];
        if exchange.body.is_some() {
            headers.push(("Content-Type", request::JSON));
        }
        let wire = oscar_http::Request {
            method: match exchange.method {
                request::Method::Get => "GET",
                request::Method::Post => "POST",
            },
            path: &exchange.path,
            headers: &headers,
            body: exchange.body.as_deref().map(str::as_bytes),
        };
        let now = self.clock;
        let allowed = self.timeouts.read;
        let began = now();
        let sending = self.pool.send(&wire, self.timeouts);
        let exchange = match sending {
            Ok(exchange) => exchange,
            Err(why) => return Answer::Failed(late(&why, began, now(), allowed)),
        };
        let Phases {
            connect,
            waiting,
            reused,
        } = exchange.phases;
        *cost = Cost {
            connect: connect / 1_000_000,
            waiting: waiting / 1_000_000,
            body: 0,
            reused,
        };
        let mut response = exchange.response;
        let status = response.status();
        let limit = if lane(request) == Lane::Picture {
            MAX_PICTURE
        } else {
            MAX_JSON
        };
        let body_began = now();
        let body = response.read_to_end(limit);
        cost.body = now().saturating_sub(body_began) / 1_000_000;
        // The connection goes back for the next request when the answer ended where its
        // length said it would, and is closed otherwise.
        self.pool.return_response(response);
        match body {
            Ok(bytes) => {
                *read = bytes.len();
                interpret(request, status, &bytes)
            }
            Err(why) => Answer::Failed(late(&why, began, now(), allowed)),
        }
    }
}

/// The status that went with an answer, for the log. The answer itself doesn't keep it.
fn request_status(answer: &Answer) -> Option<u16> {
    match answer {
        Answer::Failed(Failure::Api(error)) => Some(error.status),
        Answer::Failed(_) => None,
        _ => Some(200),
    }
}

/// The thread, and the way to it. Dropping the last of these ends it.
///
/// The UI sends a [`Job`]; the thread carries them out one at a time and calls `tell`
/// with each [`request::Reply`], which wakes the window (2.4).
pub struct Net {
    inbox: platform::Sender<Inbox>,
    ringer: platform::Ringer,
}

enum Inbox {
    Job(Job),
    Address(String),
    Stop,
}

impl Net {
    pub fn start<C>(
        client: Client<C>,
        tell: impl Fn(request::Reply) + Send + Sync + 'static,
    ) -> Self
    where
        C: Connector + Clone + Send + 'static,
        C::Stream: Send,
    {
        let tell: Arc<dyn Fn(request::Reply) + Send + Sync> = Arc::new(tell);
        let (reactor, ringer) = platform::Reactor::new().expect("a way to be woken");
        let (inbox, messages) = platform::channel::<Inbox>();
        platform::spawn(move || run(client, reactor, messages, &*tell));
        Self { inbox, ringer }
    }
    /// Asks for one thing. The answer comes back through `tell`, whenever it comes.
    pub fn ask(&self, job: Job) {
        let _ = self.inbox.send(Inbox::Job(job));
        self.ringer.ring();
    }
    /// Where to ask from now on. What is already on its way keeps its old address.
    pub fn set_address(&self, address: String) {
        let _ = self.inbox.send(Inbox::Address(address));
        self.ringer.ring();
    }
}
impl Drop for Net {
    fn drop(&mut self) {
        let _ = self.inbox.send(Inbox::Stop);
        self.ringer.ring();
    }
}

/// The thread's whole life: take what's asked, do one thing, say what came of it.
fn run<C>(
    mut client: Client<C>,
    mut reactor: platform::Reactor,
    messages: platform::Receiver<Inbox>,
    tell: &(dyn Fn(request::Reply) + Send + Sync),
) where
    C: Connector + Clone + Send + 'static,
{
    let mut queue = Queue::new();
    let mut ids = 0;
    let mut ready = Vec::new();
    loop {
        for message in messages.try_iter() {
            match message {
                Inbox::Job(mut job) => {
                    // The window numbers its own asks; a job that came without a number
                    // gets one here, so that every reply says what it answers.
                    if job.id == 0 {
                        ids += 1;
                        job.id = ids;
                    }
                    queue.push(job);
                }
                Inbox::Address(address) => client.set_address(address),
                Inbox::Stop => return,
            }
        }
        let Some(job) = queue.take() else {
            // Nothing to do: wait to be asked, and notice nothing else. There is no
            // timer here — nothing this thread does is on one.
            ready.clear();
            let _ = reactor.wait(u64::MAX, &mut ready);
            continue;
        };
        let answer = client.ask(&job);
        (tell)(request::Reply {
            id: job.id,
            generation: job.generation,
            answer,
        });
    }
}

/// Threads, queues and being woken: the host's for tests, dross's for the program.
#[cfg(feature = "std")]
mod platform {
    pub use std::sync::mpsc::{Receiver, Sender, channel};

    /// Nanoseconds since some point before this was called. The log's milliseconds only;
    /// nothing here is on a timer.
    pub fn clock() -> u64 {
        use std::{sync::OnceLock, time::Instant};
        static START: OnceLock<Instant> = OnceLock::new();
        START.get_or_init(Instant::now).elapsed().as_nanos() as u64
    }

    #[derive(Clone)]
    pub struct Ringer(Sender<()>);
    impl Ringer {
        pub fn ring(&self) {
            let _ = self.0.send(());
        }
    }

    /// The host can't wait on a socket and a queue together, so this waits on the queue
    /// alone: the thread only ever waits to be asked.
    pub struct Reactor(Receiver<()>);
    impl Reactor {
        pub fn new() -> Result<(Self, Ringer), String> {
            let (ringer, rings) = channel();
            Ok((Self(rings), Ringer(ringer)))
        }
        pub fn wait(&mut self, _: u64, _: &mut Vec<u64>) -> Result<(), String> {
            self.0
                .recv()
                .map(|_| ())
                .map_err(|_| String::from("no one left to ask"))
        }
    }

    pub fn spawn(f: impl FnOnce() + Send + 'static) {
        std::thread::spawn(f);
    }
}

#[cfg(not(feature = "std"))]
mod platform {
    use alloc::{format, string::String, sync::Arc, vec::Vec};
    use core::sync::atomic::{AtomicBool, Ordering};
    pub use dross_rt::sync::{Receiver, Sender, channel};
    use dross_rt::{
        Error,
        deadline::Deadline,
        events::{Events, Poster},
        sys,
        thread::{Options, spawn_with},
    };

    /// Parsing one answer recurses a little.
    const STACK: u64 = 2 << 20;
    /// The one event a ringer can have waiting, with room to spare.
    const CAPACITY: usize = 4;
    const RUNG: u64 = 0;

    struct Bell {
        poster: Poster,
        rung: AtomicBool,
    }

    #[derive(Clone)]
    pub struct Ringer(Arc<Bell>);
    impl Ringer {
        pub fn ring(&self) {
            if !self.0.rung.swap(true, Ordering::AcqRel) && self.0.poster.post(RUNG, 0).is_err() {
                self.0.rung.store(false, Ordering::Release);
            }
        }
    }

    pub struct Reactor {
        events: Events,
        bell: Arc<Bell>,
    }
    impl Reactor {
        pub fn new() -> Result<(Self, Ringer), String> {
            let events = Events::new(CAPACITY).map_err(|e| format!("{e:?}"))?;
            let poster = events.poster().map_err(|e| format!("{e:?}"))?;
            let bell = Arc::new(Bell {
                poster,
                rung: AtomicBool::new(false),
            });
            Ok((
                Self {
                    events,
                    bell: bell.clone(),
                },
                Ringer(bell),
            ))
        }
        pub fn wait(&mut self, until: u64, ready: &mut Vec<u64>) -> Result<(), String> {
            match self.events.wait(Deadline::at_monotonic_ns(until)) {
                Ok(taken) => {
                    for event in taken {
                        if event.key == RUNG {
                            self.bell.rung.store(false, Ordering::Release);
                        }
                        ready.push(event.key);
                    }
                    Ok(())
                }
                // Woken for nothing: the queue is looked at again, which is what it means.
                Err(Error::TimedOut) => Ok(()),
                Err(why) => Err(format!("{why:?}")),
            }
        }
    }

    pub fn spawn(f: impl FnOnce() + Send + 'static) {
        spawn_with(
            Options {
                stack_bytes: STACK,
                ..Options::default()
            },
            f,
        )
        .expect("a thread")
        .detach();
    }

    /// The machine's clock, for the log's milliseconds.
    pub fn clock() -> u64 {
        sys::clock()
    }
}
