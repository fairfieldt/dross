//! To-dos: `GET /api/actions` (`windows/Webb.Core/Models.cs`, `crates/server/src/register.rs`).
use alloc::{string::{String, ToString}, vec::Vec};
use serde_json::Value;
use super::{ActionTask, Handoff, ProposalRun, ProposalStart, millis, number, optional, rows, text, texts};

/// What a To-do can do next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TodoProposal {
    pub send_prompt: String,
    pub start_prompt: String,
    pub tasks: Vec<ActionTask>,
    pub start: Option<ProposalStart>,
    pub blocked_by: Vec<String>,
    pub last_run: Option<ProposalRun>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TodoItem {
    pub id: String,
    pub number: i64,
    /// How it's named, such as `A12`.
    pub reference: String,
    pub kind: String,
    pub title: String,
    pub details: String,
    pub project: String,
    pub priority: String,
    /// `open`, or closed as `done`, `dropped` or `duplicate`.
    pub status: String,
    pub origin: String,
    pub rationale: String,
    pub waiting_on: String,
    pub requested_by: String,
    pub handoff: Option<Handoff>,
    pub due_at: Option<i64>,
    pub owner: String,
    pub next_step: String,
    pub tasks: Vec<String>,
    pub blocked_by: Vec<String>,
    pub task_info: Vec<ActionTask>,
    pub evidence: Vec<Value>,
    pub history: Vec<Value>,
    pub duplicate_of: Option<String>,
    pub created_by: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub proposal: Option<TodoProposal>,
}
impl TodoItem {
    pub fn parse(value: &Value) -> Option<Self> {
        Some(Self {
            id: value.get("id")?.as_str()?.to_string(),
            number: number(value, "number"),
            reference: text(value, "ref"),
            kind: text(value, "kind"),
            title: text(value, "title"),
            details: text(value, "details"),
            project: text(value, "project"),
            priority: text(value, "priority"),
            status: text(value, "status"),
            origin: text(value, "origin"),
            rationale: text(value, "rationale"),
            waiting_on: text(value, "waitingOn"),
            requested_by: text(value, "requestedBy"),
            handoff: value.get("handoff").and_then(Handoff::parse),
            due_at: millis(value, "dueAt"),
            owner: text(value, "owner"),
            next_step: text(value, "nextStep"),
            tasks: texts(value, "tasks"),
            blocked_by: texts(value, "blockedBy"),
            task_info: rows(value, "taskInfo").iter().map(ActionTask::parse).collect(),
            evidence: rows(value, "evidence").to_vec(),
            history: rows(value, "history").to_vec(),
            duplicate_of: optional(value, "duplicateOf"),
            created_by: text(value, "createdBy"),
            created_at: number(value, "createdAt"),
            updated_at: number(value, "updatedAt"),
            proposal: value.get("proposal").filter(|p| p.is_object()).map(|p| TodoProposal {
                send_prompt: text(p, "sendPrompt"),
                start_prompt: text(p, "startPrompt"),
                tasks: rows(p, "tasks").iter().map(ActionTask::parse).collect(),
                start: p.get("start").filter(|s| s.is_object()).map(ProposalStart::parse),
                blocked_by: texts(p, "blockedBy"),
                last_run: p.get("lastRun").and_then(ProposalRun::parse),
            }),
        })
    }
    pub fn is_open(&self) -> bool {
        !matches!(self.status.as_str(), "done" | "dropped" | "duplicate")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TodoList {
    pub todos: Vec<TodoItem>,
    pub projects: Vec<String>,
}
impl TodoList {
    pub fn parse(value: &Value) -> Self {
        Self { todos: rows(value, "actions").iter().filter_map(TodoItem::parse).collect(), projects: texts(value, "projects") }
    }
}
