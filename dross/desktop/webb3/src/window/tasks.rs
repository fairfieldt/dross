//! The Tasks section's list: what's in it comes from `rules`, whatever the server sent, so a live row that isn't one of
//! the user's tasks doesn't show.
use alloc::{collections::{BTreeMap, BTreeSet}, string::String, vec::Vec};
use super::{Shared, list::Row};
use crate::{
    api::Session,
    endpoints::{Answer, Api},
    net::{News, Request},
    route::Route,
    rules::{GROUPS, Hierarchy, belongs_under, unread},
    words,
};
use oscar_ui::{Backend, Event, Ui};

/// What the list remembers. The disclosures start closed and aren't kept.
#[derive(Default)]
pub(super) struct Tasks {
    /// The server's answers to what's under a task, by task.
    loaded: BTreeMap<String, Vec<Session>>,
    /// Those on their way.
    loading: BTreeSet<String>,
    /// Tasks opened by hand, and closed by hand, which beats opening for attention.
    expanded: BTreeSet<String>,
    collapsed: BTreeSet<String>,
    /// Tasks whose "Completed" is open.
    completed: BTreeSet<String>,
}

impl Tasks {
    pub(super) fn handle<B: Backend>(&mut self, _ui: &mut Ui<B>, _shared: &mut Shared, _event: Event) -> bool {
        false
    }

    pub(super) fn news<B: Backend>(&mut self, _ui: &mut Ui<B>, shared: &mut Shared, news: &News) {
        match news {
            // Each row under a task is as the stream last said, and goes where it now belongs.
            News::Session(session) => {
                for (parent, children) in &mut self.loaded {
                    children.retain(|child| child.id != session.id);
                    if belongs_under(session, parent) {
                        children.push(session.clone());
                    }
                }
            }
            // What the user opened stays up to date.
            News::Lists { .. } => {
                for parent in &self.expanded {
                    if self.loading.insert(parent.clone()) {
                        shared.ask(Request::Api(Api::Children(parent.clone())));
                    }
                }
            }
            News::Answer(Answer::Children { parent, sessions }) => {
                self.loading.remove(parent);
                self.loaded.insert(parent.clone(), sessions.clone());
            }
            News::ApiFailed { call: Api::Children(parent), .. } => {
                self.loading.remove(parent);
            }
            _ => {}
        }
    }

    pub(super) fn wake_at(&self) -> Option<u64> {
        None
    }
    pub(super) fn tick<B: Backend>(&mut self, _ui: &mut Ui<B>, _shared: &mut Shared, _now: u64) {}

    /// The groups that have anything in them, and each task with what's open under it. Asks about what's open under a
    /// task when it isn't known yet.
    pub(super) fn rows<B: Backend>(&mut self, ui: &Ui<B>, shared: &mut Shared, selected: Option<&str>) -> Vec<Row> {
        let now = shared.now().unwrap_or(0);
        let tree = Hierarchy::new(&shared.sessions, &self.loaded);
        let groups = tree.group(&shared.filter, selected, now);
        let mut rows = Vec::new();
        for group in GROUPS {
            let tasks = groups.of(group);
            if tasks.is_empty() {
                continue;
            }
            rows.push(Row::heading(ui.intl().format(&words::group(group))));
            for task in tasks {
                for entry in tree.rows(task, &self.expanded, &self.completed, selected, &self.collapsed) {
                    // The "Completed" disclosure needs what `List` will have for it.
                    let Some(session) = entry.session else { continue };
                    if entry.expanded && entry.child_count > 0 && !self.loaded.contains_key(&session.id) && self.loading.insert(session.id.clone()) {
                        shared.requests.push(Request::Api(Api::Children(session.id.clone())));
                    }
                    let machine = shared.machines.iter().find(|m| Some(&m.id) == session.machine_id.as_ref()).map_or(session.machine.as_str(), |m| m.name.as_str());
                    let status = words::status(entry.status).map(|status| ui.intl().format(&status));
                    let parts: Vec<&str> = [machine, session.project.as_str(), status.as_deref().unwrap_or("")].into_iter().filter(|part| !part.is_empty()).collect();
                    let dot = if unread(session, shared.store.seen(&session.id), shared.store.seen_since()) { "• " } else { "" };
                    let title = format!("{dot}{}", session.label());
                    rows.push(Row::item(title, parts.join(" · "), Route::task(&session.id)).at_depth(entry.depth));
                }
            }
        }
        rows
    }
}
