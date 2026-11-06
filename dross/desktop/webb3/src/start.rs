//! Following a task's start: `windows/Webb.Core/TaskStartReconciliation.cs`. Being accepted only says the server has it.
//! A slow VM can take its time to say which session it is. Once the command is known, finding out is only ever reading it:
//! a lost answer or a restart never sends the start again.
use alloc::string::String;
use crate::api::{ClaudeAuth, Command};
use serde_json::Value;

/// How long to wait for a task that has been started to be readable, and how often to look. In nanoseconds.
pub const SESSION_WAIT: u64 = 5_000_000_000;
pub fn session_retry(attempt: u32) -> u64 {
    (100_000_000u64 << attempt.min(3)).min(800_000_000)
}
/// How often to read the command, and how much longer after that if it can't be read.
pub const FOLLOW_EVERY: u64 = 500_000_000;
pub const RECONNECT_AFTER: u64 = 2_000_000_000;

/// The original start command, as it's heard of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartTracker {
    pub command: Command,
    revision: u64,
}

/// A start the server may have, kept on disk from before it's sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedStart {
    pub client_id: String,
    pub command: Option<String>,
}
impl SavedStart {
    pub fn parse(value: &Value) -> Option<Self> {
        Some(Self {
            client_id: value.get("clientMessageId")?.as_str()?.into(),
            command: value.get("commandId").and_then(Value::as_str).map(String::from),
        })
    }
    pub fn json(&self) -> Value {
        serde_json::json!({"clientMessageId": self.client_id, "commandId": self.command})
    }
    /// The little that a restart knows of its command, until it's read again.
    pub fn tracker(&self) -> Option<StartTracker> {
        let id = self.command.clone()?;
        Some(StartTracker::new(Command {
            id,
            session_id: None,
            machine_id: None,
            kind: String::new(),
            state: String::new(),
            error: None,
            client_message_id: Some(self.client_id.clone()),
            payload: Value::Null,
            result: None,
            result_item_id: None,
            sender: None,
            created_at: None,
        }))
    }
}

impl StartTracker {
    pub fn new(command: Command) -> Self {
        Self { command, revision: 0 }
    }
    /// The session it made, if it has.
    pub fn session(&self) -> Option<&str> {
        self.command.session_id.as_deref().filter(|id| !id.trim().is_empty())
    }
    /// It has a session, or it never will.
    pub fn finished(&self) -> bool {
        self.session().is_some() || matches!(self.command.state.as_str(), "failed" | "expired" | "canceled")
    }
    /// Why it's waiting for the user to sign in, if it is.
    pub fn auth(&self) -> Option<ClaudeAuth> {
        self.command.claude_auth()
    }
    /// News of this command. Another's says nothing about it, and nothing changes what's finished.
    pub fn observe(&mut self, next: Command) {
        if self.finished() || next.id != self.command.id {
            return;
        }
        if let (Some(theirs), Some(ours)) = (&next.client_message_id, &self.command.client_message_id)
            && theirs != ours
        {
            return;
        }
        self.command = next;
        self.revision += 1;
    }
    /// To give `read_answered` when this read comes back.
    pub fn revision(&self) -> u64 {
        self.revision
    }
    /// What a read found. If anything newer has been heard since it was asked, that stands: it's older.
    pub fn read_answered(&mut self, asked_at: u64, next: Command) {
        if asked_at == self.revision {
            self.observe(next);
        }
    }
}

/// Whether trying again may help: the network, or the server for the moment. Otherwise the server has said no.
pub fn is_transient(status: Option<u16>) -> bool {
    match status {
        None | Some(408 | 429) => true,
        Some(code) => code >= 500,
    }
}

/// Whether a start's `POST` was definitely refused, so that nothing was started.
pub fn start_refused(status: Option<u16>) -> bool {
    matches!(status, Some(400 | 403 | 404 | 409 | 422))
}
