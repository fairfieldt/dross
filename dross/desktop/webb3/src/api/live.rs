//! What a task's stream adds to its transcript, the commands it was sent, and searching and the board.
use alloc::{string::String, vec::Vec};
use serde_json::Value;
use super::{Said, flag, millis, number, optional, rows, text};

/// Streaming text. `off` is where `text` starts, in UTF-16 units as the server counts. Output has none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delta {
    pub session: String,
    pub stream: String,
    pub turn_id: Option<String>,
    /// `text`, `reasoning` or `output`.
    pub kind: String,
    pub text: String,
    pub off: Option<i64>,
}
impl Delta {
    pub fn parse(value: &Value) -> Option<Self> {
        Some(Self {
            session: text(value, "session"),
            stream: value.get("stream")?.as_str()?.into(),
            turn_id: optional(value, "turnId"),
            kind: text(value, "kind"),
            text: text(value, "text"),
            off: value.get("off").and_then(Value::as_i64),
        })
    }
}

/// Why a machine won't start a Claude task until the user signs in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaudeAuth {
    /// `signIn`, `savedLogin` or `unavailable`.
    pub reason: String,
    pub account: Option<String>,
}

/// A command sent to a task or machine. `state` is `queued`, `sent`, `accepted`, `applied`, `held`, `failed`, `expired` or
/// `canceled`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    pub id: String,
    pub session_id: Option<String>,
    pub machine_id: Option<String>,
    pub kind: String,
    pub state: String,
    pub error: Option<String>,
    pub client_message_id: Option<String>,
    pub payload: Value,
    pub result: Option<String>,
    pub result_item_id: Option<String>,
    pub sender: Option<String>,
    /// webb3 wrote its text.
    pub composed: bool,
    pub created_at: Option<i64>,
}
impl Command {
    pub fn parse(value: &Value) -> Option<Self> {
        Some(Self {
            id: value.get("id")?.as_str()?.into(),
            session_id: optional(value, "sessionId"),
            machine_id: optional(value, "machineId"),
            kind: text(value, "kind"),
            state: text(value, "state"),
            error: optional(value, "error"),
            client_message_id: optional(value, "clientMessageId"),
            payload: value.get("payload").cloned().unwrap_or(Value::Null),
            result: optional(value, "result"),
            result_item_id: optional(value, "resultItemId"),
            sender: optional(value, "sender"),
            composed: flag(value, "composed"),
            created_at: millis(value, "createdAt"),
        })
    }
    /// What it sends, for a `send`.
    pub fn content(&self) -> &[Value] {
        rows(&self.payload, "content")
    }
    /// The words it sends, as the message will have them.
    pub fn text(&self) -> String {
        Said::of(self.content()).text
    }
    /// Whether webb3 wrote its text, so that webb3's tags in it mean what they say.
    pub fn from_webb3(&self) -> bool {
        self.composed || self.sender.as_deref().is_some_and(|s| !s.is_empty() && s != "vm")
    }
    /// What a held start is waiting for.
    pub fn claude_auth(&self) -> Option<ClaudeAuth> {
        if self.kind != "startSession" || self.session_id.is_some() || self.state != "held" {
            return None;
        }
        let result: Value = serde_json::from_str(self.result.as_deref()?).ok()?;
        let auth = result.get("claudeAuth").filter(|a| a.is_object())?;
        let reason = auth.get("reason")?.as_str().filter(|r| matches!(*r, "signIn" | "savedLogin" | "unavailable"))?;
        Some(ClaudeAuth { reason: reason.into(), account: optional(auth, "account") })
    }
}

/// A background task of a session, as its row reports it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BackgroundTask {
    pub id: String,
    pub title: String,
    pub command: Option<String>,
    pub cwd: Option<String>,
    pub output: String,
    pub output_truncated: bool,
}
impl BackgroundTask {
    pub fn parse(value: &Value) -> Option<Self> {
        Some(Self {
            id: value.get("id")?.as_str()?.into(),
            title: text(value, "title"),
            command: optional(value, "command"),
            cwd: optional(value, "cwd"),
            output: text(value, "output"),
            output_truncated: flag(value, "outputTruncated"),
        })
    }
}

/// The commands of a task, newest first.
pub fn commands(value: &Value) -> Vec<Command> {
    rows(value, "commands").iter().filter_map(Command::parse).collect()
}

/// A search result. `snippet` has `\u{1}` and `\u{2}` around what matched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    pub session_id: String,
    pub item_id: String,
    pub snippet: String,
    pub title: Option<String>,
    pub harness: Option<String>,
    pub last_activity_at: Option<i64>,
    pub kind: Option<String>,
    pub ord: Option<i64>,
}
impl SearchHit {
    pub fn parse(value: &Value) -> Option<Self> {
        Some(Self {
            session_id: value.get("sessionId")?.as_str()?.into(),
            item_id: text(value, "itemId"),
            snippet: text(value, "snippet"),
            title: optional(value, "title"),
            harness: optional(value, "harness"),
            last_activity_at: millis(value, "lastActivityAt"),
            kind: optional(value, "kind"),
            ord: millis(value, "ord"),
        })
    }
    /// The snippet with its markers taken out.
    pub fn plain_snippet(&self) -> String {
        self.snippet.chars().filter(|c| !matches!(c, '\u{1}' | '\u{2}')).collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoardParty {
    pub kind: String,
    pub id: Option<String>,
    pub name: String,
}
impl BoardParty {
    fn parse(value: &Value) -> Self {
        Self { kind: text(value, "kind"), id: optional(value, "id"), name: text(value, "name") }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoardAttachment {
    pub blob: String,
    pub name: String,
    pub media_type: String,
    pub size: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoardPost {
    pub id: String,
    pub thread_id: String,
    pub reply_to: Option<String>,
    pub from: BoardParty,
    pub to: Vec<BoardParty>,
    pub subject: String,
    pub body: String,
    pub attachments: Vec<BoardAttachment>,
    pub created_at: i64,
}
impl BoardPost {
    pub fn parse(value: &Value) -> Option<Self> {
        Some(Self {
            id: value.get("id")?.as_str()?.into(),
            thread_id: text(value, "threadId"),
            reply_to: optional(value, "replyTo"),
            from: value.get("from").map_or(BoardParty { kind: String::from("unknown"), id: None, name: String::new() }, BoardParty::parse),
            to: rows(value, "to").iter().map(BoardParty::parse).collect(),
            subject: text(value, "subject"),
            body: text(value, "body"),
            attachments: rows(value, "attachments")
                .iter()
                .map(|a| BoardAttachment { blob: text(a, "blob"), name: text(a, "name"), media_type: text(a, "mediaType"), size: number(a, "size") })
                .collect(),
            created_at: number(value, "createdAt"),
        })
    }
}

/// The posts of a board or thread.
pub fn posts(value: &Value) -> Vec<BoardPost> {
    rows(value, "posts").iter().filter_map(BoardPost::parse).collect()
}
