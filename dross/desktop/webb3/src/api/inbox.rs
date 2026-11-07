//! The Inbox and permissions: `windows/Webb.Core/Models.cs`, and `crates/server/src/inbox.rs`.
use alloc::{string::{String, ToString}, vec::Vec};
use serde_json::Value;
use super::{flag, millis, number, optional, rows, text, texts};

/// A picture an agent showed with a question. Its bytes are at `GET /api/blobs/{blob}`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestionImage {
    pub blob: String,
    pub media_type: String,
    pub alt: String,
}
impl QuestionImage {
    /// `None` for one that's malformed: it mustn't break the question, and `blob` goes into a path.
    pub fn parse(value: &Value) -> Option<Self> {
        let blob = value.get("blob")?.as_str()?;
        let well_formed = blob.len() == 64 && blob.bytes().all(|b| b.is_ascii_hexdigit());
        let media_type = value.get("mediaType")?.as_str()?;
        (well_formed && matches!(media_type, "image/png" | "image/jpeg" | "image/gif" | "image/webp"))
            .then(|| Self { blob: blob.to_string(), media_type: media_type.to_string(), alt: text(value, "alt") })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestionOption {
    pub label: String,
    pub description: Option<String>,
    pub image: Option<QuestionImage>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub id: String,
    pub header: Option<String>,
    pub text: String,
    pub options: Vec<QuestionOption>,
    pub other: bool,
    pub multi: bool,
    /// Don't echo what's typed.
    pub secret: bool,
    pub images: Vec<QuestionImage>,
}
impl Question {
    pub fn parse(value: &Value) -> Option<Self> {
        Some(Self {
            id: value.get("id")?.as_str()?.to_string(),
            header: optional(value, "header"),
            text: text(value, "question"),
            options: rows(value, "options")
                .iter()
                .filter_map(|o| {
                    Some(QuestionOption {
                        label: o.get("label")?.as_str()?.to_string(),
                        description: optional(o, "description"),
                        image: o.get("image").and_then(QuestionImage::parse),
                    })
                })
                .collect(),
            other: flag(value, "other"),
            multi: flag(value, "multiSelect"),
            secret: flag(value, "secret"),
            images: rows(value, "images").iter().filter_map(QuestionImage::parse).collect(),
        })
    }
    /// Whether it takes an answer in the user's own words.
    pub fn takes_text(&self) -> bool {
        self.other || self.options.is_empty()
    }
}

fn questions(value: &Value) -> Vec<Question> {
    rows(value, "questions").iter().filter_map(Question::parse).collect()
}

/// The task an item is from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InboxFrom {
    pub id: String,
    pub number: Option<i64>,
    pub title: Option<String>,
    pub harness: Option<String>,
    pub machine_name: Option<String>,
}

/// What a tool approval is holding: one field changed or not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldField {
    pub label: String,
    pub before: String,
    pub after: String,
    pub changed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Disclosure {
    pub title: String,
    pub fields: Vec<HeldField>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Held {
    pub tool: Option<String>,
    pub machine: Option<String>,
    pub disclosure: Option<Disclosure>,
}
impl Held {
    fn parse(value: &Value) -> Self {
        let disclosure = value.get("disclosure").filter(|d| d.is_object()).map(|d| Disclosure {
            title: text(d, "title"),
            fields: rows(d, "fields")
                .iter()
                .map(|f| HeldField { label: text(f, "label"), before: text(f, "before"), after: text(f, "after"), changed: flag(f, "changed") })
                .collect(),
        });
        Self { tool: optional(value, "tool"), machine: optional(value, "machine"), disclosure }
    }
}

/// Where a proposal's new task would run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProposalStart {
    pub machine_id: String,
    pub machine_name: Option<String>,
    pub harness: String,
    pub cwd: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permission_mode: Option<String>,
    pub fast_mode: Option<bool>,
}
impl ProposalStart {
    pub fn parse(value: &Value) -> Self {
        Self {
            machine_id: text(value, "machineId"),
            machine_name: optional(value, "machineName"),
            harness: text(value, "harness"),
            cwd: text(value, "cwd"),
            model: optional(value, "model"),
            effort: optional(value, "effort"),
            permission_mode: optional(value, "permissionMode"),
            fast_mode: value.get("fastMode").and_then(Value::as_bool),
        }
    }
}

/// What the item offers to do. Its label is "Send" if it doesn't say.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProposalOffer {
    pub label: String,
    pub prompt: String,
    pub title: Option<String>,
    pub start: Option<ProposalStart>,
}

