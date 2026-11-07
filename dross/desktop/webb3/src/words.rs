//! What `rules` values are called, in the catalog.
use alloc::format;
use crate::m;
use crate::api::ProposalRun;
use crate::files::{Size, size_of};
use crate::rules::{Age, Group, InboxKind, Outcome, TaskStatus, Told, UtcTime, utc_time};
use oscar_intl::{Intl, Msg};

pub fn group(group: Group) -> Msg {
    match group {
        Group::NeedsYou => m::needs_you(),
        Group::Working => m::working(),
        Group::Stopped => m::stopped(),
        Group::Done => m::done(),
        Group::Older => m::older_tasks(),
        Group::AgentCreated => m::agent_tasks(),
    }
}

/// `None` where there's nothing to say.
pub fn status(status: TaskStatus) -> Option<Msg> {
    Some(match status {
        TaskStatus::None => return None,
        TaskStatus::NeedsApproval => m::needs_approval(),
        TaskStatus::WaitingForYou => m::waiting_for_you(),
        TaskStatus::Error => m::task_error(),
        TaskStatus::WaitingUntil(ms) => m::waiting_until(clock(utc_time(ms)).as_str()),
        TaskStatus::Thinking => m::thinking(),
        TaskStatus::Responding => m::responding(),
        TaskStatus::WaitingForTask => m::waiting_for_task(),
        TaskStatus::Compacting => m::compacting(),
        TaskStatus::Working => m::working(),
        TaskStatus::WaitingOnTasks(count) => m::waiting_on_tasks(count),
        TaskStatus::BackgroundTasks(count) => m::background_tasks(count),
        TaskStatus::SubagentsRunning(count) => m::subagents_running(count),
        TaskStatus::Waiting => m::waiting(),
        TaskStatus::SubagentNeedsYou => m::subagent_needs_you(),
        TaskStatus::SubagentsWorking => m::subagents_working(),
    })
}

/// A time of day, labeled as UTC.
pub fn clock(time: UtcTime) -> alloc::string::String {
    format!("{:02}:{:02} UTC", time.hour, time.minute)
}

/// A date and time, labeled as UTC.
pub fn date_time(time: UtcTime) -> alloc::string::String {
    format!("{}-{:02}-{:02} {}", time.year, time.month, time.day, clock(time))
}

/// A harness's name, if it's one this client knows.
pub fn harness(harness: &str) -> Option<Msg> {
    match harness {
        "claude" => Some(m::tasks_harness_claude()),
        "codex" => Some(m::tasks_harness_codex()),
        "pi" => Some(m::tasks_harness_pi()),
        _ => None,
    }
}

/// Why a request failed, when what answered gave no reason. What's in front of the server turns a path away with a status alone, and says nothing about what's behind it.
pub fn no_reason(status: u16) -> Msg {
    let code = format!("{status}");
    if refused_in_front(status) { m::failure_not_allowed(code.as_str()) } else { m::failure_server(code.as_str()) }
}

/// Whether a status with no words is a refusal by what's in front of the server. Its own always come with words.
pub fn refused_in_front(status: u16) -> bool {
    matches!(status, 403 | 404 | 405)
}

/// How large a file is.
pub fn file_size(intl: &Intl, bytes: u64) -> Msg {
    let amount = |whole: u64, tenth: Option<u8>| match tenth {
        Some(tenth) => format!("{}.{tenth}", intl.number(whole as i64)),
        None => intl.number(whole as i64),
    };
    match size_of(bytes) {
        Size::Bytes(count) => m::files_size_bytes(count as i64),
        Size::Kb(whole, tenth) => m::files_size_kb(amount(whole, tenth).as_str()),
        Size::Mb(whole, tenth) => m::files_size_mb(amount(whole, tenth).as_str()),
        Size::Gb(whole, tenth) => m::files_size_gb(amount(whole, tenth).as_str()),
        Size::Tb(whole, tenth) => m::files_size_tb(amount(whole, tenth).as_str()),
    }
}

/// What a file is, when its name doesn't say. `kind` is the server's word.
pub fn file_kind(kind: &str) -> Msg {
    match kind {
        "image" => m::files_type_image(),
        "video" => m::files_type_video(),
        "audio" => m::files_type_audio(),
        "document" => m::files_type_document(),
        "text" => m::files_type_text(),
        "archive" => m::files_type_archive(),
        _ => m::files_type_file(),
    }
}

pub fn age(age: Age) -> Msg {
    match age {
        Age::Now => m::age_now(),
        Age::Minutes(count) => m::age_minutes(count),
        Age::Hours(count) => m::age_hours(count),
        Age::Days(count) => m::age_days(count),
        Age::On(time) => m::age_date(format!("{}-{:02}-{:02}", time.year, time.month, time.day).as_str()),
    }
}

pub fn item_kind(kind: InboxKind) -> Msg {
    match kind {
        InboxKind::Notification => m::notification(),
        InboxKind::Question => m::inbox_kind_question(),
        InboxKind::Approval => m::inbox_kind_approval(),
        InboxKind::Need => m::needs_you(),
        InboxKind::Message => m::message(),
    }
}

fn told(told: Told) -> Msg {
    match told {
        Told::Telling => m::inbox_told_telling(),
        Told::Queued => m::inbox_told_queued(),
        Told::Blocked => m::inbox_told_blocked(),
        Told::Delivered => m::inbox_told_delivered(),
        Told::Failed => m::inbox_told_failed(),
    }
}

/// How an item ended, and what became of telling its task, if that's to say.
pub fn outcome(outcome: Outcome) -> (Msg, Option<Msg>) {
    match outcome {
        Outcome::AnsweredInTask => (m::inbox_answered_in_task(), None),
        Outcome::Unread => (m::inbox_unread(), None),
        Outcome::Read => (m::inbox_read(), None),
        Outcome::CallDelivered => (m::inbox_call_delivered(), None),
        Outcome::Withdrawn => (m::inbox_withdrawn(), None),
        Outcome::CompletedByTask => (m::inbox_completed_by_task(), None),
        Outcome::Completed(state) => (m::inbox_completed(), state.map(told)),
        Outcome::Replied(state) => (m::inbox_replied(), state.map(told)),
        Outcome::Answered => (m::inbox_answered(), None),
        Outcome::Skipped => (m::inbox_skipped(), None),
        Outcome::Allowed => (m::inbox_allowed(), None),
        Outcome::Denied => (m::inbox_denied(), None),
        Outcome::Open => (m::inbox_open(), None),
    }
}

/// How running a proposal is going.
pub fn run_status(run: &ProposalRun) -> Msg {
    let task = run.task.as_ref().and_then(|task| task.number).map(|number| format!("#{number}"));
    match (run.state.as_str(), task) {
        ("queued", _) => m::proposal_waiting_for_machine(),
        ("sent" | "held", _) => m::proposal_sending(),
        ("accepted" | "applied", task) if run.kind == "start" => match task {
            Some(task) => m::proposal_started_task(task.as_str()),
            None => m::proposal_started_it(),
        },
        ("accepted" | "applied", Some(task)) => m::proposal_sent_to(task.as_str()),
        ("accepted" | "applied", None) => m::proposal_sent(),
        _ => match run.error.as_deref().filter(|why| !why.is_empty()) {
            Some(why) => m::proposal_not_delivered_why(why),
            None => m::proposal_not_delivered(),
        },
    }
}
