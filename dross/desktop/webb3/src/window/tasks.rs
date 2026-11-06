//! The Tasks section's list.
use alloc::{string::ToString, vec::Vec};
use super::{Shared, list::Row};
use crate::{api::{Lifecycle, Session}, m, net::News, route::Route};
use oscar_ui::{Backend, Event, Ui};

pub(super) struct Tasks {}

impl Tasks {
    pub(super) fn new() -> Self {
        Self {}
    }
    pub(super) fn handle<B: Backend>(&mut self, _ui: &mut Ui<B>, _shared: &mut Shared, _event: Event) -> bool {
        false
    }
    pub(super) fn news<B: Backend>(&mut self, _ui: &mut Ui<B>, _shared: &mut Shared, _news: &News) {}
    pub(super) fn wake_at(&self) -> Option<u64> {
        None
    }
    pub(super) fn tick<B: Backend>(&mut self, _ui: &mut Ui<B>, _shared: &mut Shared, _now: u64) {}

    pub(super) fn rows<B: Backend>(&self, ui: &Ui<B>, shared: &Shared) -> Vec<Row> {
        let mut rows = Vec::new();
        let mut sessions: Vec<&Session> = shared.sessions.iter().collect();
        sessions.sort_by(|a, b| a.lifecycle.cmp(&b.lifecycle).then(b.order().cmp(&a.order())));
        let mut group = None;
        for session in sessions {
            if group != Some(session.lifecycle) {
                group = Some(session.lifecycle);
                let name = match session.lifecycle {
                    Lifecycle::Waiting => m::needs_you(),
                    Lifecycle::Working => m::working(),
                    Lifecycle::Stopped => m::stopped(),
                    Lifecycle::Done => m::done(),
                };
                rows.push(Row::heading(ui.intl().format(&name)));
            }
            let detail = match (session.machine.as_str(), session.project.as_str()) {
                (machine, "") => machine.to_string(),
                (machine, project) => format!("{machine} · {project}"),
            };
            let unread = if session.reviewed { "" } else { "• " };
            rows.push(Row::item(format!("{unread}{}", session.label()), detail, Route::task(&session.id)));
        }
        rows
    }
}
