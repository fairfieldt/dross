//! Each thing the window can ask the server, and what it hears back. `Api` says what's wanted and `Api::step` makes the
//! request; `Api::answer` reads the reply. `net` carries them out in order on its one queue: send one with
//! `Request::Api`, and its answer comes as `News::Answer`, or `News::ApiFailed` with the same `Api`.
//! Routes are `crates/server/src/main.rs`'s; see PARITY.md section 6.
use alloc::{boxed::Box, collections::BTreeMap, string::{String, ToString}, vec::Vec};
use crate::api::{
    AuthKeys, BlobUpload, BoardPost, CallSettings, Command, DeviceList, InboxItem, InboxPage, MachineRequest, McpInfo, Note, Page, Permission,
    PresenceTiming, ProposalRun, SearchHit, Session, SharedFile, SharedFileList, TaskDirs, TodoItem, TodoList, WebbDisplay, WebbStatus, WebbUnread, NotifySettings,
    ProposalStart, commands, posts, rows,
};
use crate::rules::{Mode, TaskFilter};
use serde_json::{Map, Value, json};

/// How many tasks a list asks for. Fewer than this means there are no more.
pub const LIST_LIMIT: usize = 200;

/// A character for a query string or a path. Ids are `harness:id`, and a path may hold anything.
pub(crate) fn encoded(text: &str) -> String {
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

pub(crate) fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for group in bytes.chunks(3) {
        let bits = group.iter().fold(0u32, |bits, byte| bits << 8 | *byte as u32) << (8 * (3 - group.len()));
        for at in 0..4 {
            if at <= group.len() {
                out.push(ALPHABET[(bits >> (18 - 6 * at) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// One request of the server.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub method: &'static str,
    pub path: String,
    pub body: Option<Value>,
    /// Besides the key and the kind of answer wanted.
    pub headers: Vec<(&'static str, String)>,
}
pub(crate) fn get(path: String) -> Step {
    Step { method: "GET", path, body: None, headers: Vec::new() }
}
pub(crate) fn post(path: String, body: Value) -> Step {
    Step { method: "POST", path, body: Some(body), headers: Vec::new() }
}
fn delete(path: String) -> Step {
    Step { method: "DELETE", path, body: None, headers: Vec::new() }
}

/// Adds a query's parts that have a value.
fn query(path: &str, parts: &[(&str, Option<&str>)]) -> String {
    let mut out = String::from(path);
    let mut separator = '?';
    for (key, value) in parts {
        if let Some(value) = value.filter(|v| !v.is_empty()) {
            out.push(separator);
            out.push_str(key);
            out.push('=');
            out.push_str(&encoded(value));
            separator = '&';
        }
    }
    out
}

/// The list of tasks for a filter, narrowed on the server as far as it can. `rules::matches` does the rest, for what
/// the live stream adds.
pub fn sessions_path(filter: &TaskFilter) -> String {
    let (archived, kind) = match filter.mode {
        Mode::Tasks => ("false", Some("tasks")),
        Mode::Agents => ("false", Some("agents")),
        // Both kinds, as on the web.
        Mode::Archived => ("true", None),
    };
    let limit = LIST_LIMIT.to_string();
    query("/api/sessions", &[
        ("archived", Some(archived)),
        ("kind", kind),
        ("limit", Some(&limit)),
        ("machine", Some(&filter.machine)),
        ("harness", Some(&filter.harness)),
        ("q", Some(filter.query.trim())),
    ])
}

/// What comes after what a list has, the oldest of which came in this order.
fn sessions_before_path(filter: &TaskFilter, before: i64) -> String {
    format!("{}&before={before}", sessions_path(filter))
}

/// What a message or a new task is made of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutPart {
    Text(String),
    Image { blob: String, media_type: String, name: Option<String> },
    File { blob: String, media_type: String, name: Option<String> },
}
impl OutPart {
    fn json(&self) -> Value {
        let attachment = |kind: &str, blob: &str, media_type: &str, name: &Option<String>| {
            let mut part = json!({"type": kind, "blob": blob, "mediaType": media_type});
            if let Some(name) = name {
                part["name"] = json!(name);
            }
            part
        };
        match self {
            OutPart::Text(text) => json!({"type": "text", "text": text}),
            OutPart::Image { blob, media_type, name } => attachment("image", blob, media_type, name),
            OutPart::File { blob, media_type, name } => attachment("file", blob, media_type, name),
        }
    }
}

/// A folded paste in a message. `start` and `end` are UTF-16 units in the expanded message, and `end` is past it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paste {
    pub start: u64,
    pub end: u64,
    pub line_breaks: u64,
    pub name: String,
}

/// A task's settings, each left as it is unless given. A `configure` needs at least one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskOptions {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permission_mode: Option<String>,
    pub fast_mode: Option<bool>,
}
impl TaskOptions {
    fn add_to(&self, object: &mut Value) {
        for (key, value) in [("model", &self.model), ("effort", &self.effort), ("permissionMode", &self.permission_mode)] {
            if let Some(value) = value {
                object[key] = json!(value);
            }
        }
        if let Some(fast) = self.fast_mode {
            object["fastMode"] = json!(fast);
        }
    }
}

/// `POST /api/sessions`, in full. With `vm`, `machine` and `folder` are ignored.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NewSession {
    pub machine: String,
    pub harness: String,
    pub folder: String,
    pub prompt: String,
    pub content: Vec<OutPart>,
    pub pastes: Vec<Paste>,
    pub options: TaskOptions,
    pub vm: Option<NewVm>,
    pub client_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewVm {
    pub host: String,
    pub git: String,
    pub terminate: bool,
}

fn pastes_json(pastes: &[Paste]) -> Value {
    Value::Array(pastes.iter().map(|p| json!({"start": p.start, "end": p.end, "lineBreaks": p.line_breaks, "name": p.name})).collect())
}

/// `POST /api/sessions/{id}/commands {kind: "send"}`, with what the message box can add to the text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Message {
    pub content: Vec<OutPart>,
    pub pastes: Vec<Paste>,
    pub options: TaskOptions,
}

impl Message {
    /// What `Request::SendMessage` and `Api::SendMessage` send.
    pub fn payload(&self) -> Value {
        let parts: Vec<Value> = self.content.iter().map(OutPart::json).collect();
        let mut payload = json!({"content": parts, "delivery": "auto"});
        if !self.pastes.is_empty() {
            payload["pastes"] = pastes_json(&self.pastes);
        }
        self.options.add_to(&mut payload);
        payload
    }
}

/// Where a To-do's next step goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunTarget {
    Task(String),
    Start(Box<ProposalStart>),
}

/// The options of `GET /api/sessions/{id}/items`, past the plain ones `net` has for the open task.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ItemsQuery {
    pub tail: Option<i64>,
    pub limit: Option<i64>,
    pub after_seq: Option<i64>,
    pub before_ord: Option<i64>,
    pub after_ord: Option<i64>,
    /// A link's item: the page reaches back to it.
    pub item: Option<String>,
    /// Past what's hidden.
    pub history: bool,
    /// Comma-separated. Empty leaves it to `net::KINDS`.
    pub kinds: String,
}

/// What can be asked of the server.
#[derive(Clone, Debug, PartialEq)]
pub enum Api {
    /// Whether the key still works.
    Auth,

    // Tasks.
    Sessions(TaskFilter),
    /// More of a list: what comes after the task with this order.
    SessionsBefore { filter: TaskFilter, before: i64 },
    /// The tasks under one: `GET /api/sessions?parent=`.
    Children(String),
    Session(String),
    Archive { session: String, archived: bool },
    Commands(String),
    Command(String),
    SendMessage { session: String, message: Box<Message>, client_id: String },
    Configure { session: String, options: TaskOptions, client_id: String },
    /// `message` is the send's client id.
    Unsend { session: String, message: String, client_id: String },
    /// Interrupts to deliver that send now.
    SendNow { session: String, message: String, client_id: String },
    StartSession(Box<NewSession>),
    /// Finds out what happened to a start. It never starts anything.
    StartRequest(String),
    RetryClaudeAuth { command: String, use_saved_login: bool, client_id: String },
    Items { session: String, query: ItemsQuery },
    Search(String),

    // The Inbox.
    /// What's open, which with `Permissions` is all the Inbox needs when something in it changes.
    Inbox,
    Permissions,
    InboxOf(String),
    InboxItem(String),
    /// A page of closed items, from the cursor of the one before.
    ClosedInbox { before: Option<String>, limit: u32 },
    /// Items on screen. For reading one, with its revision, see `Request::Seen`.
    MarkSeen(Vec<String>),
    /// Answers an item from wherever it shows, without closing what the Inbox has open. `body` is as for `Request::Reply`.
    AnswerInbox { id: String, body: Value },
    RunProposal { item: String, prompt: String, client_id: String },

    // To-dos.
    Todos { status: String },
    Todo(String),
    NewTodo { title: String, next_step: String },
    /// `change` is what's changing, such as `{"status": "done"}`.
    UpdateTodo { id: String, change: Value },
    RunTodo { id: String, prompt: String, client_id: String, target: RunTarget },

    // Machines.
    MachineVisibility { machine: String, default_hidden: bool },
    MachineColor { machine: String, color: String },
    /// Empty clears it.
    MachineDisplayName { machine: String, name: String },
    MachineRequests,
    MachineRequest(String),
    DecideMachine { code: String, add: bool },
    Dirs { machine: String, path: String },
    VmHosts,

    // Webb.
    Webb,
    StartWebb,
    WebbUnread,
    /// Reads up to exactly the `up_to` the server gave.
    WebbRead { session: String, up_to: i64 },
    Notes,
    Note(String),
    /// Version 0 makes a new one.
    WriteNote { path: String, content: String, version: i64 },

    // Files.
    Files { query: String, kind: String, before: Option<String>, limit: Option<u32> },
    File(String),
    /// At most 35 MiB of bytes to the server, which is sent base64.
    Upload { media_type: String, bytes: Vec<u8> },

    // Settings.
    Notify,
    /// Only the fields that change.
    SetNotify(Value),
    WebbDisplay,
    SetWebbDisplay(Value),
    Calls,
    SetCalls(Value),
    AuthKeys,
    SaveAuthKey { provider: String, owner: String, credential: String },
    RemoveAuthKey { provider: String, owner: String },
    Devices,
    RemoveDevice(String),
    TestPush,
    Mcp,
    NewMcpToken { name: String, read_only: bool },
    RevokeMcpGrant(String),
    /// `items` are what's truly on screen, at most 50, as `inbox:ID` or `perm:ID`.
    Presence { conn: String, state: String, items: Vec<String>, idle: Option<u32>, locked: Option<bool> },

    // The board.
    Board(String),
    BoardThread(String),
    PostBoard { to: Vec<String>, subject: String, body: String, reply_to: Option<String> },
}

/// What the server said to an `Api`.
#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    Sessions(Vec<Session>),
    MoreSessions(Vec<Session>),
    Children { parent: String, sessions: Vec<Session> },
    Session(Session),
    Commands { session: String, commands: Vec<Command> },
    Command(Command),
    Items { session: String, page: Page },
    Search { query: String, hits: Vec<SearchHit> },
    Inbox(Vec<InboxItem>),
    Permissions(Vec<Permission>),
    InboxOf { session: String, items: Vec<InboxItem> },
    InboxItem(InboxItem),
    /// `first` if it's the newest page, so it replaces what's held, rather than going after it.
    ClosedInbox { page: InboxPage, first: bool },
    Run { id: String, run: Option<ProposalRun> },
    Todos(TodoList),
    Todo(TodoItem),
    MachineRequests(Vec<MachineRequest>),
    MachineRequest(MachineRequest),
    Dirs { machine: String, dirs: TaskDirs },
    VmHosts(Vec<String>),
    Webb(WebbStatus),
    /// `None` means Webb has no session.
    WebbUnread(Option<WebbUnread>),
    Notes(Vec<Note>),
    Note(Note),
    /// There's no note at this path, or no longer.
    NoteGone(String),
    /// `Api::WriteNote` took, and this is what it made.
    NoteSaved(Note),
    Files { list: SharedFileList, first: bool },
    File(SharedFile),
    Blob(BlobUpload),
    Notify(NotifySettings),
    WebbDisplay(WebbDisplay),
    Calls(CallSettings),
    AuthKeys(AuthKeys),
    Devices(DeviceList),
    /// How many devices a test reached.
    PushSent(i64),
    Mcp(McpInfo),
    /// A new token, which is shown once.
    McpToken { id: String, token: String },
    Presence(PresenceTiming),
    Board(Vec<BoardPost>),
    BoardThread { id: String, posts: Vec<BoardPost> },
    /// It's done, and nothing else was said worth keeping.
    Done(Api),
}

