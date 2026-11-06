//! The client's network thread, which waits on one queue for everything: requests carried out in order, pictures one
//! at a time, and two event streams, one for the lists and one for the open task. A picture is decoded on a thread of
//! its own. News goes back through a callback, which wakes the window.
use alloc::{boxed::Box, collections::VecDeque, string::{String, ToString}, vec::Vec};
use crate::api::{Command, Delta, InboxItem, Item, Machine, Page, Permission, Session, folders, rows, texts};
use crate::endpoints::{Answer, Answers, Api, NewSession, Step, encoded, get, new_session_json, post, sessions_path};
use crate::http::{Client, Error, Exchange, Expect, Patience, Reply};
use crate::rules::TaskFilter;
use crate::platform::{ANYTHING, Reactor, Receiver, Ringer, Sender, Watch, channel, now, spawn};
use crate::image;
use oscar_ui::widgets::Picture;
use serde_json::{Value, json};
use alloc::sync::Arc;
use core::time::Duration;
use oscar_http::{Connector, Transport};

/// How many transcript entries to read at a time. Tool output can be 64 KiB each.
pub const PAGE: usize = 60;
pub const KINDS: &str = "userMessage,agentMessage,notice,toolCall,reasoning,plan,compaction";
const RETRY_MIN: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(30);
/// How often to ask whether a machine has started a task, and how many times.
const START_POLL: Duration = Duration::from_millis(500);
const START_POLLS: u32 = 60;

#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    /// All the lists, with the tasks narrowed to the filter.
    Refresh(TaskFilter),
    Watch(Option<String>),
    Open(String),
    /// Opens a task far enough back to have this item.
    OpenAt { session: String, item: String },
    Older(String, i64),
    CatchUp(String, i64),
    Send { session: String, text: String, client_id: String },
    Interrupt { session: String, client_id: String },
    /// `decision` is the kind of the option chosen, and `answers` are for the questions it came with, if any.
    Permission { id: String, decision: String, answers: Answers, client_id: String },
    Reply { id: String, body: Value },
    Seen { id: String, revision: i64 },
    Reviewed { session: String, item: String },
    Folders(String),
    /// Starts a task, and says when it's there.
    Start(Box<NewSession>),
    /// A picture, by its blob's id. The latest asked for comes first, as a task opens at its end.
    Image(String),
    /// Don't start on the pictures still waiting: their task has closed.
    ForgetImages,
    /// Anything else there is to ask. See `endpoints`.
    Api(Api),
    /// The user asked to try again: the list's stream connects now, rather than when it next would, and even if the server
    /// had refused the key.
    Reconnect,
}

// News is sent once and then read: boxing a row or an answer would only make it harder to match on.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum News {
    /// The stream connected, or fell behind: everything may be out of date.
    Stale,
    /// Something in a list changed.
    Changed,
    /// Something in the Inbox changed, or a permission did.
    InboxChanged,
    Lists { sessions: Vec<Session>, inbox: Vec<InboxItem>, permissions: Vec<Permission>, machines: Vec<Machine> },
    Session(Session),
    Item(String, Item),
    /// The open task's stream connected, or its history was replaced.
    TaskStale(String),
    TaskReset(String),
    /// Text as a task produces it.
    Delta(Delta),
    /// The streams open when the task's stream connected. Text streams that aren't here have ended.
    Streams { session: String, streams: Vec<Delta> },
    StreamsEnded { session: String, streams: Vec<String> },
    /// A command of the open task changed.
    Command(Command),
    /// A To-do changed.
    Todo(String),
    /// A note changed, by its path.
    Note(String),
    /// A post on the board.
    Post(String),
    /// A file was shared.
    File,
    /// A setting changed, by its key: `webb-display`, `webb-read`…
    Settings(String),
    Page { session: String, page: Page, older: bool },
    CaughtUp { session: String, page: Page, count: usize },
    Sent { session: String, client_id: String },
    SendFailed { session: String, client_id: String, why: String },
    /// An item's answer or read has gone through.
    Replied(String),
    /// A permission's answer has gone through. It stays pending until its task hears.
    PermissionAnswered(String),
    /// An item or a permission wasn't answered, or read. `status` is the server's, if it got that far, and `why` its words
    /// or what went wrong instead: something already answered says so here.
    AnswerFailed { id: String, status: Option<u16>, why: String },
    Folders(String, Vec<String>),
    /// A picture's pixels, or `None` if they can't be had. Its name shows instead, so that isn't an
    /// error to report, whatever the reason: not even a refusal means the key is bad, since only
    /// some paths may be open to this client.
    Image { blob: String, picture: Option<Arc<Picture>> },
    Started(String),
    StartFailed(String),
    /// What an `Api` request came to.
    Answer(Answer),
    /// It didn't work. `status` is the server's, if it got that far, and `why` its words or what went wrong instead.
    ApiFailed { call: Api, status: Option<u16>, why: String },
    Failed(String),
    Offline(String),
    /// The server won't do this for this key, which can still do other things.
    Refused(String),
    SignedOut,
}

