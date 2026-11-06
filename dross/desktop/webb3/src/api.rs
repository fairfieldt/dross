//! The server's JSON, read tolerantly: newer servers add fields and kinds, and a row that
//! doesn't parse is skipped rather than failing its list. Every shape parses from a `serde_json::Value`
//! with nothing else needed, so tests give them fixtures. See PARITY.md sections 5.1 and 6.3.
use alloc::{string::{String, ToString}, vec::Vec};
use serde_json::Value;

mod files;
mod inbox;
mod live;
mod machine;
mod settings;
mod todo;
mod webb;

pub use files::*;
pub use inbox::*;
pub use live::*;
pub use machine::*;
pub use settings::*;
pub use todo::*;
pub use webb::*;

fn text(value: &Value, key: &str) -> String {
    value.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}
/// A text that may be null or missing.
fn optional(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_string)
}
fn number(value: &Value, key: &str) -> i64 {
    value.get(key).and_then(Value::as_i64).unwrap_or(0)
}
fn flag(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}
/// A time in milliseconds since 1970, which clients read as a double.
fn millis(value: &Value, key: &str) -> Option<i64> {
    let field = value.get(key)?;
    field.as_i64().or_else(|| field.as_f64().map(|f| f as i64))
}
/// A list of texts. An older server may send null for an empty one.
pub(crate) fn texts(value: &Value, key: &str) -> Vec<String> {
    value.get(key).and_then(Value::as_array).map_or(Vec::new(), |list| list.iter().filter_map(Value::as_str).map(str::to_string).collect())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Lifecycle {
    Waiting,
    Working,
    Stopped,
    Done,
}

/// What can be done to a task while its machine has it. A task with no live machine can do none of it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Can {
    pub send: bool,
    pub steer: bool,
    pub queue: bool,
    pub interrupt: bool,
    pub approve: bool,
    pub configure: bool,
    pub configure_fast_mode: bool,
    pub send_now: bool,
    pub unsend: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Control {
    pub via: Option<String>,
    pub send_as: Option<String>,
    pub can: Can,
}
impl Control {
    fn parse(value: &Value) -> Self {
        let can = value.get("can");
        let may = |key: &str| can.and_then(|c| c.get(key)).and_then(Value::as_bool).unwrap_or(false);
        Self {
            via: optional(value, "via"),
            send_as: optional(value, "sendAs"),
            can: Can {
                send: may("send"),
                steer: may("steer"),
                queue: may("queue"),
                interrupt: may("interrupt"),
                approve: may("approve"),
                configure: may("configure"),
                configure_fast_mode: may("configureFastMode"),
                send_now: may("sendNow"),
                unsend: may("unsend"),
            },
        }
    }
}

/// A task's row, as the lists and the live stream have it. `rules` says what it means.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub id: String,
    /// 0 if it has none.
    pub number: i64,
    pub title: String,
    /// What the user calls its machine.
    pub machine: String,
    pub machine_id: Option<String>,
    pub machine_name: Option<String>,
    pub machine_display_name: Option<String>,
    pub machine_color: Option<String>,
    pub machine_default_hidden: bool,
    pub harness: Option<String>,
    pub project: String,
    pub project_root: Option<String>,
    pub cwd: String,
    pub git_branch: Option<String>,
    pub model: Option<String>,
    /// `running`, `idle`, `ended`, `awaitingApproval`, `awaitingInput`, `error` or `unknown`, which is what it is if not said.
    pub state: String,
    pub activity: Option<String>,
    pub control: Control,
    pub usage: Value,
    pub ext: Value,
    /// The server's own grouping. It can't know what this client has loaded: see `rules`.
    pub lifecycle: Lifecycle,
    pub head_seq: i64,
    pub epoch: i64,
    pub created_at: Option<i64>,
    pub last_activity_at: Option<i64>,
    pub prompted_at: Option<i64>,
    pub archived: bool,
    pub children: i64,
    pub parent_id: Option<String>,
    pub parent_item_id: Option<String>,
    pub relation: Option<String>,
    pub spawned_by_agent: bool,
    pub user_asked: Option<bool>,
    pub launched_by: Option<String>,
    pub launched_by_number: Option<i64>,
    pub live: bool,
    pub pending_permissions: i64,
    pub open_asks: i64,
    pub subagents_running: i64,
    pub background_tasks_running: i64,
    pub background_task_details: Vec<Value>,
    pub tasks_running: i64,
    pub tasks_waiting: i64,
    pub final_item: Option<String>,
    /// Whether the user has seen its final reply. A server that doesn't say means they have.
    pub reviewed: bool,
    pub reply_owed: bool,
    pub reply_stopped: bool,
}
impl Session {
    pub fn parse(value: &Value) -> Option<Self> {
        let id = value.get("id")?.as_str()?.to_string();
        let lifecycle = match value.get("lifecycle").and_then(Value::as_str) {
            Some("waiting") => Lifecycle::Waiting,
            Some("working") => Lifecycle::Working,
            Some("stopped") => Lifecycle::Stopped,
            _ => Lifecycle::Done,
        };
        let machine = match text(value, "machineDisplayName") {
            name if name.is_empty() => text(value, "machineName"),
            name => name,
        };
        let state = match text(value, "state") {
            state if state.is_empty() => String::from("unknown"),
            state => state,
        };
        Some(Self {
            id,
            number: number(value, "number"),
            title: text(value, "title"),
            machine,
            machine_id: optional(value, "machineId"),
            machine_name: optional(value, "machineName"),
            machine_display_name: optional(value, "machineDisplayName"),
            machine_color: optional(value, "machineColor"),
            machine_default_hidden: flag(value, "machineDefaultHidden"),
            harness: optional(value, "harness"),
            project: text(value, "project"),
            project_root: optional(value, "projectRoot"),
            cwd: text(value, "cwd"),
            git_branch: optional(value, "gitBranch"),
            model: optional(value, "model"),
            state,
            activity: optional(value, "activity"),
            control: value.get("control").map_or(Control::default(), Control::parse),
            usage: value.get("usage").cloned().unwrap_or(Value::Null),
            ext: value.get("ext").cloned().unwrap_or(Value::Null),
            lifecycle,
            head_seq: number(value, "headSeq"),
            epoch: number(value, "epoch"),
            created_at: millis(value, "createdAt"),
            last_activity_at: millis(value, "lastActivityAt"),
            prompted_at: millis(value, "promptedAt"),
            archived: flag(value, "archived"),
            children: number(value, "children"),
            parent_id: optional(value, "parentId"),
            parent_item_id: optional(value, "parentItemId"),
            relation: optional(value, "relation"),
            spawned_by_agent: flag(value, "spawnedByAgent"),
            user_asked: value.get("userAsked").and_then(Value::as_bool),
            launched_by: optional(value, "launchedBy"),
            launched_by_number: value.get("launchedByNumber").and_then(Value::as_i64),
            live: flag(value, "live"),
            pending_permissions: number(value, "pendingPermissions"),
            open_asks: number(value, "openAsks"),
            subagents_running: number(value, "subagentsRunning"),
            background_tasks_running: number(value, "backgroundTasksRunning"),
            background_task_details: rows(value, "backgroundTaskDetails").to_vec(),
            tasks_running: number(value, "tasksRunning"),
            tasks_waiting: number(value, "tasksWaiting"),
            final_item: optional(value, "finalItemId"),
            reviewed: value.get("reviewed").and_then(Value::as_bool).unwrap_or(true),
            reply_owed: flag(value, "replyOwed"),
            reply_stopped: flag(value, "replyStopped"),
        })
    }
    pub fn label(&self) -> String {
        let title = if self.title.is_empty() { "Untitled" } else { &self.title };
        if self.number != 0 { format!("#{} {title}", self.number) } else { title.to_string() }
    }
    /// Where it comes in the list: an agent's own output doesn't move it, only being asked something.
    pub fn order(&self) -> i64 {
        self.prompted_at.or(self.created_at).or(self.last_activity_at).unwrap_or(0)
    }
}