fn sessions_of(value: &Value) -> Vec<Session> {
    rows(value, "sessions").iter().filter_map(Session::parse).collect()
}

impl Api {
    /// The request that does this.
    pub fn step(&self) -> Step {
        let session_path = |id: &str, rest: &str| format!("/api/sessions/{}{rest}", encoded(id));
        let command = |id: &str, kind: &str, payload: Value, client_id: &str| {
            post(session_path(id, "/commands"), json!({"kind": kind, "payload": payload, "clientMessageId": client_id}))
        };
        match self {
            Api::Auth => get("/api/auth".to_string()),
            Api::Sessions(filter) => get(sessions_path(filter)),
            Api::SessionsBefore { filter, before } => get(sessions_before_path(filter, *before)),
            Api::Children(parent) => get(format!("/api/sessions?parent={}&limit={LIST_LIMIT}", encoded(parent))),
            Api::Session(id) => get(session_path(id, "")),
            Api::Archive { session, archived } => post(session_path(session, "/archive"), json!({"archived": archived})),
            Api::Commands(session) => get(session_path(session, "/commands")),
            Api::Command(id) => get(format!("/api/commands/{}", encoded(id))),
            Api::SendMessage { session, message, client_id } => command(session, "send", message.payload(), client_id),
            Api::Configure { session, options, client_id } => {
                let mut payload = json!({});
                options.add_to(&mut payload);
                command(session, "configure", payload, client_id)
            }
            Api::Unsend { session, message, client_id } => command(session, "unsend", json!({"messageId": message}), client_id),
            Api::SendNow { session, message, client_id } => command(session, "interrupt", json!({"sendNow": message}), client_id),
            Api::StartSession(new) => post(String::from("/api/sessions"), new_session_json(new)),
            Api::StartRequest(client_id) => get(format!("/api/start-requests/{}", encoded(client_id))),
            Api::RetryClaudeAuth { command, use_saved_login, client_id } => post(
                format!("/api/commands/{}/retry-claude-auth", encoded(command)),
                json!({"useSavedLogin": use_saved_login, "clientMessageId": client_id}),
            ),
            Api::Items { session, query: q } => {
                let number = |key: &'static str, value: Option<i64>| value.map(|v| format!("{key}={v}"));
                let parts: Vec<String> = [
                    number("tail", q.tail),
                    number("limit", q.limit),
                    number("afterSeq", q.after_seq),
                    number("beforeOrd", q.before_ord),
                    number("afterOrd", q.after_ord),
                    q.item.as_ref().map(|item| format!("item={}", encoded(item))),
                    q.history.then(|| String::from("history=true")),
                    Some(format!("kinds={}", if q.kinds.is_empty() { crate::net::KINDS } else { &q.kinds })),
                ]
                .into_iter()
                .flatten()
                .collect();
                get(session_path(session, &format!("/items?{}", parts.join("&"))))
            }
            Api::Search(q) => get(query("/api/search", &[("q", Some(q))])),
            Api::Inbox => get(String::from("/api/inbox")),
            Api::Permissions => get(String::from("/api/permissions")),
            Api::InboxOf(session) => get(query("/api/inbox", &[("session", Some(session))])),
            Api::AnswerInbox { id, body } => post(format!("/api/inbox/{}", encoded(id)), body.clone()),
            Api::InboxItem(id) => get(format!("/api/inbox/{}", encoded(id))),
            Api::ClosedInbox { before, limit } => {
                let limit = limit.to_string();
                get(query("/api/inbox", &[("state", Some("closed")), ("limit", Some(&limit)), ("before", before.as_deref())]))
            }
            Api::MarkSeen(ids) => post(String::from("/api/inbox/seen"), json!({"ids": ids})),
            Api::RunProposal { item, prompt, client_id } => {
                post(format!("/api/inbox/{}/run", encoded(item)), json!({"prompt": prompt, "clientMessageId": client_id}))
            }
            Api::Todos { status } => get(query("/api/actions", &[("status", Some(status))])),
            Api::Todo(id) => get(format!("/api/actions/{}", encoded(id))),
            Api::NewTodo { title, next_step } => post(String::from("/api/actions"), json!({"title": title, "nextStep": next_step})),
            Api::UpdateTodo { id, change } => post(format!("/api/actions/{}", encoded(id)), change.clone()),
            Api::RunTodo { id, prompt, client_id, target } => {
                let mut body = json!({"prompt": prompt, "clientMessageId": client_id});
                match target {
                    RunTarget::Task(task) => body["task"] = json!(task),
                    RunTarget::Start(start) => {
                        let mut value = json!({"machineId": start.machine_id, "harness": start.harness, "cwd": start.cwd});
                        TaskOptions {
                            model: start.model.clone(),
                            effort: start.effort.clone(),
                            permission_mode: start.permission_mode.clone(),
                            fast_mode: start.fast_mode,
                        }
                        .add_to(&mut value);
                        body["start"] = value;
                    }
                }
                post(format!("/api/actions/{}/run", encoded(id)), body)
            }
            Api::MachineVisibility { machine, default_hidden } => {
                post(format!("/api/machines/{}/visibility", encoded(machine)), json!({"defaultHidden": default_hidden}))
            }
            Api::MachineColor { machine, color } => post(format!("/api/machines/{}/color", encoded(machine)), json!({"color": color})),
            Api::MachineDisplayName { machine, name } => {
                post(format!("/api/machines/{}/display-name", encoded(machine)), json!({"displayName": name}))
            }
            Api::MachineRequests => get(String::from("/api/machines/requests")),
            Api::MachineRequest(code) => get(format!("/api/machines/requests/{}", encoded(code))),
            Api::DecideMachine { code, add } => post(format!("/api/machines/requests/{}", encoded(code)), json!({"add": add})),
            Api::Dirs { machine, path } => get(format!("/api/machines/{}/dirs?path={}", encoded(machine), encoded(path))),
            Api::VmHosts => get(String::from("/api/vm-hosts")),
            Api::Webb => get(String::from("/api/webb")),
            Api::StartWebb => post(String::from("/api/webb/start"), json!({})),
            Api::WebbUnread => get(String::from("/api/webb/unread")),
            Api::WebbRead { session, up_to } => post(String::from("/api/webb/read"), json!({"session": session, "upTo": up_to})),
            Api::Notes => get(String::from("/api/notes")),
            Api::Note(path) => get(query("/api/notes", &[("path", Some(path))])),
            Api::WriteNote { path, content, version } => {
                post(String::from("/api/notes"), json!({"path": path, "content": content, "version": version}))
            }
            Api::Files { query: q, kind, before, limit } => {
                let limit = limit.map(|l| l.to_string());
                get(query("/api/files", &[("q", Some(q.trim())), ("kind", Some(kind)), ("before", before.as_deref()), ("limit", limit.as_deref())]))
            }
            Api::File(id) => get(format!("/api/files/{}", encoded(id))),
            Api::Upload { media_type, bytes } => post(String::from("/api/blobs"), json!({"mediaType": media_type, "data": base64(bytes)})),
            Api::Notify => get(String::from("/api/settings/notify")),
            Api::SetNotify(change) => post(String::from("/api/settings/notify"), change.clone()),
            Api::WebbDisplay => get(String::from("/api/settings/webb")),
            Api::SetWebbDisplay(change) => post(String::from("/api/settings/webb"), change.clone()),
            Api::Calls => get(String::from("/api/settings/calls")),
            Api::SetCalls(change) => post(String::from("/api/settings/calls"), change.clone()),
            Api::AuthKeys => Step { headers: vec![("Cache-Control", String::from("no-store"))], ..get(String::from("/api/settings/auth-keys")) },
            Api::SaveAuthKey { provider, owner, credential } => Step {
                headers: vec![("Cache-Control", String::from("no-store")), ("X-Webb3-Auth-Owner", owner.clone())],
                ..post(format!("/api/settings/auth-keys/{}", encoded(provider)), json!({"credential": credential}))
            },
            Api::RemoveAuthKey { provider, owner } => Step {
                headers: vec![("Cache-Control", String::from("no-store")), ("X-Webb3-Auth-Owner", owner.clone())],
                ..delete(format!("/api/settings/auth-keys/{}", encoded(provider)))
            },
            Api::Devices => get(String::from("/api/devices")),
            Api::RemoveDevice(id) => delete(format!("/api/devices/{}", encoded(id))),
            Api::TestPush => post(String::from("/api/devices/test"), json!({})),
            Api::Mcp => get(String::from("/api/mcp")),
            Api::NewMcpToken { name, read_only } => post(String::from("/api/mcp/tokens"), json!({"name": name, "readOnly": read_only})),
            Api::RevokeMcpGrant(id) => post(format!("/api/mcp/grants/{}/revoke", encoded(id)), json!({})),
            Api::Presence { conn, state, items, idle, locked } => {
                let mut body = json!({"conn": conn, "state": state, "items": items});
                if let Some(idle) = idle {
                    body["idle"] = json!(idle);
                }
                if let Some(locked) = locked {
                    body["locked"] = json!(locked);
                }
                Step { method: "PUT", path: String::from("/api/presence"), body: Some(body), headers: Vec::new() }
            }
            Api::Board(q) => get(query("/api/board", &[("q", Some(q.trim()))])),
            Api::BoardThread(id) => get(format!("/api/board/{}", encoded(id))),
            Api::PostBoard { to, subject, body, reply_to } => {
                let mut value = json!({"to": to, "subject": subject, "body": body});
                if let Some(reply_to) = reply_to {
                    value["inReplyTo"] = json!(reply_to);
                }
                post(String::from("/api/board"), value)
            }
        }
    }