/// The one field of an event's data.
fn field(data: &str, key: &str) -> Option<String> {
    let value: Value = serde_json::from_str(data).ok()?;
    value.get(key)?.as_str().map(str::to_string)
}

fn list_event(name: &str, data: &str) -> Option<News> {
    match name {
        "hello" | "resync" => Some(News::Stale),
        "session" => serde_json::from_str(data).ok().as_ref().and_then(Session::parse).map(News::Session),
        "inbox" | "permission" => Some(News::InboxChanged),
        "machine" => Some(News::Changed),
        "action" => field(data, "id").map(News::Todo),
        "note" => field(data, "path").map(News::Note),
        "post" => field(data, "id").map(News::Post),
        "file" => Some(News::File),
        "settings" => field(data, "key").map(News::Settings),
        _ => None,
    }
}

fn task_event(session: &str, name: &str, data: &str) -> Option<News> {
    match name {
        "hello" | "resync" => Some(News::TaskStale(session.to_string())),
        "reset" => Some(News::TaskReset(session.to_string())),
        "item" => {
            let value: Value = serde_json::from_str(data).ok()?;
            Some(News::Item(session.to_string(), Item::parse(&value)?))
        }
        "session" => serde_json::from_str(data).ok().as_ref().and_then(Session::parse).map(News::Session),
        "delta" => serde_json::from_str(data).ok().as_ref().and_then(Delta::parse).map(News::Delta),
        "streams" => {
            let value: Value = serde_json::from_str(data).ok()?;
            let streams = rows(&value, "streams").iter().filter_map(Delta::parse).collect();
            Some(News::Streams { session: session.to_string(), streams })
        }
        "streamsEnded" => {
            let value: Value = serde_json::from_str(data).ok()?;
            Some(News::StreamsEnded { session: session.to_string(), streams: texts(&value, "streams") })
        }
        "command" => serde_json::from_str(data).ok().as_ref().and_then(Command::parse).map(News::Command),
        _ => None,
    }
}

fn items_path(session: &str, query: &str) -> String {
    format!("/api/sessions/{}/items?{query}&kinds={KINDS}", encoded(session))
}

/// What the answer to the present step is for.
enum Job {
    /// The lists so far, in the order of `LISTS`.
    Lists(Vec<Value>),
    Page { session: String, older: bool },
    CatchUp(String),
    Send { session: String, client_id: String },
    /// The command it made is news, as the event may be behind.
    Command,
    Permission(String),
    Reply(String),
    Reviewed,
    Folders(String),
    Start,
    /// Waiting for a machine to take the command called this, asking this many more times.
    Starting { name: String, left: u32 },
    Api(Api),
}
/// The lists after the tasks, in the order they're asked for.
const LISTS: [&str; 3] = ["/api/inbox", "/api/permissions", "/api/machines"];