/// The rows of a list response: a bare array, or the array under `key`.
pub fn rows<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value.as_array().or_else(|| value.get(key).and_then(Value::as_array)).map_or(&[], Vec::as_slice)
}

/// One part of a message's content. `blob` is the server's id for its bytes, if it has them and it's
/// a picture this client can read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Part {
    Text(String),
    Image { blob: Option<String> },
    File { name: String, path: String, blob: Option<String> },
}
impl Part {
    /// The picture to fetch for this part, if there is one.
    pub fn picture(&self) -> Option<&str> {
        match self {
            Part::Image { blob } | Part::File { blob, .. } => blob.as_deref(),
            Part::Text(_) => None,
        }
    }
}

/// The blob of a part that's a picture this client can read. It goes into a path, so it must look
/// as the server's do.
fn picture_blob(part: &Value) -> Option<String> {
    let media = part.get("mediaType").and_then(Value::as_str)?;
    let blob = part.get("blob").and_then(Value::as_str)?;
    let well_formed = blob.len() == 64 && blob.bytes().all(|b| b.is_ascii_hexdigit());
    (well_formed && crate::image::readable(media)).then(|| blob.to_string())
}

fn parts(list: Option<&Value>) -> Vec<Part> {
    list.and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter_map(|part| match part.get("type").and_then(Value::as_str) {
            Some("text") => Some(Part::Text(text(part, "text"))),
            Some("image") => Some(Part::Image { blob: picture_blob(part) }),
            Some("file") => {
                let name = ["name", "path", "uri"].iter().find_map(|k| part.get(*k).and_then(Value::as_str));
                Some(Part::File {
                    name: name.unwrap_or("").to_string(),
                    path: text(part, "path"),
                    blob: picture_blob(part),
                })
            }
            _ => None,
        })
        .collect()
}