    /// Reads the reply. `None` if it isn't what this asks for.
    pub fn answer(&self, value: &Value) -> Option<Answer> {
        Some(match self {
            Api::Sessions(_) => Answer::Sessions(sessions_of(value)),
            Api::SessionsBefore { .. } => Answer::MoreSessions(sessions_of(value)),
            Api::Children(parent) => Answer::Children { parent: parent.clone(), sessions: sessions_of(value) },
            Api::Session(_) | Api::Archive { .. } => Answer::Session(Session::parse(value)?),
            Api::Commands(session) => Answer::Commands { session: session.clone(), commands: commands(value) },
            Api::Command(_)
            | Api::SendMessage { .. }
            | Api::Configure { .. }
            | Api::Unsend { .. }
            | Api::SendNow { .. }
            | Api::StartSession(_)
            | Api::StartRequest(_)
            | Api::RetryClaudeAuth { .. } => Answer::Command(Command::parse(value)?),
            Api::Items { session, .. } => Answer::Items { session: session.clone(), page: Page::parse(value) },
            Api::Search(query) => Answer::Search {
                query: query.clone(),
                hits: rows(value, "hits").iter().filter_map(SearchHit::parse).collect(),
            },
            Api::Inbox => Answer::Inbox(rows(value, "items").iter().filter_map(InboxItem::parse).collect()),
            Api::Permissions => Answer::Permissions(rows(value, "permissions").iter().filter_map(Permission::parse).collect()),
            Api::InboxOf(session) => Answer::InboxOf {
                session: session.clone(),
                items: rows(value, "items").iter().filter_map(InboxItem::parse).collect(),
            },
            Api::InboxItem(_) => Answer::InboxItem(InboxItem::parse(value)?),
            Api::AnswerInbox { .. } => Answer::Done(self.forgetful()),
            Api::ClosedInbox { before, .. } => Answer::ClosedInbox { page: InboxPage::parse(value), first: before.is_none() },
            Api::RunProposal { item, .. } => Answer::Run { id: item.clone(), run: value.get("run").and_then(ProposalRun::parse) },
            Api::RunTodo { id, .. } => Answer::Run { id: id.clone(), run: value.get("run").and_then(ProposalRun::parse) },
            Api::Todos { .. } => Answer::Todos(TodoList::parse(value)),
            Api::Todo(_) | Api::NewTodo { .. } | Api::UpdateTodo { .. } => Answer::Todo(TodoItem::parse(value)?),
            Api::MachineRequests => Answer::MachineRequests(rows(value, "requests").iter().filter_map(MachineRequest::parse).collect()),
            Api::MachineRequest(_) => Answer::MachineRequest(MachineRequest::parse(value)?),
            Api::Dirs { machine, .. } => Answer::Dirs { machine: machine.clone(), dirs: TaskDirs::parse(value) },
            Api::VmHosts => Answer::VmHosts(rows(value, "hosts").iter().filter_map(Value::as_str).map(str::to_string).collect()),
            Api::Webb => Answer::Webb(WebbStatus::parse(value)),
            Api::WebbUnread | Api::WebbRead { .. } => Answer::WebbUnread(WebbUnread::parse(value)),
            Api::Notes => Answer::Notes(rows(value, "notes").iter().filter_map(Note::parse).collect()),
            // The server answers null for one that isn't there.
            Api::Note(path) if value.get("note")?.is_null() => Answer::NoteGone(path.clone()),
            Api::Note(_) => Answer::Note(Note::parse(value.get("note")?)?),
            Api::WriteNote { .. } => Answer::NoteSaved(Note::parse(value.get("note")?)?),
            Api::Files { before, .. } => Answer::Files { list: SharedFileList::parse(value), first: before.is_none() },
            Api::File(_) => Answer::File(SharedFile::parse(value)?),
            Api::Upload { .. } => Answer::Blob(BlobUpload::parse(value)?),
            Api::Notify | Api::SetNotify(_) => Answer::Notify(NotifySettings::parse(value)),
            Api::WebbDisplay | Api::SetWebbDisplay(_) => Answer::WebbDisplay(WebbDisplay::parse(value)),
            Api::Calls | Api::SetCalls(_) => Answer::Calls(CallSettings::parse(value)),
            Api::AuthKeys | Api::SaveAuthKey { .. } | Api::RemoveAuthKey { .. } => Answer::AuthKeys(AuthKeys::parse(value)?),
            Api::Devices => Answer::Devices(DeviceList::parse(value)),
            Api::TestPush => Answer::PushSent(value.get("sent")?.as_i64()?),
            Api::Mcp => Answer::Mcp(McpInfo::parse(value)),
            Api::NewMcpToken { .. } => Answer::McpToken { id: value.get("id")?.as_str()?.to_string(), token: value.get("token")?.as_str()?.to_string() },
            Api::Presence { .. } => Answer::Presence(PresenceTiming::parse(value)),
            Api::Board(_) => Answer::Board(posts(value)),
            Api::BoardThread(id) => Answer::BoardThread { id: id.clone(), posts: posts(value) },
            Api::Auth
            | Api::MarkSeen(_)
            | Api::MachineVisibility { .. }
            | Api::MachineColor { .. }
            | Api::MachineDisplayName { .. }
            | Api::DecideMachine { .. }
            | Api::StartWebb
            | Api::RemoveDevice(_)
            | Api::RevokeMcpGrant(_)
            | Api::PostBoard { .. } => Answer::Done(self.clone()),
        })
    }

