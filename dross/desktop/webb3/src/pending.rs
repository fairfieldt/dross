//! Messages on their way, as the web client's `pending.ts` and the send rows of `SessionView.tsx` have them. The server
//! marks a send applied once its message is in the transcript. Until that arrives, a message with the send's id, or else
//! the same text and attachments, from around when it was sent and not already another send's, is its copy. The same words
//! sent twice stay two sends. Nothing here uses the UI: a row says what's so, and `transcript` says it.
use alloc::{collections::BTreeSet, string::String, vec::Vec};
use crate::api::{Command, Item, ItemBody, Said, Session};
use crate::tags;

const OPEN: [&str; 6] = ["queued", "sent", "accepted", "held", "failed", "expired"];
/// A minute of slack for the clocks of the server and the agent's machine.
const CLOCK_SLACK: i64 = 60_000;

/// A user message in the thread, as `waiting_sends` matches it.
#[derive(Clone, Debug)]
pub struct Shown<'a> {
    pub id: &'a str,
    pub said: Said,
    pub client_id: Option<&'a str>,
    pub merged_ids: &'a [String],
    pub created_at: Option<i64>,
}

/// The messages among these items, which is what a send may have become. A `/command` shows as a notice, and counts too.
pub fn shown_messages<'a>(items: impl Iterator<Item = &'a Item>, commands: &[Command], harness: Option<&str>) -> Vec<Shown<'a>> {
    let mut out = Vec::new();
    for item in items {
        match &item.body {
            ItemBody::User(message) => out.push(Shown {
                id: &item.id,
                said: message.said.clone(),
                client_id: message.client_id.as_deref(),
                merged_ids: &message.merged_ids,
                created_at: item.created_at,
            }),
            ItemBody::Notice { text, code, .. } if code == "command" => {
                if let Some(line) = tags::command_line(text) {
                    let identified = harness == Some("claude") && commands.iter().any(|c| c.client_message_id.as_deref() == Some(&item.id));
                    out.push(Shown {
                        id: &item.id,
                        said: Said { text: line, ..Said::default() },
                        client_id: identified.then_some(item.id.as_str()),
                        merged_ids: &[],
                        created_at: item.created_at,
                    });
                }
            }
            _ => {}
        }
    }
    out
}

/// The server's rule (`project.rs` `Said::delivers`).
fn delivers(shown: &Said, sent: &Said) -> bool {
    if shown.text != sent.text {
        return false;
    }
    if (shown.blobs.is_empty() && shown.copies == 0) || sent.blobs.is_empty() {
        return !shown.text.is_empty();
    }
    if shown.blobs.len() + shown.copies != sent.blobs.len() {
        return false;
    }
    let mut left = sent.blobs.clone();
    shown.blobs.iter().all(|blob| match left.iter().position(|b| b == blob) {
        Some(at) => {
            left.remove(at);
            true
        }
        None => false,
    })
}

/// The sends still to show below the thread, oldest first.
pub fn waiting_sends<'a>(commands: &'a [Command], messages: &[Shown<'_>]) -> Vec<&'a Command> {
    let taken: BTreeSet<&str> = commands.iter().filter_map(|c| c.result_item_id.as_deref()).collect();
    let mut sends: Vec<&Command> = commands.iter().filter(|c| c.kind == "send" && OPEN.contains(&c.state.as_str())).collect();
    sends.sort_by_key(|c| c.created_at.unwrap_or(0));
    // A message may identify its original send and several merged sends.
    let identified: BTreeSet<&str> = messages.iter().flat_map(|m| m.client_id.into_iter().chain(m.merged_ids.iter().map(String::as_str))).collect();
    // Explicit identity wins, even when a retry also owns the result. Such items can't be text-only evidence of another send.
    let mut free: Vec<&Shown> = messages.iter().filter(|m| !taken.contains(m.id) && m.client_id.is_none() && m.merged_ids.is_empty()).collect();
    sends.retain(|c| c.state == "held" || !c.client_message_id.as_deref().is_some_and(|id| identified.contains(id)));
    sends.retain(|c| {
        // Never dispatched: matching text can't prove delivery.
        if c.state == "held" {
            return true;
        }
        let sent = Said::of(c.content());
        let at = c.created_at.unwrap_or(0);
        match free.iter().position(|m| m.created_at.is_none_or(|shown| shown >= at - CLOCK_SLACK) && delivers(&m.said, &sent)) {
            Some(found) => {
                free.remove(found);
                false
            }
            None => true,
        }
    });
    sends
}

/// Another agent sent it: a task's message, or a started task's report, from the command's `sender`, never its text. Not
/// the user's own sends, what webb3 delivers on their behalf, webb3's events or a VM's prompt.
pub fn from_agent(command: &Command) -> bool {
    command.sender.as_deref().is_some_and(|s| !s.is_empty() && s != "webb3" && s != "vm" && s != "notice:apple-crash")
}

/// The waiting sends the thread shows. Another agent's message shows once delivered, as its item; while it waits it isn't
/// shown, unless it failed.
pub fn shown_waiting(waiting: Vec<&Command>) -> Vec<&Command> {
    waiting.into_iter().filter(|c| !from_agent(c) || matches!(c.state.as_str(), "failed" | "expired" | "held")).collect()
}

/// What's so of a send, the first of these that fits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SendStatus {
    /// Failed, expired or held, with the server's words.
    NotDelivered(Option<String>),
    Unsending,
    /// With the server's words, if any.
    CouldntUnsend(Option<String>),
    Error(String),
    SendNowFailed(Option<String>),
    QueuedForCompaction,
    WaitingForCodex,
    QueuedForStep,
    Sending,
}