/// A message to the agent. `sender` and `composed` are the server's word that webb3 wrote the text,
/// from the command that sent it; the text itself never says so.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserMessage {
    pub parts: Vec<Part>,
    pub origin: String,
    pub sender: Option<String>,
    pub worktree: bool,
    /// For a message the harness joined from several sends: which parts webb3 wrote, and who sent them.
    pub composed: Vec<(usize, String)>,
    pub merged: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolCall {
    pub kind: String,
    pub name: String,
    pub server: String,
    pub title: String,
    /// The command, or what it was given as JSON.
    pub input: Option<String>,
    /// A text field of what it was given, for a tool whose title is only its name.
    pub hint: String,
    pub output: Vec<Part>,
    pub exit: Option<i64>,
    pub changes: Vec<(String, Option<String>)>,
    pub child_session: Option<String>,
    pub status: String,
}
impl ToolCall {
    fn parse(item: &Value, call: &Value) -> Self {
        let tool = call.get("tool");
        let field = |key: &str| tool.and_then(|t| t.get(key)).and_then(Value::as_str).unwrap_or("").to_string();
        let kind = field("kind");
        let given = call.get("input").filter(|v| !v.is_null());
        let input = given.and_then(|input| match input.get("command").and_then(Value::as_str) {
            Some(command) if kind == "exec" => Some(command.to_string()),
            _ => serde_json::to_string_pretty(input).ok(),
        });
        let changes = rows(call, "changes")
            .iter()
            .map(|c| (text(c, "path"), c.get("diff").and_then(Value::as_str).map(str::to_string)))
            .collect();
        Self {
            name: field("name"),
            server: field("server"),
            kind,
            title: text(call, "title"),
            hint: given.map_or(String::new(), input_hint),
            input,
            output: parts(call.pointer("/output/parts")),
            exit: call.get("exitCode").and_then(Value::as_i64),
            changes,
            child_session: call.get("childSessionId").and_then(Value::as_str).map(str::to_string),
            status: text(item, "status"),
        }
    }
}

/// The first line of the likeliest text field.
fn input_hint(input: &Value) -> String {
    const KEYS: [&str; 9] = ["title", "description", "query", "url", "path", "file_path", "command", "prompt", "message"];
    let Some(object) = input.as_object() else { return String::new() };
    KEYS.iter()
        .filter_map(|k| object.get(*k))
        .chain(object.values())
        .filter_map(Value::as_str)
        .find(|v| !v.trim().is_empty())
        .map_or(String::new(), |v| crate::tags::first_line(v).to_string())
}

/// What a transcript entry is, as far as this client shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemBody {
    User(UserMessage),
    Agent { parts: Vec<Part> },
    Tool(ToolCall),
    Notice { text: String, code: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub ord: i64,
    pub seq: i64,
    pub body: ItemBody,
}
impl Item {
    /// The pictures this item shows.
    pub fn pictures(&self) -> Vec<&str> {
        let parts: &[Part] = match &self.body {
            ItemBody::User(message) => &message.parts,
            ItemBody::Agent { parts } => parts,
            ItemBody::Tool(call) => &call.output,
            ItemBody::Notice { .. } => &[],
        };
        parts.iter().filter_map(Part::picture).collect()
    }
    /// `None` for what isn't shown (reasoning, plans, compaction) or doesn't parse.
    pub fn parse(value: &Value) -> Option<Self> {
        let body = match value.get("kind")?.as_str()? {
            "userMessage" => {
                let sender = value.get("sender").and_then(Value::as_str).filter(|s| !s.is_empty());
                let composed = rows(value, "composedParts")
                    .iter()
                    .filter_map(|c| Some((c.get("part")?.as_u64()? as usize, c.get("sender")?.as_str()?.to_string())))
                    .collect();
                ItemBody::User(UserMessage {
                    parts: parts(value.get("content")),
                    origin: text(value, "origin"),
                    sender: sender.map(str::to_string),
                    worktree: value.get("worktree").and_then(Value::as_bool).unwrap_or(false),
                    composed,
                    merged: !rows(value, "mergedClientMessageIds").is_empty(),
                })
            }
            "agentMessage" => ItemBody::Agent { parts: parts(value.get("content")) },
            "toolCall" => ItemBody::Tool(ToolCall::parse(value, value.get("call")?)),
            "notice" => ItemBody::Notice { text: text(value, "text"), code: text(value, "code") },
            _ => return None,
        };
        Some(Self { id: value.get("id")?.as_str()?.to_string(), ord: number(value, "ord"), seq: number(value, "seq"), body })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Page {
    pub epoch: i64,
    pub head_seq: i64,
    pub has_more: bool,
    pub items: Vec<Item>,
    /// The server is rebuilding its history, so this isn't all of it yet.
    pub projecting: bool,
    /// Older history is hidden, until it's asked for with `history`.
    pub presentation_hidden: bool,
    /// Whether it has the item a link asked for, if one did.
    pub found: Option<bool>,
}
impl Page {
    pub fn parse(value: &Value) -> Self {
        Self {
            epoch: number(value, "epoch"),
            head_seq: number(value, "headSeq"),
            has_more: flag(value, "hasMore"),
            items: rows(value, "items").iter().filter_map(Item::parse).collect(),
            projecting: flag(value, "projecting"),
            presentation_hidden: flag(value, "presentationHidden"),
            found: value.pointer("/item/found").and_then(Value::as_bool),
        }
    }
}
