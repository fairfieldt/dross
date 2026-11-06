//! A task's model, effort, permissions and fast mode: what it runs with, and what changing them sends.
//! `web/src/Settings.tsx` and `windows/Webb.Core/TaskSettings.cs`. A model's name is for showing; commands use an offered id.
use alloc::{string::{String, ToString}, vec::Vec};
use crate::api::{AgentModels, Command, ModelInfo, Session};
use crate::endpoints::TaskOptions;
use serde_json::Value;

/// What a task runs with, as far as it's known.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub fast_mode: Option<bool>,
    pub permission_mode: Option<String>,
}

/// The list's id a model id stands for: itself, or for Claude the alias in its full name (`claude-opus-5-5` is `opus`).
/// One that's unknown comes back as given.
pub fn match_model(models: &AgentModels, id: Option<&str>) -> Option<String> {
    let id = id.filter(|id| !id.is_empty())?;
    if models.models.iter().any(|m| m.id == id) {
        return Some(id.to_string());
    }
    let resolved = |m: &&ModelInfo| m.resolved.as_deref().is_some_and(|r| r == id || id.strip_prefix(r).is_some_and(|rest| rest.starts_with('[')));
    if let Some(alias) = models.models.iter().find(resolved) {
        return Some(alias.id.clone());
    }
    let mut longest_first: Vec<&ModelInfo> = models.models.iter().collect();
    longest_first.sort_by_key(|m| core::cmp::Reverse(m.id.len()));
    Some(longest_first.iter().find(|m| id.contains(m.id.as_str())).map_or(id, |m| m.id.as_str()).to_string())
}

/// The model of this id, or the default if there's none: what a task with that setting runs.
pub fn model_info<'a>(models: &'a AgentModels, id: Option<&str>) -> Option<&'a ModelInfo> {
    let id = match_model(models, id).or_else(|| match_model(models, models.default_model.as_deref()))?;
    models.models.iter().find(|m| m.id == id)
}

/// The effort a new task runs this model at when none is named, if that's known. The agent's configured effort holds only
/// for its default model. Any other runs at its own default.
pub fn default_effort(models: &AgentModels, model: Option<&str>) -> Option<String> {
    let default_model = match_model(models, models.default_model.as_deref());
    let chosen = match_model(models, model).or_else(|| default_model.clone());
    let own = models.models.iter().find(|m| Some(&m.id) == chosen.as_ref()).and_then(|m| m.default_effort.clone());
    if chosen == default_model { models.default_effort.clone().or(own) } else { own }
}

/// The efforts this model takes, or all there are if it isn't known.
pub fn efforts_of(models: &AgentModels, model: Option<&str>) -> Vec<String> {
    if let Some(info) = model_info(models, model) {
        return info.efforts.clone();
    }
    let mut all: Vec<String> = Vec::new();
    for effort in models.models.iter().flat_map(|m| &m.efforts) {
        if !all.contains(effort) {
            all.push(effort.clone());
        }
    }
    all
}

/// What's chosen, and what the task has now: `configure` sends only what differs. A model without fast mode turns it off.
pub fn patch(models: &AgentModels, current: &Settings, chosen: &Settings, fast_available: bool) -> TaskOptions {
    let mut patch = TaskOptions::default();
    let before = match_model(models, current.model.as_deref());
    let wanted = chosen.model.as_deref().filter(|m| !m.is_empty());
    let default_id = match_model(models, models.default_model.as_deref());
    let info = models.models.iter().find(|m| Some(m.id.as_str()) == wanted.or(default_id.as_deref()));
    let changed_model = wanted != before.as_deref();
    if let (true, Some(_), Some(info)) = (changed_model, wanted, info) {
        patch.model = Some(info.id.clone());
    }
    if chosen.effort.as_deref().is_some_and(|e| !e.is_empty()) && chosen.effort != current.effort {
        patch.effort = chosen.effort.clone();
    }
    if chosen.permission_mode.as_deref().is_some_and(|p| models.permission_modes.iter().any(|m| m.id == p)) && chosen.permission_mode != current.permission_mode {
        patch.permission_mode = chosen.permission_mode.clone();
    }
    if fast_available {
        let fast = chosen.fast_mode.unwrap_or(false);
        if info.is_some_and(|m| m.supports_fast_mode) {
            if fast != current.fast_mode.unwrap_or(false) {
                patch.fast_mode = Some(fast);
            }
        } else if changed_model && info.is_some() {
            let had = models.models.iter().find(|m| Some(&m.id) == before.as_ref()).is_some_and(|m| m.supports_fast_mode);
            if current.fast_mode.is_some() || had {
                patch.fast_mode = Some(false);
            }
        }
    }
    patch
}

fn ext_text(session: &Session, key: &str) -> Option<String> {
    session.ext.get(key).and_then(Value::as_str).map(str::to_string)
}

/// The Codex preset an approval policy and sandbox make up.
fn codex_mode(approval: Option<&str>, sandbox: Option<&str>) -> Option<String> {
    let mode = match (approval?, sandbox?) {
        ("never", "danger-full-access") => "full-access",
        ("on-request", "workspace-write") => "auto",
        ("on-request", "read-only") => "read-only",
        _ => return None,
    };
    Some(mode.to_string())
}

/// What a task runs with: from its transcript, then what its commands have asked for since it last did anything, which its
/// transcript shows only once it does. `commands` are newest first.
pub fn session_settings(session: &Session, commands: &[Command]) -> Settings {
    let ext = &session.ext;
    let permission = if session.harness.as_deref() == Some("codex") {
        codex_mode(ext_text(session, "approvalPolicy").as_deref(), ext_text(session, "sandbox").as_deref())
    } else {
        ext_text(session, "permissionMode").map(|mode| if mode == "manual" { "default".to_string() } else { mode })
    };
    let mut settings = Settings {
        model: session.model.clone(),
        effort: ext_text(session, "effort").or_else(|| ext_text(session, "thinkingLevel")),
        fast_mode: ext.get("fastMode").and_then(Value::as_bool),
        permission_mode: permission,
    };
    let since = session.last_activity_at.unwrap_or(0);
    let fast_since = ext.get("fastModeAt").and_then(Value::as_i64).unwrap_or(since);
    for command in commands.iter().rev() {
        if matches!(command.state.as_str(), "failed" | "expired" | "canceled") {
            continue;
        }
        let payload = &command.payload;
        let text = |key: &str| payload.get(key).and_then(Value::as_str).filter(|v| !v.is_empty()).map(str::to_string);
        let fast = payload.get("fastMode").and_then(Value::as_bool);
        // What it was started with, until its transcript says.
        if command.kind == "startSession" {
            settings.model = settings.model.or_else(|| text("model"));
            settings.effort = settings.effort.or_else(|| text("effort"));
            settings.fast_mode = settings.fast_mode.or(fast);
            settings.permission_mode = settings.permission_mode.or_else(|| text("permissionMode"));
            continue;
        }
        if command.kind != "configure" {
            continue;
        }
        let at = command.created_at.unwrap_or(0);
        if at > since {
            settings.model = text("model").or(settings.model);
            settings.effort = text("effort").or(settings.effort);
            settings.permission_mode = text("permissionMode").or(settings.permission_mode);
        }
        if fast.is_some() && at > fast_since {
            settings.fast_mode = fast;
        }
    }
    settings
}