    /// The same without what must not be kept, for telling how it went: a credential isn't kept past its request.
    pub(crate) fn forgetful(&self) -> Api {
        match self {
            Api::SaveAuthKey { provider, owner, .. } => Api::SaveAuthKey { provider: provider.clone(), owner: owner.clone(), credential: String::new() },
            api => api.clone(),
        }
    }
}

/// The body that starts a task. `prompt` and `content` go as given, and options only if chosen.
pub(crate) fn new_session_json(new: &NewSession) -> Value {
    let mut body = Map::new();
    for (key, value) in [("machineId", &new.machine), ("harness", &new.harness), ("cwd", &new.folder), ("prompt", &new.prompt), ("clientMessageId", &new.client_id)] {
        body.insert(key.to_string(), json!(value));
    }
    let mut body = Value::Object(body);
    if !new.content.is_empty() {
        body["content"] = Value::Array(new.content.iter().map(OutPart::json).collect());
    }
    if !new.pastes.is_empty() {
        body["pastes"] = pastes_json(&new.pastes);
    }
    new.options.add_to(&mut body);
    if let Some(vm) = &new.vm {
        body["vm"] = json!({"host": vm.host, "git": vm.git, "terminate": vm.terminate});
    }
    body
}

/// Answers to the questions of a permission or inbox item, by question.
pub type Answers = BTreeMap<String, Vec<String>>;