/// The first step of a request for the work queue.
fn first_step(request: Request) -> Option<(Job, Step)> {
    Some(match request {
        Request::Watch(_) | Request::Image(_) | Request::ForgetImages | Request::Reconnect => return None,
        Request::Refresh(filter) => (Job::Lists(Vec::new()), get(sessions_path(&filter))),
        Request::Open(session) => {
            let path = items_path(&session, &format!("tail={PAGE}"));
            (Job::Page { session, older: false }, get(path))
        }
        Request::OpenAt { session, item } => {
            let path = items_path(&session, &format!("tail={PAGE}&item={}", encoded(&item)));
            (Job::Page { session, older: false }, get(path))
        }
        Request::Older(session, before) => {
            let path = items_path(&session, &format!("beforeOrd={before}&limit={PAGE}"));
            (Job::Page { session, older: true }, get(path))
        }
        Request::CatchUp(session, after) => {
            let path = items_path(&session, &format!("afterSeq={after}&limit={PAGE}"));
            (Job::CatchUp(session), get(path))
        }
        Request::Send { session, text, client_id } => {
            let body = json!({"kind": "send", "payload": {"content": [{"type": "text", "text": text}], "delivery": "auto"}, "clientMessageId": client_id});
            let path = format!("/api/sessions/{}/commands", encoded(&session));
            (Job::Send { session, client_id }, post(path, body))
        }
        Request::Interrupt { session, client_id } => {
            let body = json!({"kind": "interrupt", "payload": {}, "clientMessageId": client_id});
            (Job::Command, post(format!("/api/sessions/{}/commands", encoded(&session)), body))
        }
        Request::Permission { id, decision, answers, client_id } => {
            let body = json!({"decision": decision, "answers": answers, "clientMessageId": client_id});
            let path = format!("/api/permissions/{}", encoded(&id));
            (Job::Permission(id), post(path, body))
        }
        Request::Reply { id, body } => {
            let path = format!("/api/inbox/{}", encoded(&id));
            (Job::Reply(id), post(path, body))
        }
        Request::Seen { id, revision } => {
            let body = json!({"ids": [id], "expectedRevision": revision});
            (Job::Reply(id), post(String::from("/api/inbox/seen"), body))
        }
        // A task that started working again has nothing to review.
        Request::Reviewed { session, item } => {
            (Job::Reviewed, post(format!("/api/sessions/{}/reviewed", encoded(&session)), json!({"itemId": item})))
        }
        Request::Folders(machine) => {
            let path = format!("/api/machines/{}/folders", encoded(&machine));
            (Job::Folders(machine), get(path))
        }
        Request::Start(new) => (Job::Start, post(String::from("/api/sessions"), new_session_json(&new))),
        Request::Api(call) => {
            let step = call.step();
            (Job::Api(call), step)
        }
    })
}

/// What's next for a request.
enum Next {
    Done,
    Then(Job, Step),
    After(Duration, Job, Step),
}

fn lists_news(all: &[Value]) -> News {
    News::Lists {
        sessions: rows(&all[0], "sessions").iter().filter_map(Session::parse).collect(),
        inbox: rows(&all[1], "items").iter().filter_map(InboxItem::parse).collect(),
        permissions: rows(&all[2], "permissions").iter().filter_map(Permission::parse).collect(),
        machines: rows(&all[3], "machines").iter().filter_map(Machine::parse).collect(),
    }
}

/// A new task exists once its machine has taken the command.
fn started_session(value: &Value) -> Option<String> {
    value.get("sessionId").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string)
}

fn ask_again(name: String, left: u32) -> Next {
    let path = format!("/api/commands/{}", encoded(&name));
    Next::After(START_POLL, Job::Starting { name, left }, get(path))
}

fn start_answer(job: Job, answer: Value) -> Result<Result<String, Next>, Error> {
    if let Some(session) = started_session(&answer) {
        return Ok(Ok(session));
    }
    match job {
        Job::Starting { name, left } => {
            if let Some("failed" | "expired" | "canceled") = answer.get("state").and_then(Value::as_str) {
                let why = answer.get("error").and_then(Value::as_str).unwrap_or("").to_string();
                return Err(Error::Status(422, why));
            }
            if left == 0 {
                return Err(Error::Protocol("the machine didn't start the task"));
            }
            Ok(Err(ask_again(name, left - 1)))
        }
        _ => {
            let name = answer.get("id").and_then(Value::as_str).ok_or(Error::Protocol("no command id"))?;
            Ok(Err(ask_again(name.to_string(), START_POLLS - 1)))
        }
    }
}

