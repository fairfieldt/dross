//! The client's threads. One carries out requests in order; each event stream has its own, one for
//! the lists and one for the open task. News goes back through a callback, which wakes the window.
use alloc::{string::{String, ToString}, vec::Vec};
use crate::api::{InboxItem, Item, Machine, Page, Permission, Session, rows};
use crate::http::{Client, Error};
use crate::platform::{Receiver, Sender, channel, sleep, spawn};
use crate::image;
use oscar_ui::widgets::Picture;
use serde_json::{Value, json};
use alloc::sync::Arc;
use core::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use oscar_http::Connector;

/// How many transcript entries to read at a time. Tool output can be 64 KiB each.
pub const PAGE: usize = 60;
const KINDS: &str = "userMessage,agentMessage,notice,toolCall";
const RETRY_MIN: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    Refresh,
    Watch(Option<String>),
    Open(String),
    Older(String, i64),
    CatchUp(String, i64),
    Send { session: String, text: String, client_id: String },
    Interrupt { session: String, client_id: String },
    Permission { id: String, decision: &'static str, client_id: String },
    Reply { id: String, body: Value },
    Seen { id: String, revision: i64 },
    Reviewed { session: String, item: String },
    Folders(String),
    Start { machine: String, harness: String, folder: String, prompt: String, client_id: String },
    /// A picture, by its blob's id. The latest asked for comes first, as a task opens at its end.
    Image(String),
    /// Don't start on the pictures still waiting: their task has closed.
    ForgetImages,
}

#[derive(Clone, Debug, PartialEq)]
pub enum News {
    /// The stream connected, or fell behind: everything may be out of date.
    Stale,
    /// Something in a list changed.
    Changed,
    Lists { sessions: Vec<Session>, inbox: Vec<InboxItem>, permissions: Vec<Permission>, machines: Vec<Machine> },
    Session(Session),
    Item(String, Item),
    /// The open task's stream connected, or its history was replaced.
    TaskStale(String),
    TaskReset(String),
    Page { session: String, page: Page, older: bool },
    CaughtUp { session: String, page: Page, count: usize },
    Sent,
    SendFailed(String),
    Replied,
    Folders(String, Vec<String>),
    /// A picture's pixels, or `None` if they can't be had. Its name shows instead, so that isn't an
    /// error to report, whatever the reason: not even a refusal means the key is bad, since only
    /// some paths may be open to this client.
    Image { blob: String, picture: Option<Arc<Picture>> },
    Started(String),
    StartFailed(String),
    Failed(String),
    Offline(String),
    SignedOut,
}

