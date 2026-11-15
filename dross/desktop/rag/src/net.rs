//! The exchange with qoi, on threads of its own (2.4).
//!
//! [`Client`] carries out one [`request::Request`] and answers with a [`request::Answer`].
//! It knows nothing about windows or listings. [`Net`] runs a few of them, each with its
//! own [`Client`], over one [`Desk`]: the queue's rules are the same for all of them —
//! in order, one per pane, a picture behind anything else — and what a thread holds is a
//! connection nobody else is using.
//!
//! Nothing here is interrupted, and nothing here asks again for something qoi was seen to
//! receive (2.4). A reply the user stopped waiting for still comes back with the
//! generation it was asked for, and the model drops it.

use crate::{
    api::{self, Write},
    request::{self, Answer, Failure, Request},
};
use alloc::{
    boxed::Box, collections::VecDeque, format, string::String, string::ToString, sync::Arc, vec,
    vec::Vec,
};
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
    /// Another thread's own way of asking the same place, with connections of its own.
    /// What is kept is what that thread finished cleanly; nothing is handed over, which
    /// is what keeps one slow answer from holding up another (`pool::Pool::share`).
    pub fn share(&self) -> Self
    where
        C: Clone,
    {
        Self {
            pool: self.pool.share(),
            timeouts: self.timeouts,
            clock: self.clock,
            log: self.log,
        }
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

/// How many things are asked of qoi at once.
///
/// One. Asking three at a time was measured against qoi twice, on hallow over Wi-Fi, in
/// opposite orders (`results/rag-at-once-ab-20261114`): serial was 1.9 s faster on one
/// link and 0.17 s faster on another, and never slower. The reason is in the per-request
/// phases rather than the totals — the same `listing` that took 145 ms on its own took
/// 919 ms while `me` was in flight beside it, and `me` went from 242 ms to 1093 ms.
/// qoi is HTTP/1.0 and serves one request at a time, so two requests in flight do not
/// get two answers sooner; they only make each other look slow while the wall clock
/// stands still. One thread asking one thing at a time is what the server can actually
/// do, and nothing is lost by pretending otherwise.
///
/// This is about qoi, not about the pool or the link: connection reuse is unaffected, and
/// the pool still keeps its one connection warm, which is the part that did help
/// (`results/http-keepalive-20261113`). If qoi ever serves requests concurrently, this
/// constant is the thing to revisit, and the measurement to revisit it with is there.
const AT_ONCE: usize = 1;

/// The threads that ask, and the way to them. Dropping the last of these ends them.
///
/// The UI sends a [`Job`]; [`AT_ONCE`] threads carry them out — one exchange each at a
/// time, over one [`Desk`] — and call `tell` with each [`request::Reply`], which wakes
/// the window (2.4).
pub struct Net {
    desk: Arc<Desk>,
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
        let desk = Arc::new(Desk::new(client.address().to_string()));
        // The client asked for here is the pattern: each thread works from a copy of its
        // own, because what it holds is a connection and those aren't shared.
        for _ in 0..AT_ONCE {
            let worker = client.share();
            let desk = Arc::clone(&desk);
            let tell = Arc::clone(&tell);
            platform::spawn(move || run(worker, desk, tell));
        }
        Self { desk }
    }
    /// Asks for one thing. The answer comes back through `tell`, whenever it comes.
    pub fn ask(&self, job: Job) {
        self.desk.push(job);
    }
    /// Where to ask from now on. What is already on its way keeps its old address.
    pub fn set_address(&self, address: String) {
        self.desk.set_address(address);
    }
}
impl Drop for Net {
    fn drop(&mut self) {
        self.desk.stop();
    }
}

/// What the threads share: what is left to do, and where to ask.
///
/// The queue lives here rather than in one thread because its rules are the same for all
/// of them — one per pane, a newer one replacing an older, a picture behind everything
/// (2.4) — and because two threads with queues of their own would each happily take the
/// same listing. The lock is held only while the queue is being changed, never while a
/// request is on the wire: that is what lets one slow answer leave the others alone.
struct Desk {
    gate: platform::Mutex<Waiting>,
    /// What a thread waits on when there is nothing to do.
    more: platform::Condvar,
}

/// The queue, and the two things every thread has to agree about.
struct Waiting {
    queue: Queue,
    /// `HOST:PORT`, as the last change said. Read before each exchange, so that a change
    /// lands on the next request and never interrupts one on its way (2.4).
    address: String,
    /// The number the next thing asked for gets. Every reply has to say what it answers.
    ids: u64,
    /// Asked to stop, which is heard after whatever is on its way has come back.
    stopped: bool,
}