/// Says an answer didn't go through. Only a key the server refuses is more than that.
fn answer_failed(id: String, error: Error, tell: &(dyn Fn(News) + Send + Sync)) -> Result<Next, Error> {
    let (status, why) = match &error {
        Error::Status(code, words) => (Some(*code), words.clone()),
        other => (None, other.to_string()),
    };
    tell(News::AnswerFailed { id, status, why });
    if error.unauthorized() { Err(error) } else { Ok(Next::Done) }
}

/// Takes the answer to a job's step. An error here is for the caller to report.
fn answered(job: Job, answer: Result<Value, Error>, tell: &(dyn Fn(News) + Send + Sync)) -> Result<Next, Error> {
    match job {
        Job::Lists(mut all) => {
            all.push(answer?);
            if let Some(path) = LISTS.get(all.len() - 1) {
                return Ok(Next::Then(Job::Lists(all), get(path.to_string())));
            }
            tell(lists_news(&all));
        }
        Job::Page { session, older } => tell(News::Page { session, page: Page::parse(&answer?), older }),
        Job::CatchUp(session) => {
            let value = answer?;
            let count = rows(&value, "items").len();
            tell(News::CaughtUp { session, page: Page::parse(&value), count });
        }
        Job::Send { session, client_id } => match answer {
            // Shown even if the event stream is behind, as the event may also come before this.
            Ok(value) => {
                if let Some(command) = Command::parse(&value) {
                    tell(News::Command(command));
                }
                tell(News::Sent { session, client_id });
            }
            Err(e) => {
                tell(News::SendFailed { session, client_id, why: e.to_string() });
                if e.unauthorized() {
                    return Err(e);
                }
            }
        },
        Job::Command => {
            if let Some(command) = Command::parse(&answer?) {
                tell(News::Command(command));
            }
        }
        Job::Permission(id) => match answer {
            Ok(_) => {
                tell(News::PermissionAnswered(id));
                tell(News::InboxChanged);
            }
            Err(e) => return answer_failed(id, e, tell),
        },
        Job::Reply(id) => match answer {
            Ok(_) => {
                tell(News::Replied(id));
                tell(News::InboxChanged);
            }
            Err(e) => return answer_failed(id, e, tell),
        },
        Job::Reviewed => match answer {
            Err(Error::Status(409, _)) => {}
            other => {
                other?;
            }
        },
        Job::Folders(machine) => tell(News::Folders(machine, folders(&answer?))),
        Job::Api(call) => match answer {
            Ok(value) => match call.answer(&value) {
                Some(said) => tell(News::Answer(said)),
                None => tell(News::ApiFailed { call: call.forgetful(), status: None, why: String::from("not the answer asked for") }),
            },
            Err(e) => {
                let (status, why) = match &e {
                    Error::Status(code, words) => (Some(*code), words.clone()),
                    other => (None, other.to_string()),
                };
                tell(News::ApiFailed { call: call.forgetful(), status, why });
                if e.unauthorized() {
                    return Err(e);
                }
            }
        },
        job @ (Job::Start | Job::Starting { .. }) => match answer.and_then(|value| start_answer(job, value)) {
            Ok(Ok(session)) => tell(News::Started(session)),
            Ok(Err(next)) => return Ok(next),
            Err(e) if e.unauthorized() => return Err(e),
            Err(e) => tell(News::StartFailed(e.to_string())),
        },
    }
    Ok(Next::Done)
}

/// Where a picture is. The server's `GET /api/blobs/{sha256}`.
pub fn image_path(blob: &str) -> String {
    format!("/api/blobs/{}", encoded(blob))
}