/// A task named by a proposal or a To-do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionTask {
    pub id: String,
    pub number: Option<i64>,
    pub title: Option<String>,
    pub state: Option<String>,
    pub machine: Option<String>,
    pub harness: Option<String>,
    pub live: Option<bool>,
    pub missing: Option<bool>,
    pub last_activity_at: Option<i64>,
    /// `{kind, item, text}`: what it's waiting for the user to decide.
    pub decision: Option<ProposalDecision>,
}
impl ActionTask {
    pub fn parse(value: &Value) -> Self {
        Self {
            id: text(value, "id"),
            number: value.get("number").and_then(Value::as_i64),
            title: optional(value, "title"),
            state: optional(value, "state"),
            machine: optional(value, "machine"),
            harness: optional(value, "harness"),
            live: value.get("live").and_then(Value::as_bool),
            missing: value.get("missing").and_then(Value::as_bool),
            last_activity_at: millis(value, "lastActivityAt"),
            decision: value.get("decision").filter(|d| d.is_object()).map(|d| ProposalDecision {
                kind: text(d, "kind"),
                item: optional(d, "item"),
                text: optional(d, "text"),
            }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProposalDecision {
    pub kind: String,
    pub item: Option<String>,
    pub text: Option<String>,
}

/// How running a proposal went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProposalRun {
    pub client_message_id: String,
    pub command_id: String,
    /// `send` or `start`.
    pub kind: String,
    pub state: String,
    pub error: Option<String>,
    pub task: Option<ActionTask>,
    pub at: i64,
}
impl ProposalRun {
    pub fn parse(value: &Value) -> Option<Self> {
        value.is_object().then(|| Self {
            client_message_id: text(value, "clientMessageId"),
            command_id: text(value, "commandId"),
            kind: match text(value, "kind") {
                kind if kind.is_empty() => "send".to_string(),
                kind => kind,
            },
            state: match text(value, "state") {
                state if state.is_empty() => "queued".to_string(),
                state => state,
            },
            error: optional(value, "error"),
            task: value.get("task").filter(|t| t.is_object()).map(ActionTask::parse),
            at: number(value, "at"),
        })
    }
    pub fn in_flight(&self) -> bool {
        matches!(self.state.as_str(), "queued" | "sent" | "held")
    }
    pub fn landed(&self) -> bool {
        matches!(self.state.as_str(), "accepted" | "applied")
    }
    /// A new task that's been started.
    pub fn started(&self) -> bool {
        self.kind == "start" && self.landed()
    }
    /// That task, if it's still there.
    pub fn started_task(&self) -> Option<&str> {
        let task = self.task.as_ref().filter(|_| self.started())?;
        (task.missing != Some(true) && !task.id.is_empty()).then_some(task.id.as_str())
    }
}

/// How telling a task about a completed item went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Handoff {
    pub state: Option<String>,
    pub error: Option<String>,
}
impl Handoff {
    pub fn parse(value: &Value) -> Option<Self> {
        value.is_object().then(|| Self { state: optional(value, "state"), error: optional(value, "error") })
    }
}

/// One item. `state` is `open`, `notified`, `answered`, `approved`, `denied`, `skipped`, `dismissed` or `settled`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InboxItem {
    pub id: String,
    pub revision: i64,
    pub session_id: Option<String>,
    /// `message`, `question` or `approval`.
    pub kind: String,
    pub text: String,
    pub questions: Vec<Question>,
    pub urgency: String,
    pub state: String,
    pub created_at: i64,
    pub seen_at: Option<i64>,
    pub closed_at: Option<i64>,
    pub answered_via: Option<String>,
    pub answer: Value,
    pub requires_response: bool,
    pub notification: Value,
    pub call_id: Option<String>,
    pub call_history: Value,
    pub from: Option<InboxFrom>,
    /// Something only the user can do, which they complete or reply to.
    pub needs: Option<String>,
    pub replies: Vec<String>,
    pub held: Option<Held>,
    pub proposal: Option<ProposalOffer>,
    pub run: Option<ProposalRun>,
    pub handoff: Option<Handoff>,
}
impl InboxItem {
    pub fn parse(value: &Value) -> Option<Self> {
        let default = |key: &str, otherwise: &str| match text(value, key) {
            word if word.is_empty() => otherwise.to_string(),
            word => word,
        };
        Some(Self {
            id: value.get("id")?.as_str()?.to_string(),
            revision: number(value, "revision"),
            session_id: optional(value, "sessionId"),
            kind: default("kind", "message"),
            text: text(value, "text"),
            questions: questions(value),
            urgency: default("urgency", "normal"),
            state: default("state", "open"),
            created_at: number(value, "createdAt"),
            seen_at: millis(value, "seenAt"),
            closed_at: millis(value, "closedAt"),
            answered_via: optional(value, "answeredVia"),
            answer: value.get("answer").cloned().unwrap_or(Value::Null),
            requires_response: flag(value, "requiresResponse"),
            notification: value.get("notification").cloned().unwrap_or(Value::Null),
            call_id: optional(value, "callId"),
            call_history: value.get("callHistory").cloned().unwrap_or(Value::Null),
            from: value.get("from").filter(|f| f.is_object()).map(|f| InboxFrom {
                id: text(f, "id"),
                number: f.get("number").and_then(Value::as_i64),
                title: optional(f, "title"),
                harness: optional(f, "harness"),
                machine_name: optional(f, "machineName"),
            }),
            needs: optional(value, "needs"),
            replies: texts(value, "replies"),
            held: value.get("held").filter(|h| h.is_object()).map(Held::parse),
            proposal: value.get("proposal").filter(|p| p.is_object()).map(|p| ProposalOffer {
                label: match text(p, "label") {
                    label if label.is_empty() => "Send".to_string(),
                    label => label,
                },
                prompt: text(p, "prompt"),
                title: optional(p, "title"),
                start: p.get("start").filter(|s| s.is_object()).map(ProposalStart::parse),
            }),
            run: value.get("run").and_then(ProposalRun::parse),
            handoff: value.get("handoff").and_then(Handoff::parse),
        })
    }
    pub fn seen(&self) -> bool {
        self.seen_at.is_some()
    }
    /// An open need from a task: the user can reply to it.
    pub fn takes_reply(&self) -> bool {
        self.kind == "message"
            && self.state == "open"
            && self.needs.as_deref().is_some_and(|needs| !needs.is_empty())
            && self.session_id.as_deref().is_some_and(|session| !session.is_empty())
    }
    /// The task's number and title as a row shows them. `None` if it's from webb3 itself or says nothing about the task.
    pub fn from_name(&self) -> Option<String> {
        let from = self.from.as_ref()?;
        let title = from.title.as_deref().filter(|t| !t.is_empty());
        match (from.number, title) {
            (Some(number), Some(title)) => Some(format!("#{number} {title}")),
            (Some(number), None) => Some(format!("#{number}")),
            (None, Some(title)) => Some(title.to_string()),
            (None, None) => None,
        }
    }
    /// The words of a reply the user sent. An older answer's `reply` may be anything else.
    pub fn reply_text(&self) -> Option<&str> {
        self.answer.get("reply")?.as_str()
    }
}

/// A page of closed items, and the opaque cursor for the next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InboxPage {
    pub items: Vec<InboxItem>,
    pub next: Option<String>,
}
impl InboxPage {
    pub fn parse(value: &Value) -> Self {
        Self { items: rows(value, "items").iter().filter_map(InboxItem::parse).collect(), next: optional(value, "next") }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionOption {
    pub id: String,
    pub label: String,
    /// What's sent as the decision: `allowOnce`, `allowAlways` or `deny`.
    pub kind: String,
}

/// A harness asking to go on. No options means only the Claude app can answer it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Permission {
    pub id: String,
    pub session: String,
    pub tool: String,
    pub summary: String,
    pub input: Value,
    pub options: Vec<PermissionOption>,
    pub questions: Vec<Question>,
    pub state: String,
    pub created_at: i64,
}
impl Permission {
    pub fn parse(value: &Value) -> Option<Self> {
        Some(Self {
            id: value.get("id")?.as_str()?.to_string(),
            session: text(value, "sessionId"),
            tool: text(value, "tool"),
            summary: text(value, "summary"),
            input: value.get("input").cloned().unwrap_or(Value::Null),
            options: rows(value, "options")
                .iter()
                .filter_map(|o| {
                    Some(PermissionOption { id: text(o, "id"), label: text(o, "label"), kind: o.get("kind")?.as_str()?.to_string() })
                })
                .collect(),
            questions: questions(value),
            state: match text(value, "state") {
                state if state.is_empty() => "pending".to_string(),
                state => state,
            },
            created_at: number(value, "createdAt"),
        })
    }
}
