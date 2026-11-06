//! The server's settings, and the other pages' data: PARITY.md section 4.
use alloc::{string::String, vec::Vec};
use serde_json::Value;
use super::{flag, millis, number, optional, rows, text, texts};

/// Quiet hours and notification text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotifySettings {
    pub quiet_start: Option<String>,
    pub quiet_end: Option<String>,
    /// An IANA zone name. It's the only time zone this client hears of.
    pub timezone: String,
    pub delay_seconds: i64,
    /// `task`, `full` or `hidden`.
    pub preview: String,
}
impl NotifySettings {
    pub fn parse(value: &Value) -> Self {
        Self {
            quiet_start: optional(value, "quietStart"),
            quiet_end: optional(value, "quietEnd"),
            timezone: text(value, "timezone"),
            delay_seconds: number(value, "delaySeconds"),
            preview: match text(value, "preview") {
                preview if preview.is_empty() => String::from("task"),
                preview => preview,
            },
        }
    }
}

/// `GET /api/settings/calls`. Calls happen on the user's phone, but this says how.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallSettings {
    pub answerer: String,
    pub model: String,
    pub effort: String,
    pub fast_mode: bool,
    pub calls: bool,
    pub unavailable: Option<String>,
    pub efforts: Vec<String>,
    pub last_error: Option<(i64, String)>,
}
impl CallSettings {
    pub fn parse(value: &Value) -> Self {
        Self {
            answerer: text(value, "answerer"),
            model: text(value, "model"),
            effort: text(value, "effort"),
            fast_mode: flag(value, "fastMode"),
            calls: flag(value, "calls"),
            unavailable: optional(value, "unavailable"),
            efforts: texts(value, "efforts"),
            last_error: value.get("lastError").filter(|e| e.is_object()).map(|e| (number(e, "at"), text(e, "message"))),
        }
    }
}

/// One provider's stored credential, which the server never gives back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthKey {
    pub configured: bool,
    pub expires_at: Option<i64>,
    pub fallback_available: bool,
}
impl AuthKey {
    fn parse(value: &Value) -> Self {
        Self { configured: flag(value, "configured"), expires_at: millis(value, "expiresAt"), fallback_available: flag(value, "fallbackAvailable") }
    }
}

/// `GET /api/settings/auth-keys`. Changing one sends `owner_id` back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthKeys {
    pub owner_id: String,
    pub storage_available: bool,
    pub codex: AuthKey,
    pub claude: AuthKey,
    pub github: Option<AuthKey>,
}
impl AuthKeys {
    pub fn parse(value: &Value) -> Option<Self> {
        let owner_id = value.get("ownerId")?.as_str().filter(|o| !o.is_empty())?.into();
        Some(Self {
            owner_id,
            storage_available: flag(value, "storageAvailable"),
            codex: AuthKey::parse(value.get("codex")?),
            claude: AuthKey::parse(value.get("claude")?),
            github: value.get("github").filter(|g| g.is_object()).map(AuthKey::parse),
        })
    }
}

/// A device the server can notify.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub alerts: bool,
    pub calls: bool,
    pub last_seen_at: Option<i64>,
    pub failures: i64,
    pub live: bool,
    pub permission: Option<String>,
    pub app_version: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceList {
    pub devices: Vec<Device>,
    /// Whether notifications are set up on the server.
    pub sending: bool,
}
impl DeviceList {
    pub fn parse(value: &Value) -> Self {
        Self {
            devices: rows(value, "devices")
                .iter()
                .filter_map(|d| {
                    Some(Device {
                        id: d.get("id")?.as_str()?.into(),
                        name: text(d, "name"),
                        platform: text(d, "platform"),
                        alerts: flag(d, "alerts"),
                        calls: flag(d, "calls"),
                        last_seen_at: millis(d, "lastSeenAt"),
                        failures: number(d, "failures"),
                        live: flag(d, "live"),
                        permission: optional(d, "permission"),
                        app_version: optional(d, "appVersion"),
                    })
                })
                .collect(),
            sending: flag(value, "sending"),
        }
    }
}

/// Something that can reach the server over MCP.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpGrant {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub scope: String,
    pub created_at: Option<i64>,
    pub last_used_at: Option<i64>,
}

/// `GET /api/mcp`, for the Connect page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpInfo {
    pub url: String,
    pub public: bool,
    pub instructions: String,
    pub grants: Vec<McpGrant>,
}
impl McpInfo {
    pub fn parse(value: &Value) -> Self {
        Self {
            url: text(value, "mcpUrl"),
            public: flag(value, "public"),
            instructions: text(value, "instructions"),
            grants: rows(value, "grants")
                .iter()
                .filter_map(|g| {
                    Some(McpGrant {
                        id: g.get("id")?.as_str()?.into(),
                        name: text(g, "name"),
                        kind: text(g, "kind"),
                        scope: text(g, "scope"),
                        created_at: millis(g, "createdAt"),
                        last_used_at: millis(g, "lastUsedAt"),
                    })
                })
                .collect(),
        }
    }
}

/// How long a presence report lasts, in seconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PresenceTiming {
    pub heartbeat: i64,
    pub ttl: i64,
}
impl PresenceTiming {
    pub fn parse(value: &Value) -> Self {
        let or = |key: &str, otherwise: i64| value.get(key).and_then(Value::as_i64).unwrap_or(otherwise);
        Self { heartbeat: or("heartbeat", 30), ttl: or("ttl", 75) }
    }
}