/// A connection the network thread is seeing to.
struct Lane<T> {
    exchange: Option<Exchange<T>>,
    watch: Option<Watch>,
    /// What its events are reported as. New for each connection, so that one left over from the last means nothing.
    key: u64,
    ready: bool,
}
impl<T: Transport> Lane<T> {
    fn new() -> Self {
        Self { exchange: None, watch: None, key: 0, ready: false }
    }
    fn busy(&self) -> bool {
        self.exchange.is_some()
    }
    fn start(&mut self, exchange: Exchange<T>, keys: &mut u64) {
        *keys += 1;
        self.key = *keys;
        self.exchange = Some(exchange);
        self.ready = true;
    }
    fn stop(&mut self, reactor: &mut Reactor) {
        reactor.forget(&mut self.watch);
        self.exchange = None;
        self.ready = false;
    }
    /// If it can go on: as far as it can. How it ended, if it did.
    fn poll(&mut self, reactor: &mut Reactor, event: &mut dyn FnMut(&str, &str)) -> Option<Result<Reply, Error>> {
        if !core::mem::take(&mut self.ready) {
            return None;
        }
        let exchange = self.exchange.as_mut()?;
        let result = exchange.advance(event);
        match result {
            Err(e) if e.waiting() => {
                if exchange.take_again() {
                    self.ready = true;
                    return None;
                }
                let followed = reactor.follow(&mut self.watch, exchange.stream(), self.key);
                let why = followed.err()?;
                self.stop(reactor);
                Some(Err(oscar_http::Error::Io(why).into()))
            }
            result => {
                self.stop(reactor);
                Some(result)
            }
        }
    }
    /// When it needs to be looked at, whatever else happens.
    fn wake_at(&self) -> u64 {
        match &self.exchange {
            _ if self.ready => 0,
            Some(exchange) => exchange.due(),
            None => u64::MAX,
        }
    }
    /// It's been told something, or its time has come.
    fn notice(&mut self, keys: &[u64], now: u64) {
        if self.busy() && (self.wake_at() <= now || keys.iter().any(|&key| key == self.key || key == ANYTHING)) {
            self.ready = true;
        }
    }
}

type EventNews = Box<dyn Fn(&str, &str) -> Option<News>>;

/// An event stream, kept open as long as it is wanted.
struct Follow<T> {
    path: String,
    event: EventNews,
    lane: Lane<T>,
    /// When to connect again, and how long the time after that.
    at: u64,
    retry: Duration,
}

fn later(interval: Duration) -> u64 {
    now().saturating_add(u64::try_from(interval.as_nanos()).unwrap_or(u64::MAX))
}

/// One item of work for the network thread.
enum Inbox {
    Request(Request),
    /// The picture being decoded is finished with.
    Decoded,
    Stop,
}

struct Core<C: Connector> {
    client: Client<C>,
    patience: Patience,
    tell: Arc<dyn Fn(News) + Send + Sync>,
    reactor: Reactor,
    keys: u64,

    queue: VecDeque<Request>,
    work: Lane<C::Stream>,
    job: Option<(Job, Step)>,
    /// When to send the job's step, if it hasn't been yet.
    step_at: Option<u64>,
    tries: u32,

    /// One picture at a time, so a slow one holds up nothing and only one is ever being decoded. The newest asked for
    /// goes first, as a task opens at its end.
    images: Vec<String>,
    image: Lane<C::Stream>,
    fetching: Option<String>,
    decoding: bool,
    decoder: Sender<(String, Vec<u8>)>,

    list: Option<Follow<C::Stream>>,
    task: Option<Follow<C::Stream>>,
}

impl<C: Connector + Clone> Core<C> {
    /// Keeps a stream going. Its lane is `None` once the server has refused the key.
    fn pump_stream(slot: &mut Option<Follow<C::Stream>>, client: &Client<C>, patience: &Patience, tell: &(dyn Fn(News) + Send + Sync), reactor: &mut Reactor, keys: &mut u64) {
        let Some(follow) = slot else { return };
        loop {
            let ended = if follow.lane.busy() {
                let (event, retry) = (&follow.event, &mut follow.retry);
                let polled = follow.lane.poll(reactor, &mut |name, data| {
                    *retry = RETRY_MIN;
                    if let Some(news) = event(name, data) {
                        tell(news);
                    }
                });
                let Some(ended) = polled else { return };
                ended
            } else {
                if now() < follow.at {
                    return;
                }
                match client.begin("GET", &follow.path, None, Expect::Events, patience) {
                    Ok(exchange) => {
                        follow.lane.start(exchange, keys);
                        continue;
                    }
                    Err(e) => Err(e),
                }
            };
            match ended {
                Err(e) if e.unauthorized() => {
                    tell(News::SignedOut);
                    *slot = None;
                    return;
                }
                Err(Error::Status(403, words)) => tell(News::Refused(words)),
                Err(e) => tell(News::Offline(e.to_string())),
                Ok(_) => {}
            }
            follow.at = later(follow.retry);
            follow.retry = (follow.retry * 2).min(RETRY_MAX);
        }
    }

