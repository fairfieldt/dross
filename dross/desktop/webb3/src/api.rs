//! The server's JSON, read tolerantly: newer servers add fields and kinds, and a row that
//! doesn't parse is skipped rather than failing its list.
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

/// What a transcript entry is, as far as this client shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemBody {
    User { text: String, from_task: bool },
    Agent { text: String },
    Tool { name: String, title: String, exit: Option<i64> },
    Notice { text: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub ord: i64,
    pub seq: i64,
    pub body: ItemBody,
}
impl Item {
    /// `None` for what isn't shown (reasoning, plans, compaction) or doesn't parse.
    pub fn parse(value: &Value) -> Option<Self> {
        let content = || -> String {
            let mut out = String::new();
            for part in value.get("content").and_then(Value::as_array).map_or(&[][..], Vec::as_slice) {
                match part.get("type").and_then(Value::as_str) {
                    Some("text") => out.push_str(part.get("text").and_then(Value::as_str).unwrap_or("")),
                    Some("image") => out.push_str("[image]"),
                    Some("file") => {
                        out.push_str("[file ");
                        out.push_str(part.get("name").and_then(Value::as_str).unwrap_or(""));
                        out.push(']');
                    }
                    _ => {}
                }
            }
            out
        };
        let body = match value.get("kind")?.as_str()? {
            "userMessage" => ItemBody::User {
                text: crate::text::strip_harness_tags(&content()),
                from_task: value.get("sender").is_some_and(|s| !s.is_null()),
            },
            "agentMessage" => ItemBody::Agent { text: content() },
            "toolCall" => {
                let call = value.get("call")?;
                ItemBody::Tool {
                    name: call.pointer("/tool/name").and_then(Value::as_str).unwrap_or("").to_string(),
                    title: call.get("title").and_then(Value::as_str).unwrap_or("").to_string(),
                    exit: call.get("exitCode").and_then(Value::as_i64),
                }
            }
            "notice" => ItemBody::Notice { text: text(value, "text") },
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