/// A stream's thread stops within one keep-alive of this being set.
struct Stream(Arc<AtomicBool>);
impl Drop for Stream {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

fn follow<C>(client: Client<C>, path: String, tell: Arc<dyn Fn(News) + Send + Sync>, event: impl Fn(&str, &str) -> Option<News> + Send + 'static) -> Stream
where
    C: Connector + Clone + Send + 'static,
{
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = stop.clone();
    spawn(move || {
        let mut wait = RETRY_MIN;
        while !stopped.load(Ordering::Relaxed) {
            let result = client.events(&path, &stopped, |name, data| {
                wait = RETRY_MIN;
                if let Some(news) = event(name, data) {
                    tell(news);
                }
            });
            match result {
                Err(e) if e.unauthorized() => {
                    tell(News::SignedOut);
                    return;
                }
                Err(e) if !stopped.load(Ordering::Relaxed) => tell(News::Offline(e.to_string())),
                _ => {}
            }
            sleep(wait);
            wait = (wait * 2).min(RETRY_MAX);
        }
    });
    Stream(stop)
}

fn list_event(name: &str, data: &str) -> Option<News> {
    match name {
        "hello" | "resync" => Some(News::Stale),
        "session" => serde_json::from_str(data).ok().as_ref().and_then(Session::parse).map(News::Session),
        "inbox" | "permission" | "machine" => Some(News::Changed),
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
        _ => None,
    }
}

/// A character for a query string. Ids are `harness:id`, and a path may hold anything.
fn encoded(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~:".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn get<C: Connector + Clone>(client: &Client<C>, path: &str) -> Result<Value, Error> {
    let mut tries = 0;
    loop {
        match client.json("GET", path, None) {
            Err(Error::Status(502..=504, _)) if tries < 2 => {
                tries += 1;
                sleep(RETRY_MIN);
            }
            result => return result,
        }
    }
}

fn lists<C: Connector + Clone>(client: &Client<C>) -> Result<News, Error> {
    let sessions = get(client, "/api/sessions?archived=false&kind=tasks&limit=200")?;
    let inbox = get(client, "/api/inbox")?;
    let permissions = get(client, "/api/permissions")?;
    let machines = get(client, "/api/machines")?;
    Ok(News::Lists {
        sessions: rows(&sessions, "sessions").iter().filter_map(Session::parse).collect(),
        inbox: rows(&inbox, "items").iter().filter_map(InboxItem::parse).collect(),
        permissions: rows(&permissions, "permissions").iter().filter_map(Permission::parse).collect(),
        machines: rows(&machines, "machines").iter().filter_map(Machine::parse).collect(),
    })
}

fn items_path(session: &str, query: &str) -> String {
    format!("/api/sessions/{}/items?{query}&kinds={KINDS}", encoded(session))
}

fn carry_out<C: Connector + Clone>(client: &Client<C>, request: Request, tell: &(dyn Fn(News) + Send + Sync)) -> Result<(), Error> {
    match request {
        Request::Watch(_) | Request::Image(_) | Request::ForgetImages => {}
        Request::Refresh => tell(lists(client)?),
        Request::Open(session) => {
            let page = Page::parse(&get(client, &items_path(&session, &format!("tail={PAGE}")))?);
            tell(News::Page { session, page, older: false });
        }
        Request::Older(session, before) => {
            let path = items_path(&session, &format!("beforeOrd={before}&limit={PAGE}"));
            let page = Page::parse(&get(client, &path)?);
            tell(News::Page { session, page, older: true });
        }
        Request::CatchUp(session, after) => {
            let value = get(client, &items_path(&session, &format!("afterSeq={after}&limit={PAGE}")))?;
            let count = rows(&value, "items").len();
            tell(News::CaughtUp { session, page: Page::parse(&value), count });
        }
        Request::Send { session, text, client_id } => {
            let body = json!({"kind": "send", "payload": {"content": [{"type": "text", "text": text}], "delivery": "auto"}, "clientMessageId": client_id});
            match client.json("POST", &format!("/api/sessions/{}/commands", encoded(&session)), Some(&body)) {
                Ok(_) => tell(News::Sent),
                Err(e) if e.unauthorized() => return Err(e),
                Err(e) => tell(News::SendFailed(e.to_string())),
            }
        }
        Request::Interrupt { session, client_id } => {
            let body = json!({"kind": "interrupt", "payload": {}, "clientMessageId": client_id});
            client.json("POST", &format!("/api/sessions/{}/commands", encoded(&session)), Some(&body))?;
        }
        Request::Permission { id, decision, client_id } => {
            let body = json!({"decision": decision, "answers": {}, "clientMessageId": client_id});
            client.json("POST", &format!("/api/permissions/{}", encoded(&id)), Some(&body))?;
            tell(News::Changed);
        }
        Request::Reply { id, body } => {
            client.json("POST", &format!("/api/inbox/{}", encoded(&id)), Some(&body))?;
            tell(News::Replied);
            tell(News::Changed);
        }
        Request::Seen { id, revision } => {
            let body = json!({"ids": [id], "expectedRevision": revision});
            client.json("POST", "/api/inbox/seen", Some(&body))?;
        }
        Request::Reviewed { session, item } => {
            // A task that started working again has nothing to review.
            match client.json("POST", &format!("/api/sessions/{}/reviewed", encoded(&session)), Some(&json!({"itemId": item}))) {
                Err(Error::Status(409, _)) => {}
                result => {
                    result?;
                }
            }
        }
        Request::Folders(machine) => {
            let value = get(client, &format!("/api/machines/{}/folders", encoded(&machine)))?;
            let folders = rows(&value, "folders")
                .iter()
                .filter_map(|f| f.as_str().map(str::to_string).or_else(|| f.get("path")?.as_str().map(str::to_string)))
                .collect();
            tell(News::Folders(machine, folders));
        }
        Request::Start { machine, harness, folder, prompt, client_id } => {
            let body = json!({"machineId": machine, "harness": harness, "cwd": folder, "prompt": prompt, "model": null, "effort": null, "clientMessageId": client_id});
            match client.json("POST", "/api/sessions", Some(&body)).and_then(|command| start_result(client, &command)) {
                Ok(session) => tell(News::Started(session)),
                Err(e) if e.unauthorized() => return Err(e),
                Err(e) => tell(News::StartFailed(e.to_string())),
            }
        }
    }
    Ok(())
}

/// A new task exists once its machine has taken the command.
fn start_result<C: Connector + Clone>(client: &Client<C>, command: &Value) -> Result<String, Error> {
    let id = |value: &Value| value.get("sessionId").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
    if let Some(session) = id(command) {
        return Ok(session);
    }
    let name = command.get("id").and_then(Value::as_str).ok_or(Error::Protocol("no command id"))?;
    for _ in 0..60 {
        sleep(Duration::from_millis(500));
        let state = get(client, &format!("/api/commands/{}", encoded(name)))?;
        if let Some(session) = id(&state) {
            return Ok(session);
        }
        if let Some("failed" | "expired" | "canceled") = state.get("state").and_then(Value::as_str) {
            let why = state.get("error").and_then(Value::as_str).unwrap_or("").to_string();
            return Err(Error::Status(422, why));
        }
    }
    Err(Error::Protocol("the machine didn't start the task"))
}

/// One picture at a time on a thread of its own, so a slow one holds up nothing and only one is ever
/// being decoded. The newest asked for goes first.
fn image_worker<C: Connector + Clone>(client: Client<C>, requests: Receiver<Request>, tell: Arc<dyn Fn(News) + Send + Sync>) {
    let mut waiting: Vec<String> = Vec::new();
    loop {
        if waiting.is_empty() {
            match requests.recv() {
                Ok(Request::Image(blob)) => waiting.push(blob),
                Ok(_) => {}
                Err(_) => return,
            }
        }
        for request in requests.try_iter() {
            match request {
                Request::Image(blob) => waiting.push(blob),
                _ => waiting.clear(),
            }
        }
        let Some(blob) = waiting.pop() else { continue };
        let bytes = client.bytes(&image_path(&blob), image::MAX_FILE).ok();
        let picture = bytes.and_then(|b| image::decode(&b)).map(Arc::new);
        tell(News::Image { blob, picture });
    }
}

/// Where a picture is. The server's `GET /api/blobs/{sha256}`.
pub fn image_path(blob: &str) -> String {
    format!("/api/blobs/{}", encoded(blob))
}

/// The running threads.
pub struct Net<C> {
    work: Sender<Request>,
    images: Sender<Request>,
    client: Client<C>,
    tell: Arc<dyn Fn(News) + Send + Sync>,
    _list: Stream,
    task: Option<Stream>,
}
impl<C: Connector + Clone + Send + 'static> Net<C> {
    pub fn start(client: Client<C>, tell: impl Fn(News) + Send + Sync + 'static) -> Self {
        let tell: Arc<dyn Fn(News) + Send + Sync> = Arc::new(tell);
        let (work, requests) = channel::<Request>();
        let (worker, told) = (client.clone(), tell.clone());
        spawn(move || {
            while let Ok(request) = requests.recv() {
                match carry_out(&worker, request, &*told) {
                    Err(e) if e.unauthorized() => told(News::SignedOut),
                    Err(Error::Status(code, words)) => told(News::Failed(format!("{code} {words}"))),
                    Err(e) => told(News::Failed(e.to_string())),
                    Ok(()) => {}
                }
            }
        });
        let (images, wanted) = channel::<Request>();
        let (loader, shown) = (client.clone(), tell.clone());
        spawn(move || image_worker(loader, wanted, shown));
        let list = follow(client.clone(), String::from("/api/events?list=1"), tell.clone(), list_event);
        Self { work, images, client, tell, _list: list, task: None }
    }
    pub fn request(&mut self, request: Request) {
        if let Request::Watch(session) = &request {
            self.task = session.clone().map(|session| {
                let path = format!("/api/events?sessions={}", encoded(&session));
                follow(self.client.clone(), path, self.tell.clone(), move |name, data| task_event(&session, name, data))
            });
            return;
        }
        if matches!(request, Request::Image(_) | Request::ForgetImages) {
            let _ = self.images.send(request);
            return;
        }
        let _ = self.work.send(request);
    }
}