    fn follow(&self, path: String, event: impl Fn(&str, &str) -> Option<News> + 'static) -> Follow<C::Stream> {
        Follow { path, event: Box::new(event), lane: Lane::new(), at: 0, retry: RETRY_MIN }
    }

    fn pump_images(&mut self) {
        loop {
            if self.image.busy() {
                let Some(ended) = self.image.poll(&mut self.reactor, &mut |_, _| {}) else { return };
                let blob = self.fetching.take().unwrap_or_default();
                match ended {
                    Ok(Reply::File(bytes)) => {
                        self.decoding = self.decoder.send((blob.clone(), bytes)).is_ok();
                        if !self.decoding {
                            (self.tell)(News::Image { blob, picture: None });
                        }
                    }
                    _ => (self.tell)(News::Image { blob, picture: None }),
                }
                continue;
            }
            if self.decoding {
                return;
            }
            let Some(blob) = self.images.pop() else { return };
            match self.client.begin("GET", &image_path(&blob), None, Expect::File(image::MAX_FILE), &self.patience) {
                Ok(exchange) => {
                    self.fetching = Some(blob);
                    self.image.start(exchange, &mut self.keys);
                }
                Err(_) => (self.tell)(News::Image { blob, picture: None }),
            }
        }
    }

    /// The present step has had its answer.
    fn step_answered(&mut self, answer: Result<Reply, Error>) {
        let Some((job, step)) = self.job.take() else { return };
        // A proxy with no server behind it, for the moment. Asking again changes nothing, as it does after a POST.
        if step.method == "GET" && self.tries < 2 && matches!(answer, Err(Error::Status(502..=504, _))) {
            self.tries += 1;
            self.job = Some((job, step));
            self.step_at = Some(later(RETRY_MIN));
            return;
        }
        self.tries = 0;
        let answer = answer.map(|reply| match reply {
            Reply::Json(value) => value,
            _ => Value::Null,
        });
        match answered(job, answer, &*self.tell) {
            Ok(Next::Done) => {}
            Ok(Next::Then(job, step)) => {
                self.job = Some((job, step));
                self.step_at = Some(0);
            }
            Ok(Next::After(delay, job, step)) => {
                self.job = Some((job, step));
                self.step_at = Some(later(delay));
            }
            Err(e) if e.unauthorized() => (self.tell)(News::SignedOut),
            Err(Error::Status(403, words)) => (self.tell)(News::Refused(words)),
            Err(Error::Status(code, words)) => (self.tell)(News::Failed(format!("{code} {words}"))),
            Err(e) => (self.tell)(News::Failed(e.to_string())),
        }
    }

    fn pump_work(&mut self) {
        loop {
            if self.work.busy() {
                let Some(answer) = self.work.poll(&mut self.reactor, &mut |_, _| {}) else { return };
                self.step_answered(answer);
                continue;
            }
            if let Some(at) = self.step_at {
                if now() < at {
                    return;
                }
                self.step_at = None;
                let Some((_, step)) = &self.job else { continue };
                let headers: Vec<(&str, &str)> = step.headers.iter().map(|(name, value)| (*name, value.as_str())).collect();
                match self.client.begin_with(step.method, &step.path, step.body.as_ref(), &headers, Expect::Json, &self.patience) {
                    Ok(exchange) => self.work.start(exchange, &mut self.keys),
                    Err(e) => self.step_answered(Err(e)),
                }
                continue;
            }
            let Some(request) = self.queue.pop_front() else { return };
            if let Some((job, step)) = first_step(request) {
                self.job = Some((job, step));
                self.step_at = Some(0);
            }
        }
    }

