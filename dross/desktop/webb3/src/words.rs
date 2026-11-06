//! What `rules` values are called, in the catalog.
use alloc::format;
use crate::m;
use crate::rules::{Age, Group, TaskStatus, UtcTime, utc_time};
use oscar_intl::Msg;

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

pub fn age(age: Age) -> Msg {
    match age {
        Age::Now => m::age_now(),
        Age::Minutes(count) => m::age_minutes(count),
        Age::Hours(count) => m::age_hours(count),
        Age::Days(count) => m::age_days(count),
        Age::On(time) => m::age_date(format!("{}-{:02}-{:02}", time.year, time.month, time.day).as_str()),
    }
}
