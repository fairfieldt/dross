//! The server's JSON, read tolerantly: newer servers add fields and kinds, and a row that
//! doesn't parse is skipped rather than failing its list.
use alloc::{string::{String, ToString}, vec::Vec};
use serde_json::Value;

fn text(value: &Value, key: &str) -> String {
    value.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}
fn number(value: &Value, key: &str) -> i64 {
    value.get(key).and_then(Value::as_i64).unwrap_or(0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Lifecycle {
    Waiting,
    Working,
    Stopped,
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub id: String,
    pub number: i64,
    pub title: String,
    pub machine: String,
    pub project: String,
    pub lifecycle: Lifecycle,
    pub order: i64,
    pub head_seq: i64,
    pub epoch: i64,
    pub can_send: bool,
    pub can_interrupt: bool,
    pub final_item: Option<String>,
    pub reviewed: bool,
    pub archived: bool,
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
        let can = value.pointer("/control/can");
        let order = ["promptedAt", "createdAt", "lastActivityAt"]
            .iter()
            .find_map(|k| value.get(*k).and_then(Value::as_i64))
            .unwrap_or(0);
        Some(Self {
            id,
            number: number(value, "number"),
            title: text(value, "title"),
            machine,
            project: text(value, "project"),
            lifecycle,
            order,
            head_seq: number(value, "headSeq"),
            epoch: number(value, "epoch"),
            can_send: can.and_then(|c| c.get("send")).and_then(Value::as_bool).unwrap_or(false),
            can_interrupt: can.and_then(|c| c.get("interrupt")).and_then(Value::as_bool).unwrap_or(false),
            final_item: value.get("finalItemId").and_then(Value::as_str).map(str::to_string),
            reviewed: value.get("reviewed").and_then(Value::as_bool).unwrap_or(true),
            archived: value.get("archived").and_then(Value::as_bool).unwrap_or(false),
        })
    }
    pub fn label(&self) -> String {
        let title = if self.title.is_empty() { "Untitled" } else { &self.title };
        if self.number != 0 { format!("#{} {title}", self.number) } else { title.to_string() }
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page {
    pub epoch: i64,
    pub head_seq: i64,
    pub has_more: bool,
    pub items: Vec<Item>,
}
impl Page {
    pub fn parse(value: &Value) -> Self {
        Self {
            epoch: number(value, "epoch"),
            head_seq: number(value, "headSeq"),
            has_more: value.get("hasMore").and_then(Value::as_bool).unwrap_or(false),
            items: rows(value, "items").iter().filter_map(Item::parse).collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub id: String,
    pub text: String,
    pub options: Vec<String>,
    pub other: bool,
    pub multi: bool,
    /// Don't echo what's typed. This client has no masked field yet.
    pub secret: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InboxItem {
    pub id: String,
    pub kind: String,
    pub text: String,
    pub questions: Vec<Question>,
    pub revision: i64,
    pub requires_response: bool,
    /// Something only the user can do, which they complete or reply to.
    pub needs: bool,
    pub seen: bool,
    pub from: String,
    pub created_at: i64,
    pub replies: Vec<String>,
}
impl InboxItem {
    pub fn parse(value: &Value) -> Option<Self> {
        let questions = rows(value, "questions")
            .iter()
            .filter_map(|q| {
                Some(Question {
                    id: q.get("id")?.as_str()?.to_string(),
                    text: text(q, "question"),
                    options: rows(q, "options")
                        .iter()
                        .filter_map(|o| o.get("label").and_then(Value::as_str).map(str::to_string))
                        .collect(),
                    other: q.get("other").and_then(Value::as_bool).unwrap_or(false),
                    multi: q.get("multiSelect").and_then(Value::as_bool).unwrap_or(false),
                    secret: q.get("secret").and_then(Value::as_bool).unwrap_or(false),
                })
            })
            .collect();
        let from = value.get("from").map_or(String::new(), |f| {
            let title = text(f, "title");
            match f.get("number").and_then(Value::as_i64) {
                Some(n) => format!("#{n} {title}"),
                None => title,
            }
        });
        Some(Self {
            id: value.get("id")?.as_str()?.to_string(),
            kind: text(value, "kind"),
            text: text(value, "text"),
            questions,
            revision: number(value, "revision"),
            requires_response: value.get("requiresResponse").and_then(Value::as_bool).unwrap_or(false),
            needs: value.get("needs").is_some_and(|n| !n.is_null()),
            seen: value.get("seenAt").is_some_and(|s| !s.is_null()),
            from,
            created_at: number(value, "createdAt"),
            replies: value
                .get("replies")
                .and_then(Value::as_array)
                .map_or(Vec::new(), |r| r.iter().filter_map(Value::as_str).map(str::to_string).collect()),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Permission {
    pub id: String,
    pub session: String,
    pub tool: String,
    pub detail: String,
}
impl Permission {
    pub fn parse(value: &Value) -> Option<Self> {
        Some(Self {
            id: value.get("id")?.as_str()?.to_string(),
            session: text(value, "sessionId"),
            tool: text(value, "tool"),
            detail: text(value, "summary"),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Machine {
    pub id: String,
    pub name: String,
    pub online: bool,
    pub harnesses: Vec<String>,
}
impl Machine {
    pub fn parse(value: &Value) -> Option<Self> {
        let name = match text(value, "displayName") {
            name if name.is_empty() => text(value, "name"),
            name => name,
        };
        let harnesses = value
            .get("harnesses")
            .and_then(Value::as_object)
            .map_or(Vec::new(), |m| m.keys().cloned().collect());
        Some(Self {
            id: value.get("id")?.as_str()?.to_string(),
            name,
            online: value.get("connected").and_then(Value::as_bool).unwrap_or(false),
            harnesses,
        })
    }
}