    fn take(&mut self, request: Request) {
        match request {
            Request::Watch(session) => {
                // Closed now, whatever it was up to.
                if let Some(mut old) = self.task.take() {
                    old.lane.stop(&mut self.reactor);
                }
                self.task = session.map(|session| {
                    let path = format!("/api/events?sessions={}", encoded(&session));
                    self.follow(path, move |name, data| task_event(&session, name, data))
                });
            }
            Request::Image(blob) => self.images.push(blob),
            Request::ForgetImages => self.images.clear(),
            Request::Reconnect => match &mut self.list {
                Some(follow) if !follow.lane.busy() => {
                    follow.at = 0;
                    follow.retry = RETRY_MIN;
                }
                Some(_) => {}
                None => self.follow_list(),
            },
            request => self.queue.push_back(request),
        }
    }

    fn follow_list(&mut self) {
        self.list = Some(self.follow(String::from("/api/events?list=1"), list_event));
    }

    fn run(mut self, inbox: Receiver<Inbox>) {
        self.follow_list();
        let mut ready = Vec::new();
        loop {
            for message in inbox.try_iter() {
                match message {
                    Inbox::Request(request) => self.take(request),
                    Inbox::Decoded => self.decoding = false,
                    Inbox::Stop => return,
                }
            }
            for slot in [&mut self.list, &mut self.task] {
                Self::pump_stream(slot, &self.client, &self.patience, &*self.tell, &mut self.reactor, &mut self.keys);
            }
            self.pump_images();
            self.pump_work();
            let streams = [&self.list, &self.task];
            let until = streams
                .iter()
                .filter_map(|slot| slot.as_ref())
                .map(|follow| if follow.lane.busy() { follow.lane.wake_at() } else { follow.at })
                .chain([self.image.wake_at(), self.work.wake_at(), self.step_at.unwrap_or(u64::MAX)])
                .min()
                .unwrap_or(u64::MAX);
            ready.clear();
            if let Err(why) = self.reactor.wait(until, &mut ready) {
                (self.tell)(News::Offline(why));
                return;
            }
            let at = now();
            self.work.notice(&ready, at);
            self.image.notice(&ready, at);
            for follow in [&mut self.list, &mut self.task].into_iter().flatten() {
                follow.lane.notice(&ready, at);
            }
        }
    }
}

/// The running network thread. Dropping this ends it, closing every connection.
pub struct Net {
    inbox: Sender<Inbox>,
    ringer: Ringer,
}
impl Net {
    pub fn start<C: Connector + Clone + Send + 'static>(client: Client<C>, tell: impl Fn(News) + Send + Sync + 'static) -> Self {
        Self::start_with(client, Patience::default(), tell)
    }
    pub fn start_with<C: Connector + Clone + Send + 'static>(client: Client<C>, patience: Patience, tell: impl Fn(News) + Send + Sync + 'static) -> Self {
        let tell: Arc<dyn Fn(News) + Send + Sync> = Arc::new(tell);
        let (reactor, ringer) = Reactor::new().expect("an event queue");
        let (inbox, messages) = channel::<Inbox>();
        let (decoder, wanted) = channel::<(String, Vec<u8>)>();
        let (shown, finished, bell) = (tell.clone(), inbox.clone(), ringer.clone());
        spawn(move || {
            while let Ok((blob, bytes)) = wanted.recv() {
                let picture = image::decode(&bytes).map(Arc::new);
                drop(bytes);
                shown(News::Image { blob, picture });
                let _ = finished.send(Inbox::Decoded);
                bell.ring();
            }
        });
        spawn(move || {
            Core {
                client,
                patience,
                tell,
                reactor,
                keys: 0,
                queue: VecDeque::new(),
                work: Lane::new(),
                job: None,
                step_at: None,
                tries: 0,
                images: Vec::new(),
                image: Lane::new(),
                fetching: None,
                decoding: false,
                decoder,
                list: None,
                task: None,
            }
            .run(messages)
        });
        Self { inbox, ringer }
    }
    pub fn request(&mut self, request: Request) {
        let _ = self.inbox.send(Inbox::Request(request));
        self.ringer.ring();
    }
}
impl Drop for Net {
    fn drop(&mut self) {
        let _ = self.inbox.send(Inbox::Stop);
        self.ringer.ring();
    }
}