impl Desk {
    fn new(address: String) -> Self {
        Self {
            gate: platform::Mutex::new(Waiting {
                queue: Queue::new(),
                address,
                ids: 0,
                stopped: false,
            }),
            more: platform::Condvar::new(),
        }
    }
    /// Adds one thing to do, and wakes whoever was waiting for something to do.
    fn push(&self, mut job: Job) {
        {
            let mut waiting = self.gate.lock();
            // The window numbers its own asks; a job that came without a number gets one
            // here, so that every reply says what it answers.
            if job.id == 0 {
                waiting.ids += 1;
                job.id = waiting.ids;
            }
            waiting.queue.push(job);
        }
        self.more.notify_all();
    }
    /// Where to ask from now on.
    fn set_address(&self, address: String) {
        self.gate.lock().address = address;
    }
    fn address(&self) -> String {
        self.gate.lock().address.clone()
    }
    fn stop(&self) {
        {
            self.gate.lock().stopped = true;
        }
        self.more.notify_all();
    }
    /// The next thing to do, waiting for one. Nothing is only nothing when the desk has
    /// been asked to stop: that is the end of a thread's life.
    fn take(&self) -> Option<Job> {
        let mut found = None;
        platform::wait_for(&self.gate, &self.more, |waiting| {
            found = if waiting.stopped {
                None
            } else {
                waiting.queue.take()
            };
            found.is_some() || waiting.stopped
        });
        found
    }
}

/// One thread's whole life: take what's asked, do one exchange, say what came of it, and
/// go back for more. Nothing here is interrupted, and nothing here is asked twice.
fn run<C>(mut client: Client<C>, desk: Arc<Desk>, tell: Arc<dyn Fn(request::Reply) + Send + Sync>)
where
    C: Connector + Send + 'static,
{
    while let Some(job) = desk.take() {
        let address = desk.address();
        if address != client.address() {
            client.set_address(address);
        }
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
    use std::ops::{Deref, DerefMut};
    pub use std::sync::Condvar;

    /// The host's lock, with the panic-carrying `Result` its `lock` answers with taken
    /// out. A lock that was held when something panicked is holding a value that is
    /// still there, and there is nowhere to take a panic in this program: the thread
    /// that hit it would have ended anyway.
    pub struct Mutex<T>(std::sync::Mutex<T>);
    pub struct Guard<'a, T>(std::sync::MutexGuard<'a, T>);
    impl<T> Mutex<T> {
        pub fn new(value: T) -> Self {
            Self(std::sync::Mutex::new(value))
        }
        pub fn lock(&self) -> Guard<'_, T> {
            Guard(self.0.lock().unwrap_or_else(|gone| gone.into_inner()))
        }
    }
    impl<T> Deref for Guard<'_, T> {
        type Target = T;
        fn deref(&self) -> &T {
            &self.0
        }
    }
    impl<T> DerefMut for Guard<'_, T> {
        fn deref_mut(&mut self) -> &mut T {
            &mut self.0
        }
    }

    /// Nanoseconds since some point before this was called. The log's milliseconds only;
    /// nothing here is on a timer.
    pub fn clock() -> u64 {
        use std::{sync::OnceLock, time::Instant};
        static START: OnceLock<Instant> = OnceLock::new();
        START.get_or_init(Instant::now).elapsed().as_nanos() as u64
    }

    /// Waits on `more` until `ready` says there is something, holding `gate` throughout
    /// except while parked. Both platforms say a wait can end with nothing having
    /// changed, so the answer is looked for in a loop and never assumed.
    pub fn wait_for<T>(gate: &Mutex<T>, more: &Condvar, mut ready: impl FnMut(&mut T) -> bool) {
        let mut held = gate.lock();
        while !ready(&mut held) {
            held = Guard(more.wait(held.0).unwrap_or_else(|gone| gone.into_inner()));
        }
    }

    pub fn spawn(f: impl FnOnce() + Send + 'static) {
        std::thread::spawn(f);
    }
}

#[cfg(not(feature = "std"))]
mod platform {
    // Oscar's lock answers with its guard directly, which is the shape the shared code
    // above is written against; the host's needs the wrapper two functions up.
    pub use dross_rt::sync::{Condvar, Mutex};
    use dross_rt::{
        sys,
        thread::{Options, spawn_with},
    };

    /// Parsing one answer recurses a little.
    const STACK: u64 = 2 << 20;

    /// Waits on `more` until `ready` says there is something, holding `gate` throughout
    /// except while parked. A wait can end with nothing changed, so this checks in a loop
    /// — which is what the wait is documented to need.
    pub fn wait_for<T>(gate: &Mutex<T>, more: &Condvar, mut ready: impl FnMut(&mut T) -> bool) {
        let mut held = gate.lock();
        while !ready(&mut held) {
            held = more.wait(held);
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
