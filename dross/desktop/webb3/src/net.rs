//! The client's network thread, which waits on one queue for everything: requests carried out in order, pictures one
//! at a time, files being saved, and two event streams, one for the lists and one for the open task. A picture is decoded
//! on a thread of its own, and a file is written on another. News goes back through a callback, which wakes the window.
use alloc::{boxed::Box, collections::VecDeque, string::{String, ToString}, vec::Vec};
use crate::api::{BlobUpload, Command, Delta, InboxItem, Item, Machine, Page, Permission, Session, folders, rows, texts};
use crate::endpoints::{Answer, Answers, Api, Step, base64, encoded, get, post, sessions_path};
use crate::files::{Download, SaveDisk, SaveProblem, Write, Wrote, content_path, write_files};
use crate::http::{Client, Error, Exchange, Expect, Patience, Reply, TURN};
use crate::rules::TaskFilter;
use crate::platform::{ANYTHING, Reactor, Receiver, Ringer, Sender, Watch, channel, now, spawn, wait_for};
use crate::image;
use oscar_ui::{FileEntry, widgets::Picture};
use serde_json::{Value, json};
use alloc::sync::Arc;
use core::time::Duration;
use oscar_http::{Connector, Transport};

/// How many transcript entries to read at a time. Tool output can be 64 KiB each.
pub const PAGE: usize = 60;
pub const KINDS: &str = "userMessage,agentMessage,notice,toolCall,reasoning,plan,compaction";
const RETRY_MIN: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(30);
/// The largest file that can be attached, and picture. The server's limits.
pub const MAX_ATTACHED_FILE: u64 = 25 << 20;
pub const MAX_ATTACHED_IMAGE: u64 = 5 << 20;
/// How much of a text file to show.
const MAX_SHOWN_TEXT: usize = 64 << 10;
/// How often to say how an upload is going, in bytes.
const UPLOAD_TOLD: u64 = 256 << 10;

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
    /// A send with more to it than words, from `endpoints::Message::payload`, or one sent again as it was. It's told of as
    /// `Send` is.
    SendMessage { session: String, payload: Value, client_id: String },
    Interrupt { session: String, client_id: String },
    /// `decision` is the kind of the option chosen, and `answers` are for the questions it came with, if any.
    Permission { id: String, decision: String, answers: Answers, client_id: String },
    Reply { id: String, body: Value },
    Seen { id: String, revision: i64 },
    Reviewed { session: String, item: String },
    Folders(String),
    /// What's in a folder of the program's own files, "" being the top.
    ListFiles(String),
    /// Looks at a file to attach, for the draft called `owner`.
    Attach { owner: String, path: String },
    /// A text file's words, to show.
    ReadText { owner: String, path: String },
    /// Sends a file to the server, for a message. Only one goes at a time, and nothing else waits for it.
    Upload { owner: String, path: String, media_type: String },
    /// A picture, by its blob's id. The latest asked for comes first, as a task opens at its end.
    Image(String),
    /// A shared file that's a picture, by its id, which comes as `News::Image` by its `file_picture_key`.
    FilePicture(String),
    /// The start of a shared file, by its id: all of it, or as much as `limit` if it's more than that.
    FileStart { id: String, limit: Option<usize> },
    /// Saves a file to the disk, with news of how it goes, holding up nothing else. See `files`.
    Download(Box<Download>),
    /// Stops saving a file, and what it had so far goes. There's no more news of it.
    CancelDownload(u64),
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
    /// No answer came, or none that says, so it may or may not have arrived. Sending it again with this id is safe.
    SendFailed { session: String, client_id: String, why: String },
    /// The server said no, so it hasn't arrived.
    SendRefused { session: String, client_id: String, why: String },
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
    /// What a `Request::ListFiles` found.
    FilesListed { folder: String, entries: Vec<FileEntry> },
    Attached(Attached),
    AttachFailed { owner: String, path: String, problem: FileProblem },
    /// What a `Request::ReadText` found.
    TextRead { owner: String, path: String, text: String },
    /// `sent` bytes have gone of about `total`.
    Uploading { owner: String, path: String, sent: u64, total: u64 },
    Uploaded { owner: String, path: String, blob: String },
    UploadFailed { owner: String, path: String, why: String },
    /// What a `Request::FileStart` found, or `None` if it can't be had.
    FileStart { id: String, bytes: Option<Vec<u8>> },
    /// A file being saved has reached this far, of `total` if that's known.
    Downloading { id: u64, done: u64, total: Option<u64> },
    /// It's where it was to go.
    Downloaded(u64),
    /// It isn't, and nothing is left of it.
    DownloadFailed { id: u64, problem: SaveProblem },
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

