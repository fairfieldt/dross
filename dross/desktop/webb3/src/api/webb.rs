//! Webb, its Notes and Scouts: PARITY.md section 3 and `crates/server/src/webb.rs`.
use alloc::{string::{String, ToString}, vec::Vec};
use serde_json::Value;
use super::{flag, millis, number, optional, rows, text};

/// A Scout, one of Webb's child residents. `id` is its latest session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scout {
    pub id: String,
    pub name: String,
    pub title: Option<String>,
    pub machine_name: Option<String>,
    pub machine_display_name: Option<String>,
    pub state: String,
    pub live: bool,
    pub last_activity_at: Option<i64>,
    pub paused: bool,
    pub every_minutes: Option<i64>,
    pub next_run_at: Option<i64>,
}
impl Scout {
    pub fn parse(value: &Value) -> Option<Self> {
        Some(Self {
            id: value.get("id")?.as_str()?.to_string(),
            name: text(value, "name"),
            title: optional(value, "title"),
            machine_name: optional(value, "machineName"),
            machine_display_name: optional(value, "machineDisplayName"),
            state: text(value, "state"),
            live: flag(value, "live"),
            last_activity_at: millis(value, "lastActivityAt"),
            paused: flag(value, "paused"),
            every_minutes: value.get("everyMinutes").and_then(Value::as_i64),
            next_run_at: millis(value, "nextRunAt"),
        })
    }
}

/// The server's count of Webb's unread replies. A read names exactly the `up_to` it was given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebbUnread {
    pub session: String,
    pub count: i64,
    pub up_to: i64,
}
impl WebbUnread {
    /// `None` for no Webb session, or an answer that makes no sense.
    pub fn parse(value: &Value) -> Option<Self> {
        let session = value.get("session")?.as_str().filter(|s| !s.is_empty())?.to_string();
        let (count, up_to) = (value.get("count")?.as_i64()?, value.get("upTo")?.as_i64()?);
        (count >= 0 && up_to >= -1).then_some(Self { session, count, up_to })
    }
}

/// `GET /api/webb`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebbStatus {
    pub configured: bool,
    pub machine: Option<String>,
    pub online: bool,
    pub session: Option<String>,
    pub scouts: Vec<Scout>,
    pub calls: bool,
    pub unread: Option<WebbUnread>,
}
impl WebbStatus {
    pub fn parse(value: &Value) -> Self {
        Self {
            configured: flag(value, "configured"),
            machine: optional(value, "machine"),
            online: flag(value, "online"),
            session: optional(value, "session"),
            scouts: rows(value, "scouts").iter().filter_map(Scout::parse).collect(),
            calls: flag(value, "calls"),
            unread: value.get("unread").and_then(WebbUnread::parse),
        }
    }
}

/// A note. The list leaves out `content`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub path: String,
    pub version: i64,
    pub updated_at: i64,
    pub updated_by: String,
    pub content: Option<String>,
}
impl Note {
    pub fn parse(value: &Value) -> Option<Self> {
        Some(Self {
            path: value.get("path")?.as_str()?.to_string(),
            version: number(value, "version"),
            updated_at: number(value, "updatedAt"),
            updated_by: text(value, "updatedBy"),
            content: value.get("content").and_then(Value::as_str).map(str::to_string),
        })
    }
}

/// The kinds of internal action in Webb's thread, in the order Settings lists them.
pub const WEBB_CATEGORIES: [&str; 6] = ["tools", "thinking", "messages", "starts", "reports", "events"];

/// What Webb's thread shows (`GET /api/settings/webb`). A category that isn't named shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebbDisplay {
    pub internal: bool,
    pub hidden: Vec<String>,
}
impl WebbDisplay {
    pub fn parse(value: &Value) -> Self {
        let hidden = value.get("categories").and_then(Value::as_object).map_or(Vec::new(), |categories| {
            categories.iter().filter(|(_, on)| on.as_bool() == Some(false)).map(|(name, _)| name.to_string()).collect()
        });
        Self { internal: value.get("internal").and_then(Value::as_bool).unwrap_or(true), hidden }
    }
    pub fn shows(&self, category: &str) -> bool {
        self.internal && !self.hidden.iter().any(|name| name == category)
    }
}
