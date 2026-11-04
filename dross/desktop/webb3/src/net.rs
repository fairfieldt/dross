//! The client's threads. One carries out requests in order; each event stream has its own, one for
//! the lists and one for the open task. News goes back through a callback, which wakes the window.
use crate::api::{InboxItem, Item, Machine, Page, Permission, Session, rows};
use crate::http::{Client, Error};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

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

fn follow(client: Client, path: String, tell: Arc<dyn Fn(News) + Send + Sync>, event: impl Fn(&str, &str) -> Option<News> + Send + 'static) -> Stream {
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = stop.clone();
    thread::spawn(move || {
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
            thread::sleep(wait);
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

fn get(client: &Client, path: &str) -> Result<Value, Error> {
    let mut tries = 0;
    loop {
        match client.json("GET", path, None) {
            Err(Error::Status(502..=504, _)) if tries < 2 => {
                tries += 1;
                thread::sleep(RETRY_MIN);
            }
            result => return result,
        }
    }
}

fn lists(client: &Client) -> Result<News, Error> {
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

fn carry_out(client: &Client, request: Request, tell: &(dyn Fn(News) + Send + Sync)) -> Result<(), Error> {
    match request {
        Request::Watch(_) => {}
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
fn start_result(client: &Client, command: &Value) -> Result<String, Error> {
    let id = |value: &Value| value.get("sessionId").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
    if let Some(session) = id(command) {
        return Ok(session);
    }
    let name = command.get("id").and_then(Value::as_str).ok_or(Error::Protocol("no command id"))?;
    for _ in 0..60 {
        thread::sleep(Duration::from_millis(500));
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

/// The running threads.
pub struct Net {
    work: mpsc::Sender<Request>,
    client: Client,
    tell: Arc<dyn Fn(News) + Send + Sync>,
    _list: Stream,
    task: Option<Stream>,
}
impl Net {
    pub fn start(client: Client, tell: impl Fn(News) + Send + Sync + 'static) -> Self {
        let tell: Arc<dyn Fn(News) + Send + Sync> = Arc::new(tell);
        let (work, requests) = mpsc::channel::<Request>();
        let (worker, told) = (client.clone(), tell.clone());
        thread::spawn(move || {
            for request in requests {
                match carry_out(&worker, request, &*told) {
                    Err(e) if e.unauthorized() => told(News::SignedOut),
                    Err(Error::Status(code, words)) => told(News::Failed(format!("{code} {words}"))),
                    Err(e) => told(News::Failed(e.to_string())),
                    Ok(()) => {}
                }
            }
        });
        let list = follow(client.clone(), String::from("/api/events?list=1"), tell.clone(), list_event);
        Self { work, client, tell, _list: list, task: None }
    }
    pub fn request(&mut self, request: Request) {
        if let Request::Watch(session) = &request {
            self.task = session.clone().map(|session| {
                let path = format!("/api/events?sessions={}", encoded(&session));
                follow(self.client.clone(), path, self.tell.clone(), move |name, data| task_event(&session, name, data))
            });
            return;
        }
        let _ = self.work.send(request);
    }
}