/// What the program can read, in the directory it was given. Paths are relative to the top.
pub trait Files: Send {
    fn list(&mut self, folder: &str) -> Option<Vec<FileEntry>>;
    fn size(&mut self, path: &str) -> Result<u64, FileProblem>;
    fn read(&mut self, path: &str, limit: usize) -> Result<Vec<u8>, FileProblem>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileProblem {
    TooLarge,
    Unreadable,
}

/// A file looked at to attach.
#[derive(Clone, Debug, PartialEq)]
pub struct Attached {
    pub owner: String,
    pub path: String,
    pub media_type: String,
    pub size: u64,
    /// A picture of it, if it's one this can read.
    pub picture: Option<Arc<Picture>>,
}

/// The type of a file, by its first bytes if it's a picture and otherwise by its name. The server checks a picture's type
/// against its bytes, and takes anything for the rest.
pub fn media_type(name: &str, bytes: &[u8]) -> &'static str {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return "image/png";
    }
    if bytes.starts_with(b"\xff\xd8\xff") {
        return "image/jpeg";
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return "image/gif";
    }
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        return "image/webp";
    }
    let extension = name.rsplit_once('.').map_or(String::new(), |(_, extension)| extension.to_ascii_lowercase());
    match extension.as_str() {
        "txt" | "log" | "rs" | "c" | "h" | "py" | "sh" | "toml" | "yaml" | "yml" | "ts" | "tsx" | "js" | "cs" | "go" => "text/plain",
        "md" => "text/markdown",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "json" => "application/json",
        "xml" => "application/xml",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "gz" => "application/gzip",
        _ => "application/octet-stream",
    }
}

/// Whether its name says it may be a picture, so that it's worth reading to find out.
fn may_be_picture(name: &str) -> bool {
    let extension = name.rsplit_once('.').map_or(String::new(), |(_, extension)| extension.to_ascii_lowercase());
    matches!(extension.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "")
}

/// Whether it goes in a message as a picture.
pub fn is_inline_image(media_type: &str) -> bool {
    matches!(media_type, "image/png" | "image/jpeg" | "image/gif" | "image/webp")
}

fn name_of(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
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
    Api(Api),
}
/// The lists after the tasks, in the order they're asked for.
const LISTS: [&str; 3] = ["/api/inbox", "/api/permissions", "/api/machines"];

