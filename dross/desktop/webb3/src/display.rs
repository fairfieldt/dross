//! What Webb's thread shows of its internal actions (Settings > Webb), as the web client's `webbDisplay.ts` has it. Hidden
//! items stay in the transcript and come back when their category is turned on again. The user's messages, Webb's replies,
//! what it says to the user, calls, answers, approvals, errors and failed or held actions always show.
use alloc::{string::String, vec::Vec};
use crate::api::{Item, ItemBody, Part, Session, ToolCall, WebbDisplay};
use crate::tags::{self, Segment, Source};
use serde_json::Value;

/// `tools`, `thinking`, `messages`, `starts`, `reports` or `events`, as `GET /api/settings/webb` has them.
pub type Category = &'static str;

const STARTS: [&str; 8] = ["spawn_agent", "retry_start", "stop_task", "create_scout", "update_scout", "pause_scout", "resume_scout", "remove_scout"];
const MESSAGES: [&str; 2] = ["send_message", "post"];
/// Webb talking to the user: never internal.
const TO_USER: [&str; 4] = ["message_user", "ask_user", "say", "call_user"];
const EVENTS: [&str; 4] = ["webb3-wake", "webb3-heartbeat", "webb3-review", "webb3-todo-due"];
const FROM_TASKS: [&str; 4] = ["webb3-message", "webb3-task", "cross-session-message", "agent-message"];
/// A report the user may need to act on.
const URGENT: [&str; 3] = ["failed", "needs_approval", "needs_input"];

/// Whether this is Webb's own thread, which is narrower than being an agent.
pub fn is_webb(session: &Session) -> bool {
    session.ext.pointer("/agent/name").and_then(Value::as_str) == Some("webb")
}

fn tool_category(call: &ToolCall) -> Option<Category> {
    if call.is_next_step() || call.kind == "ask" || call.name == "SendUserFile" {
        return None;
    }
    let name = call.webb3_tool();
    if name.is_some_and(|n| TO_USER.contains(&n)) {
        return None;
    }
    let held = call.data.get("status").and_then(Value::as_str) == Some("held");
    let failed = matches!(call.status.as_str(), "failed" | "declined") || held;
    if name.is_some_and(|n| STARTS.contains(&n)) {
        return (!failed).then_some("starts");
    }
    if name.is_some_and(|n| MESSAGES.contains(&n)) {
        return (!failed).then_some("messages");
    }
    Some("tools")
}

/// An item's category, or `None` for one that always shows.
pub fn item_category(item: &Item) -> Option<Category> {
    match &item.body {
        ItemBody::Reasoning { .. } => Some("thinking"),
        ItemBody::Tool(call) => tool_category(call),
        ItemBody::User(message) => {
            let words: String = message.parts.iter().filter_map(|p| if let Part::Text(t) = p { Some(t.as_str()) } else { None }).collect();
            let files = message.parts.iter().any(|p| !matches!(p, Part::Text(_)));
            text_category(&words, files, message.sender.is_some())
        }
        _ => None,
    }
}

/// The category of a message delivered into the thread, from its text. Anything with the user's own words or attachments
/// always shows. `from_webb3` is whether webb3 wrote it.
pub fn text_category(text: &str, files: bool, from_webb3: bool) -> Option<Category> {
    if files {
        return None;
    }
    let list = tags::segments(text, Source { webb3: from_webb3, harness: true, ..Source::default() });
    if list.iter().any(|s| matches!(s, Segment::Text(t) if !t.trim().is_empty())) {
        return None;
    }
    let tags: Vec<&tags::Tag> = list.iter().filter_map(|s| if let Segment::Tag(t) = s { Some(t) } else { None }).filter(|t| t.name != "webb3-note").collect();
    let first = tags.first()?;
    let name = first.name.as_str();
    if name == "webb3-task-notification" {
        return (!URGENT.contains(&first.attr("status").unwrap_or(""))).then_some("reports");
    }
    if name == "webb3-scout-report" {
        return Some("reports");
    }
    if EVENTS.contains(&name) {
        return Some("events");
    }
    if FROM_TASKS.contains(&name) || (name == "webb3-post" && first.attr("kind") != Some("user")) {
        return Some("messages");
    }
    None
}

/// Whether this display hides things in this category.
pub fn hides(display: Option<&WebbDisplay>, category: Option<Category>) -> bool {
    match (display, category) {
        (Some(display), Some(category)) => !display.shows(category),
        _ => false,
    }
}
