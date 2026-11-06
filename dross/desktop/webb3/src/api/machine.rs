//! Machines, and what can be run on each: `windows/Webb.Core/Models.cs`, `crates/server/src/api.rs`.
use alloc::{collections::BTreeMap, string::{String, ToString}, vec::Vec};
use serde_json::Value;
use super::{flag, millis, number, optional, rows, text, texts};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelInfo {
    pub id: String,
    pub name: Option<String>,
    pub resolved: Option<String>,
    pub efforts: Vec<String>,
    pub default_effort: Option<String>,
    pub supports_fast_mode: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionMode {
    pub id: String,
    pub name: String,
}

/// What one harness on a machine offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentModels {
    pub models: Vec<ModelInfo>,
    pub default_model: Option<String>,
    pub default_effort: Option<String>,
    pub permission_modes: Vec<PermissionMode>,
    pub default_permission_mode: Option<String>,
    pub default_fast_mode: Option<bool>,
}
impl AgentModels {
    pub fn parse(value: &Value) -> Self {
        Self {
            models: rows(value, "models")
                .iter()
                .filter_map(|m| {
                    Some(ModelInfo {
                        id: m.get("id")?.as_str()?.to_string(),
                        name: optional(m, "name"),
                        resolved: optional(m, "resolved"),
                        efforts: texts(m, "efforts"),
                        default_effort: optional(m, "defaultEffort"),
                        supports_fast_mode: flag(m, "supportsFastMode"),
                    })
                })
                .collect(),
            default_model: optional(value, "defaultModel"),
            default_effort: optional(value, "defaultEffort"),
            permission_modes: rows(value, "permissionModes")
                .iter()
                .filter_map(|m| Some(PermissionMode { id: m.get("id")?.as_str()?.to_string(), name: text(m, "name") }))
                .collect(),
            default_permission_mode: optional(value, "defaultPermissionMode"),
            default_fast_mode: value.get("defaultFastMode").and_then(Value::as_bool),
        }
    }
}

/// The VM a machine is, for a task on one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vm {
    pub host: Option<String>,
    pub state: String,
    pub terminate: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Machine {
    pub id: String,
    /// What the user calls it: its display name, or else its registered name.
    pub name: String,
    pub registered_name: String,
    pub display_name: Option<String>,
    pub os: Option<String>,
    pub daemon_version: Option<String>,
    pub online: bool,
    pub last_seen_at: Option<i64>,
    pub color: Option<String>,
    pub default_hidden: bool,
    pub vm: Option<Vm>,
    /// The harnesses it has, each with its version.
    pub harnesses: BTreeMap<String, String>,
    /// What each harness offers.
    pub models: BTreeMap<String, AgentModels>,
}
impl Machine {
    pub fn parse(value: &Value) -> Option<Self> {
        let registered_name = text(value, "name");
        let display_name = optional(value, "displayName");
        Some(Self {
            id: value.get("id")?.as_str()?.to_string(),
            name: display_name.clone().filter(|name| !name.is_empty()).unwrap_or_else(|| registered_name.clone()),
            registered_name,
            display_name,
            os: optional(value, "os"),
            daemon_version: optional(value, "daemonVersion"),
            online: flag(value, "connected"),
            last_seen_at: millis(value, "lastSeenAt"),
            color: optional(value, "color"),
            default_hidden: flag(value, "defaultHidden"),
            vm: value.get("vm").filter(|v| v.is_object()).map(|v| Vm {
                host: optional(v, "host"),
                state: text(v, "state"),
                terminate: flag(v, "terminate"),
                error: optional(v, "error"),
            }),
            harnesses: value.get("harnesses").and_then(Value::as_object).map_or(BTreeMap::new(), |m| {
                m.iter().map(|(name, version)| (name.clone(), version.as_str().unwrap_or("").to_string())).collect()
            }),
            models: value.get("models").and_then(Value::as_object).map_or(BTreeMap::new(), |m| {
                m.iter().map(|(name, offered)| (name.clone(), AgentModels::parse(offered))).collect()
            }),
        })
    }
}

/// A machine asking to be added.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineRequest {
    pub code: String,
    pub name: String,
    pub os: Option<String>,
    pub arch: Option<String>,
    pub state: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub replaces: bool,
}
impl MachineRequest {
    pub fn parse(value: &Value) -> Option<Self> {
        Some(Self {
            code: value.get("code")?.as_str()?.to_string(),
            name: text(value, "name"),
            os: optional(value, "os"),
            arch: optional(value, "arch"),
            state: text(value, "state"),
            created_at: number(value, "createdAt"),
            expires_at: number(value, "expiresAt"),
            replaces: flag(value, "replaces"),
        })
    }
}

/// `GET /api/machines/{id}/dirs`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskDirs {
    pub path: String,
    pub dirs: Vec<String>,
}
impl TaskDirs {
    pub fn parse(value: &Value) -> Self {
        Self { path: text(value, "path"), dirs: texts(value, "dirs") }
    }
}

/// The recent folders on a machine: names, or objects with a `path`.
pub fn folders(value: &Value) -> Vec<String> {
    rows(value, "folders")
        .iter()
        .filter_map(|f| f.as_str().map(str::to_string).or_else(|| f.get("path")?.as_str().map(str::to_string)))
        .collect()
}