/// The first step of a request for the work queue.
fn first_step(request: Request) -> Option<(Job, Step)> {
    Some(match request {
        Request::Watch(_)
        | Request::Image(_)
        | Request::FilePicture(_)
        | Request::FileStart { .. }
        | Request::Download(_)
        | Request::CancelDownload(_)
        | Request::ForgetImages
        | Request::Reconnect
        | Request::ListFiles(_)
        | Request::Attach { .. }
        | Request::ReadText { .. }
        | Request::Upload { .. } => return None,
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
        Request::SendMessage { session, payload, client_id } => {
            let body = json!({"kind": "send", "payload": payload, "clientMessageId": client_id});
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
        Request::Api(call) => {
            let step = call.step();
            (Job::Api(call), step)
        }
    })
}

fn lists_news(all: &[Value]) -> News {
    News::Lists {
        sessions: rows(&all[0], "sessions").iter().filter_map(Session::parse).collect(),
        inbox: rows(&all[1], "items").iter().filter_map(InboxItem::parse).collect(),
        permissions: rows(&all[2], "permissions").iter().filter_map(Permission::parse).collect(),
        machines: rows(&all[3], "machines").iter().filter_map(Machine::parse).collect(),
    }
}

/// Says an answer didn't go through. Only a key the server refuses is more than that.
fn answer_failed(id: String, error: Error, tell: &(dyn Fn(News) + Send + Sync)) -> Result<Option<(Job, Step)>, Error> {
    let (status, why) = match &error {
        Error::Status(code, words) => (Some(*code), words.clone()),
        other => (None, other.to_string()),
    };
    tell(News::AnswerFailed { id, status, why });
    if error.unauthorized() { Err(error) } else { Ok(None) }
}

/// Takes the answer to a job's step. An error here is for the caller to report.
/// It says what's next for the request, if anything is.
fn answered(job: Job, answer: Result<Value, Error>, tell: &(dyn Fn(News) + Send + Sync)) -> Result<Option<(Job, Step)>, Error> {
    match job {
        Job::Lists(mut all) => {
            all.push(answer?);
            if let Some(path) = LISTS.get(all.len() - 1) {
                return Ok(Some((Job::Lists(all), get(path.to_string()))));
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
                match &e {
                    Error::Status(400..500, words) if !words.is_empty() => tell(News::SendRefused { session, client_id, why: words.clone() }),
                    Error::Status(400..500, _) => tell(News::SendRefused { session, client_id, why: e.to_string() }),
                    _ => tell(News::SendFailed { session, client_id, why: e.to_string() }),
                }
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
    }
    Ok(None)
}

/// Where a picture is. The server's `GET /api/blobs/{sha256}`.
pub fn image_path(blob: &str) -> String {
    format!("/api/blobs/{}", encoded(blob))
}

/// What `News::Image` calls a shared file that's a picture. A blob is 64 digits, so this is never one.
pub fn file_picture_key(id: &str) -> String {
    format!("file:{id}")
}

/// What's next on the connection for pictures.
enum Fetch {
    Blob(String),
    FilePicture(String),
    FileStart { id: String, limit: Option<usize> },
}

/// A connection the network thread is seeing to.
struct Lane<T> {
    exchange: Option<Exchange<T>>,
    watch: Option<Watch>,
    /// What its events are reported as. New for each connection, so that one left over from the last means nothing.
    key: u64,
    ready: bool,
    /// Nothing is to be read for now, however much is there.
    paused: bool,
}
impl<T: Transport> Lane<T> {
    fn new() -> Self {
        Self { exchange: None, watch: None, key: 0, ready: false, paused: false }
    }
    fn busy(&self) -> bool {
        self.exchange.is_some()
    }
    fn moved(&self) -> u64 {
        self.exchange.as_ref().map_or(0, Exchange::moved)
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
        self.paused = false;
    }
    /// Leaves what's coming with the sender, until `resume`.
    fn pause(&mut self, reactor: &mut Reactor) {
        reactor.forget(&mut self.watch);
        self.ready = false;
        self.paused = true;
    }
    fn resume(&mut self) {
        if core::mem::take(&mut self.paused) {
            self.ready = true;
            if let Some(exchange) = &mut self.exchange {
                exchange.resume();
            }
        }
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
            _ if self.paused => u64::MAX,
            Some(exchange) => exchange.due(),
            None => u64::MAX,
        }
    }
    /// It's been told something, or its time has come.
    fn notice(&mut self, keys: &[u64], now: u64) {
        if self.busy() && !self.paused && (self.wake_at() <= now || keys.iter().any(|&key| key == self.key || key == ANYTHING)) {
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

/// How much of a file goes to be written at a time: as much as one write to a file service carries.
const PIECE: usize = 60 << 10;
/// How many pieces may wait to be written. Past this the file stays with the server until the disk catches up, which is what
/// keeps a download's memory to a few of them, however large the file and however slow the disk.
const MOST_PIECES: usize = 4;
/// Reading starts again at this many, so that it's not for one piece at a time.
const RESUME_AT: usize = 2;
/// How many files are saved at once. Others wait their turn.
const MOST_SAVING: usize = 3;
/// A file too small to say how far along it is by hundredths says so this often.
const SAVE_TOLD: u64 = 256 << 10;
/// How long a program that's ending waits for what it was saving to be cleared away, in nanoseconds.
const CLEARING: u64 = 2_000_000_000;

/// A file on its way to the disk.
struct Saving<T> {
    id: u64,
    lane: Lane<T>,
    /// The piece being read, of which `filled` bytes are.
    piece: Vec<u8>,
    filled: usize,
    /// Pieces gone to be written that haven't been.
    waiting: usize,
    /// How long it should be, if that's known ahead of the response.
    bytes: Option<u64>,
    /// How long it's to be, once the response says, if that wasn't.
    total: Option<u64>,
    read: u64,
    written: u64,
    told: u64,
}

impl<T: Transport> Saving<T> {
    /// Sends what's been read to be written.
    fn send_piece(&mut self, writer: &Sender<Write>) {
        if self.filled > 0 {
            let mut piece = core::mem::take(&mut self.piece);
            piece.truncate(core::mem::take(&mut self.filled));
            self.waiting += 1;
            let _ = writer.send(Write::Piece(self.id, piece));
        }
    }

    /// Reads as far as it can, until there's too much waiting to be written, or it has had its turn. How the body ended, if
    /// it did.
    fn pump(&mut self, reactor: &mut Reactor, writer: &Sender<Write>) -> Option<Result<(), Error>> {
        if !core::mem::take(&mut self.lane.ready) {
            return None;
        }
        let started = self.lane.moved();
        loop {
            if self.waiting >= MOST_PIECES {
                self.lane.pause(reactor);
                return None;
            }
            if self.piece.is_empty() {
                self.piece.resize(PIECE, 0);
            }
            let exchange = self.lane.exchange.as_mut()?;
            match exchange.read_body(&mut self.piece[self.filled..]) {
                Ok(0) => {
                    self.send_piece(writer);
                    self.lane.stop(reactor);
                    return Some(Ok(()));
                }
                Ok(count) => {
                    self.total = self.total.or_else(|| exchange.body_length());
                    self.filled += count;
                    self.read += count as u64;
                    if self.bytes.is_some_and(|bytes| self.read > bytes) {
                        self.lane.stop(reactor);
                        return Some(Err(Error::Protocol("longer than the file")));
                    }
                    if self.filled == PIECE {
                        self.send_piece(writer);
                    }
                    if self.lane.moved() - started >= TURN {
                        self.lane.ready = true;
                        return None;
                    }
                }
                Err(e) if e.waiting() => {
                    self.send_piece(writer);
                    let exchange = self.lane.exchange.as_ref()?;
                    let why = reactor.follow(&mut self.lane.watch, exchange.stream(), self.lane.key).err()?;
                    self.lane.stop(reactor);
                    return Some(Err(oscar_http::Error::Io(why).into()));
                }
                Err(e) => {
                    self.lane.stop(reactor);
                    return Some(Err(e));
                }
            }
        }
    }

}

/// What went wrong with a download on the server's side, or on the way from it.
fn download_problem(error: &Error) -> SaveProblem {
    match error {
        Error::Status(404 | 410, _) => SaveProblem::Gone,
        Error::Status(400..=499, _) => SaveProblem::Refused,
        Error::Protocol("longer than the file") => SaveProblem::Mismatch,
        _ => SaveProblem::Network,
    }
}

/// One item of work for the network thread.
enum Inbox {
    Request(Request),
    /// The picture being decoded is finished with.
    Decoded,
    /// Where files can be read from.
    Files(Box<dyn Files>),
    /// The thread that writes files.
    Writer(Sender<Write>),
    Wrote(Wrote),
    Stop,
}

/// What to do with a picture once it's decoded.
enum Decode {
    /// A picture of a message.
    Blob(String),
    /// A file to attach.
    File(Attached),
}

/// A file on its way to the server.
struct Upload {
    owner: String,
    path: String,
    /// About how many bytes it takes.
    total: u64,
    told: u64,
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
    images: Vec<Fetch>,
    image: Lane<C::Stream>,
    fetching: Option<Fetch>,
    decoding: bool,
    decoder: Sender<(Decode, Vec<u8>)>,

    files: Option<Box<dyn Files>>,
    /// A file at a time, on a connection of its own, so that nothing else waits for it.
    uploads: VecDeque<(String, String, String)>,
    upload: Lane<C::Stream>,
    uploading: Option<Upload>,

    /// Each on a connection of its own. One that's been read is here until it's on the disk.
    saving: Vec<Saving<C::Stream>>,
    saves: VecDeque<Box<Download>>,
    writer: Option<Sender<Write>>,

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
                let blob = match self.fetching.take() {
                    Some(Fetch::FileStart { id, .. }) => {
                        let bytes = match ended {
                            Ok(Reply::File(bytes)) => Some(bytes),
                            _ => None,
                        };
                        (self.tell)(News::FileStart { id, bytes });
                        continue;
                    }
                    Some(Fetch::Blob(blob)) => blob,
                    Some(Fetch::FilePicture(id)) => file_picture_key(&id),
                    None => String::new(),
                };
                match ended {
                    Ok(Reply::File(bytes)) => {
                        self.decoding = self.decoder.send((Decode::Blob(blob.clone()), bytes)).is_ok();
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
            let Some(fetch) = self.images.pop() else { return };
            let begun = match &fetch {
                Fetch::Blob(blob) => self.client.begin("GET", &image_path(blob), None, Expect::File(image::MAX_FILE), &self.patience),
                Fetch::FilePicture(id) => self.client.begin("GET", &content_path(id), None, Expect::File(image::MAX_FILE), &self.patience),
                Fetch::FileStart { id, limit } => {
                    let range = limit.map(|limit| format!("bytes=0-{}", limit.saturating_sub(1)));
                    let extra: Vec<(&str, &str)> = range.iter().map(|range| ("Range", range.as_str())).collect();
                    let most = limit.unwrap_or(crate::files::MAX_TEXT);
                    self.client.begin_with("GET", &content_path(id), None, &extra, Expect::File(most), &self.patience)
                }
            };
            match (begun, fetch) {
                (Ok(exchange), fetch) => {
                    self.fetching = Some(fetch);
                    self.image.start(exchange, &mut self.keys);
                }
                (Err(_), Fetch::Blob(blob)) => (self.tell)(News::Image { blob, picture: None }),
                (Err(_), Fetch::FilePicture(id)) => (self.tell)(News::Image { blob: file_picture_key(&id), picture: None }),
                (Err(_), Fetch::FileStart { id, .. }) => (self.tell)(News::FileStart { id, bytes: None }),
            }
        }
    }

    /// Starts on a file to save, if there's somewhere to save it.
    fn start_save(&mut self, download: Box<Download>) {
        let (id, bytes) = (download.id, download.bytes);
        let Some(writer) = &self.writer else {
            return (self.tell)(News::DownloadFailed { id, problem: SaveProblem::NoFolder });
        };
        match self.client.begin("GET", &download.source, None, Expect::Body, &self.patience) {
            Ok(exchange) => {
                let _ = writer.send(Write::Begin(download));
                let mut lane = Lane::new();
                lane.start(exchange, &mut self.keys);
                self.saving.push(Saving { id, lane, piece: Vec::new(), filled: 0, waiting: 0, bytes, total: bytes, read: 0, written: 0, told: 0 });
            }
            Err(e) => (self.tell)(News::DownloadFailed { id, problem: download_problem(&e) }),
        }
    }

    fn pump_saves(&mut self) {
        while self.saving.len() < MOST_SAVING {
            let Some(download) = self.saves.pop_front() else { break };
            self.start_save(download);
        }
        let Some(writer) = self.writer.clone() else { return };
        let mut at = 0;
        while at < self.saving.len() {
            let saving = &mut self.saving[at];
            match saving.pump(&mut self.reactor, &writer) {
                None => at += 1,
                Some(Ok(())) => {
                    let _ = writer.send(Write::Finish(saving.id));
                    at += 1;
                }
                // The news of it comes once it's cleared away.
                Some(Err(e)) => {
                    let _ = writer.send(Write::Fail(saving.id, download_problem(&e)));
                    at += 1;
                    if e.unauthorized() {
                        (self.tell)(News::SignedOut);
                    }
                }
            }
        }
    }

    /// What the thread that writes files has done.
    fn wrote(&mut self, wrote: Wrote) {
        match wrote {
            Wrote::Piece { id, count } => {
                let Some(saving) = self.saving.iter_mut().find(|saving| saving.id == id) else { return };
                saving.waiting -= 1;
                saving.written += count;
                if saving.waiting <= RESUME_AT {
                    saving.lane.resume();
                }
                let total = saving.total;
                // About a hundred times, however large the file.
                if saving.written - saving.told >= total.map_or(SAVE_TOLD, |total| (total / 100).max(SAVE_TOLD)) {
                    saving.told = saving.written;
                    (self.tell)(News::Downloading { id, done: saving.written, total });
                }
            }
            Wrote::Ended { id, result } => {
                let Some(at) = self.saving.iter().position(|saving| saving.id == id) else { return };
                let mut saving = self.saving.remove(at);
                saving.lane.stop(&mut self.reactor);
                (self.tell)(match result {
                    Ok(()) => News::Downloaded(id),
                    Err(problem) => News::DownloadFailed { id, problem },
                });
            }
        }
    }

    fn cancel_save(&mut self, id: u64) {
        self.saves.retain(|download| download.id != id);
        if let Some(at) = self.saving.iter().position(|saving| saving.id == id) {
            let mut saving = self.saving.remove(at);
            saving.lane.stop(&mut self.reactor);
            if let Some(writer) = &self.writer {
                let _ = writer.send(Write::Abort(id));
            }
        }
    }

    /// Reads the next file and starts sending it. Its JSON is written by hand, so that it's only held once.
    fn start_upload(&mut self, owner: String, path: String, media_type: String) -> Result<(), String> {
        let files = self.files.as_mut().ok_or(String::new())?;
        let bytes = files.read(&path, MAX_ATTACHED_FILE as usize).map_err(|_| String::new())?;
        let data = base64(&bytes);
        drop(bytes);
        let mut body = String::with_capacity(data.len() + media_type.len() + 32);
        body.push_str(&json!({"mediaType": media_type}).to_string());
        body.pop();
        body.push_str(",\"data\":\"");
        body.push_str(&data);
        body.push_str("\"}");
        drop(data);
        let exchange = self.client.begin_text("POST", "/api/blobs", Some(&body), &[], Expect::Json, &self.patience).map_err(|e| e.to_string())?;
        self.uploading = Some(Upload { owner, path, total: body.len() as u64, told: 0 });
        self.upload.start(exchange, &mut self.keys);
        Ok(())
    }

    fn pump_uploads(&mut self) {
        loop {
            if self.upload.busy() {
                let ended = self.upload.poll(&mut self.reactor, &mut |_, _| {});
                let moved = self.upload.moved();
                if let Some(upload) = &mut self.uploading
                    && moved >= upload.told + UPLOAD_TOLD
                {
                    upload.told = moved;
                    (self.tell)(News::Uploading { owner: upload.owner.clone(), path: upload.path.clone(), sent: moved.min(upload.total), total: upload.total });
                }
                let Some(ended) = ended else { return };
                let Some(Upload { owner, path, .. }) = self.uploading.take() else { continue };
                let answer = ended.and_then(|reply| match reply {
                    Reply::Json(value) => BlobUpload::parse(&value).ok_or(Error::Protocol("not the answer asked for")),
                    _ => Err(Error::Protocol("not the answer asked for")),
                });
                match answer {
                    Ok(upload) => (self.tell)(News::Uploaded { owner, path, blob: upload.blob }),
                    Err(e) => {
                        let why = match &e {
                            Error::Status(_, words) if !words.is_empty() => words.clone(),
                            other => other.to_string(),
                        };
                        (self.tell)(News::UploadFailed { owner, path, why });
                        if e.unauthorized() {
                            (self.tell)(News::SignedOut);
                        }
                    }
                }
                continue;
            }
            let Some((owner, path, media_type)) = self.uploads.pop_front() else { return };
            if let Err(why) = self.start_upload(owner.clone(), path.clone(), media_type) {
                (self.tell)(News::UploadFailed { owner, path, why });
            }
        }
    }

    /// Looks at a file to attach. A picture's bytes go off to be decoded, so nothing else waits for that.
    fn attach(&mut self, owner: String, path: String) {
        let Some(files) = &mut self.files else {
            return (self.tell)(News::AttachFailed { owner, path, problem: FileProblem::Unreadable });
        };
        let name = name_of(&path);
        let size = match files.size(&path) {
            Ok(size) if size > MAX_ATTACHED_FILE => Err(FileProblem::TooLarge),
            other => other,
        };
        let read = size.and_then(|size| {
            let bytes = if may_be_picture(name) { files.read(&path, MAX_ATTACHED_FILE as usize)? } else { Vec::new() };
            Ok((size, bytes))
        });
        let (size, bytes) = match read {
            Ok(found) => found,
            Err(problem) => return (self.tell)(News::AttachFailed { owner, path, problem }),
        };
        let media_type = media_type(name, &bytes);
        if is_inline_image(media_type) && size > MAX_ATTACHED_IMAGE {
            return (self.tell)(News::AttachFailed { owner, path, problem: FileProblem::TooLarge });
        }
        let attached = Attached { owner, path, media_type: String::from(media_type), size, picture: None };
        if !image::readable(media_type) || self.decoder.send((Decode::File(attached.clone()), bytes)).is_err() {
            (self.tell)(News::Attached(attached));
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
            Ok(None) => {}
            Ok(next) => {
                self.job = next;
                self.step_at = Some(0);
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
            Request::Image(blob) => self.images.push(Fetch::Blob(blob)),
            Request::FilePicture(id) => self.images.push(Fetch::FilePicture(id)),
            Request::FileStart { id, limit } => self.images.push(Fetch::FileStart { id, limit }),
            Request::ForgetImages => self.images.retain(|fetch| !matches!(fetch, Fetch::Blob(_))),
            Request::Download(download) => self.saves.push_back(download),
            Request::CancelDownload(id) => self.cancel_save(id),
            Request::Reconnect => match &mut self.list {
                Some(follow) if !follow.lane.busy() => {
                    follow.at = 0;
                    follow.retry = RETRY_MIN;
                }
                Some(_) => {}
                None => self.follow_list(),
            },
            Request::ListFiles(folder) => {
                let entries = self.files.as_mut().and_then(|files| files.list(&folder)).unwrap_or_default();
                (self.tell)(News::FilesListed { folder, entries });
            }
            Request::Attach { owner, path } => self.attach(owner, path),
            Request::ReadText { owner, path } => {
                let read = self.files.as_mut().map(|files| files.read(&path, MAX_ATTACHED_FILE as usize));
                if let Some(Ok(mut bytes)) = read {
                    bytes.truncate(MAX_SHOWN_TEXT);
                    (self.tell)(News::TextRead { owner, path, text: String::from_utf8_lossy(&bytes).into_owned() });
                }
            }
            Request::Upload { owner, path, media_type } => self.uploads.push_back((owner, path, media_type)),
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
                    Inbox::Files(files) => self.files = Some(files),
                    Inbox::Writer(writer) => self.writer = Some(writer),
                    Inbox::Wrote(wrote) => self.wrote(wrote),
                    Inbox::Stop => return,
                }
            }
            for slot in [&mut self.list, &mut self.task] {
                Self::pump_stream(slot, &self.client, &self.patience, &*self.tell, &mut self.reactor, &mut self.keys);
            }
            self.pump_images();
            self.pump_uploads();
            self.pump_saves();
            self.pump_work();
            let streams = [&self.list, &self.task];
            let until = streams
                .iter()
                .filter_map(|slot| slot.as_ref())
                .map(|follow| if follow.lane.busy() { follow.lane.wake_at() } else { follow.at })
                .chain([self.image.wake_at(), self.upload.wake_at(), self.work.wake_at(), self.step_at.unwrap_or(u64::MAX)])
                .chain(self.saving.iter().map(|saving| saving.lane.wake_at()))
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
            self.upload.notice(&ready, at);
            for saving in &mut self.saving {
                saving.lane.notice(&ready, at);
            }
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
    /// Says the thread that writes files has finished, once it was started.
    written: Option<Receiver<()>>,
}
impl Net {
    pub fn start<C: Connector + Clone + Send + 'static>(client: Client<C>, tell: impl Fn(News) + Send + Sync + 'static) -> Self {
        Self::start_with(client, Patience::default(), tell)
    }
    pub fn start_with<C: Connector + Clone + Send + 'static>(client: Client<C>, patience: Patience, tell: impl Fn(News) + Send + Sync + 'static) -> Self {
        let tell: Arc<dyn Fn(News) + Send + Sync> = Arc::new(tell);
        let (reactor, ringer) = Reactor::new().expect("an event queue");
        let (inbox, messages) = channel::<Inbox>();
        let (decoder, wanted) = channel::<(Decode, Vec<u8>)>();
        let (shown, finished, bell) = (tell.clone(), inbox.clone(), ringer.clone());
        spawn(move || {
            while let Ok((what, bytes)) = wanted.recv() {
                let picture = image::decode(&bytes).map(Arc::new);
                drop(bytes);
                match what {
                    Decode::Blob(blob) => {
                        shown(News::Image { blob, picture });
                        let _ = finished.send(Inbox::Decoded);
                        bell.ring();
                    }
                    Decode::File(attached) => shown(News::Attached(Attached { picture, ..attached })),
                }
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
                files: None,
                uploads: VecDeque::new(),
                upload: Lane::new(),
                uploading: None,
                saving: Vec::new(),
                saves: VecDeque::new(),
                writer: None,
                list: None,
                task: None,
            }
            .run(messages)
        });
        Self { inbox, ringer, written: None }
    }
    /// Gives it the directory to save files in.
    pub fn set_save_disk(&mut self, disk: Box<dyn SaveDisk>) {
        let (writer, wanted) = channel();
        let (finished, written) = channel();
        let (inbox, ringer) = (self.inbox.clone(), self.ringer.clone());
        spawn(move || {
            write_files(disk, wanted, |wrote| {
                let _ = inbox.send(Inbox::Wrote(wrote));
                ringer.ring();
            });
            let _ = finished.send(());
        });
        let _ = self.inbox.send(Inbox::Writer(writer));
        self.ringer.ring();
        self.written = Some(written);
    }
    /// Gives it the directory to read files from, for attachments.
    pub fn set_files(&mut self, files: Box<dyn Files>) {
        let _ = self.inbox.send(Inbox::Files(files));
        self.ringer.ring();
    }
    pub fn request(&mut self, request: Request) {
        let _ = self.inbox.send(Inbox::Request(request));
        self.ringer.ring();
    }
}
impl Drop for Net {
    /// A file part saved goes with it, which takes a moment.
    fn drop(&mut self) {
        let _ = self.inbox.send(Inbox::Stop);
        self.ringer.ring();
        if let Some(written) = &self.written {
            wait_for(written, CLEARING);
        }
    }
}