/// One send's row: what it says, and what can be done to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SendRow {
    pub status: SendStatus,
    pub send_now: bool,
    pub unsend: bool,
    pub dismiss: bool,
    pub cancel_delivery: bool,
}

fn in_flight(state: &str) -> bool {
    matches!(state, "queued" | "sent" | "accepted")
}
fn failed(state: &str) -> bool {
    matches!(state, "failed" | "expired")
}
fn names(command: &Command, key: &str, client_id: &str) -> bool {
    command.payload.get(key).and_then(serde_json::Value::as_str) == Some(client_id)
}

/// `unsend_error` is what went wrong asking to unsend it, if the request itself failed: `Some("")` says nothing more.
pub fn send_row(send: &Command, commands: &[Command], session: &Session, unsend_error: Option<&str>) -> SendRow {
    let id = send.client_message_id.as_deref().unwrap_or("");
    let can = session.control.can;
    let is_failed = failed(&send.state);
    let held = send.state == "held";
    let waiting = send.state == "accepted" && session.state == "running";
    let now = commands.iter().find(|k| k.kind == "interrupt" && names(k, "sendNow", id));
    let now_failed = now.is_some_and(|k| failed(&k.state));
    let un = commands.iter().find(|k| k.kind == "unsend" && names(k, "messageId", id));
    let unsending = un.is_some_and(|k| in_flight(&k.state));
    let un_error = match un {
        Some(k) if failed(&k.state) => Some(k.error.clone().unwrap_or_default()),
        _ => unsend_error.map(String::from),
    };
    let quiet = |words: Option<String>| words.filter(|w| !w.is_empty());
    let status = if is_failed || held {
        SendStatus::NotDelivered(quiet(send.error.clone()))
    } else if unsending {
        SendStatus::Unsending
    } else if let Some(words) = un_error {
        SendStatus::CouldntUnsend(quiet(Some(words)))
    } else if let Some(error) = quiet(send.error.clone()) {
        SendStatus::Error(error)
    } else if waiting && now_failed {
        SendStatus::SendNowFailed(quiet(now.and_then(|k| k.error.clone())))
    } else if waiting && session.activity.as_deref() == Some("compacting") {
        SendStatus::QueuedForCompaction
    } else if waiting && now.is_none() {
        if session.harness.as_deref() == Some("codex") && send.payload.get("delivery").and_then(serde_json::Value::as_str) != Some("queue") {
            SendStatus::WaitingForCodex
        } else {
            SendStatus::QueuedForStep
        }
    } else {
        SendStatus::Sending
    };
    SendRow {
        status,
        send_now: waiting && !unsending && (now.is_none() || now_failed) && can.send_now,
        unsend: !unsending && (send.state == "queued" || (waiting && can.unsend && un.is_none())),
        dismiss: is_failed && !unsending,
        cancel_delivery: held,
    }
}

/// The attachments a send has, as parts of a message. Its pictures show by name until they're shown as its item.
pub fn attachment_count(send: &Command) -> usize {
    send.content().iter().filter(|part| matches!(part.get("type").and_then(serde_json::Value::as_str), Some("image" | "file"))).count()
}

/// Whether a Stop is still on its way. An acknowledged Stop is final for some harnesses, and an idle or ended task or a
/// confirmed later message supersedes an old one.
pub fn stop_pending(session: &Session, commands: &[Command], stop: &Command) -> bool {
    matches!(stop.state.as_str(), "queued" | "sent")
        && matches!(session.state.as_str(), "running" | "awaitingApproval" | "awaitingInput")
        && !commands.iter().any(|c| c.kind == "send" && c.state == "applied" && c.created_at > stop.created_at)
}
