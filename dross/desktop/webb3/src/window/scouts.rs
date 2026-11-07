//! Scouts, under Webb: Webb's child residents, as a list. Opening one shows its task on the task's page. Pausing, resuming
//! and making Scouts are Webb's tools, and nothing here offers them. PARITY.md section 3.6.
use alloc::{collections::{BTreeMap, BTreeSet}, string::{String, ToString}, vec::Vec};
use super::{Shared, list::Row as ListEntry, tasks::UNREAD};
use crate::{
    api::{Scout, Session, WebbStatus},
    endpoints::{Answer, Api},
    m,
    net::{News, Request},
    route::Route,
    rules::{self, machine_color, status_color},
    webb_rules::{Every, harness_name, schedule, scout_matches},
    words,
};
use oscar_ui::{
    Backend, Event, Id, Key, Ui,
    widgets::{Column, ListRow, Mark, RichLine, TextArea},
};

pub(super) struct Scouts {
    filter: Id<TextArea>,
    filter_focused: bool,
    /// Each Scout's task, by its session. A Scout whose task couldn't be had has none, and still shows.
    tasks: BTreeMap<String, Session>,
    /// Those asked for, so as to ask once.
    asked: BTreeSet<String>,
}

impl Scouts {
    pub(super) fn build<B: Backend>(ui: &mut Ui<B>, above_list: Id<Column>) -> Self {
        let filter = ui.add(above_list, TextArea::field().label(m::scouts_filter()).placeholder(m::scouts_filter()));
        ui.report_focus(filter);
        ui.set_visible(filter, false);
        Self { filter, filter_focused: false, tasks: BTreeMap::new(), asked: BTreeSet::new() }
    }

    pub(super) fn show<B: Backend>(&mut self, ui: &mut Ui<B>, showing: bool) {
        ui.set_visible(self.filter, showing);
    }

    pub(super) fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        match event {
            Event::Changed(id) if id == self.filter => shared.list_stale = true,
            Event::FocusChanged(id, focused) if id == self.filter => self.filter_focused = focused,
            Event::UnhandledKey { key: Key::Escape, .. } if self.filter_focused && !self.filter_text(ui).is_empty() => {
                ui.update(self.filter, |filter, cx| filter.set_text(cx, ""));
                shared.list_stale = true;
            }
            _ => return false,
        }
        true
    }

    fn filter_text<B: Backend>(&self, ui: &Ui<B>) -> String {
        ui.get(self.filter).map_or(String::new(), |filter| filter.text())
    }

    /// The server said who the Scouts are. Asks for the task of each it hasn't heard of. Returns whether the one open has
    /// gone, which it says. Its task is still a task, with what's being written to it, so that stays on show if it's what
    /// was. Otherwise the section is left at its list.
    pub(super) fn status_came<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, status: &WebbStatus, showing: Option<&Route>, task: Option<&str>) -> bool {
        // Only what's on show needs them, and each comes to one request.
        if matches!(showing, Some(Route::Scouts(_))) {
            for scout in &status.scouts {
                if self.asked.insert(scout.id.clone()) {
                    shared.ask(Request::Api(Api::Session(scout.id.clone())));
                }
            }
        }
        if let Some(Route::Scouts(Some(name))) = showing
            && !status.scouts.iter().any(|scout| scout.name == *name || scout.id == *name)
        {
            shared.say(ui, m::scouts_gone(name.as_str()));
            match task {
                Some(task) => shared.go_to(Route::task(task)),
                None => shared.close_detail(Route::Scouts(None)),
            }
            return true;
        }
        false
    }

    /// A task's row came. Whether that means looking again at who the Scouts are: a new agent may be a new Scout.
    pub(super) fn session_event(&mut self, shared: &mut Shared, session: &Session, status: Option<&WebbStatus>, showing: bool) -> bool {
        let known = status.is_some_and(|status| status.scouts.iter().any(|scout| scout.id == session.id));
        if known {
            self.tasks.insert(session.id.clone(), session.clone());
            shared.list_stale = true;
        }
        !known && showing && session.is_agent()
    }

    pub(super) fn news(&mut self, shared: &mut Shared, news: &News) {
        match news {
            News::Answer(Answer::Session(session)) if self.asked.contains(&session.id) => {
                self.tasks.insert(session.id.clone(), session.clone());
                shared.list_stale = true;
            }
            // Everything may be out of date, so each is asked for again when it's next said to be a Scout.
            News::Stale => self.asked.clear(),
            _ => {}
        }
    }

    fn row<B: Backend>(&self, ui: &Ui<B>, shared: &Shared, scout: &Scout) -> ListEntry {
        let task = self.tasks.get(&scout.id);
        let name = scout.title.as_deref().filter(|title| !title.is_empty()).unwrap_or(&scout.name);
        let title = match task.map(|task| task.number).filter(|number| *number != 0) {
            Some(number) => format!("#{number} {name}"),
            None => name.to_string(),
        };
        let intl = ui.intl();
        let status = task.map(rules::task_status);
        let status_words = if scout.paused {
            intl.format(&m::scouts_paused())
        } else if let Some(status) = status {
            words::status(status).map_or(String::new(), |said| intl.format(&said))
        } else {
            scout.state.clone()
        };
        let color = task.filter(|_| !scout.paused).zip(status).map(|(task, status)| status_color(task, status));
        let machine = task.map(|task| task.machine.as_str()).filter(|machine| !machine.is_empty()).or(scout.machine_display_name.as_deref()).or(scout.machine_name.as_deref()).unwrap_or("");
        let every = schedule(scout.every_minutes).map(|every| match every {
            Every::Minutes(minutes) => intl.format(&m::scouts_every_minutes(minutes)),
            Every::Hours(hours) => intl.format(&m::scouts_every_hours(hours)),
        });
        let harness = task.and_then(|task| task.harness.as_deref()).map(harness_name);
        let cwd = task.map(|task| task.cwd.as_str());
        // What it's doing and where, each in its color, then the rest.
        let mut line = RichLine::new();
        let mut parts: Vec<(&str, Option<u32>)> = vec![(status_words.as_str(), color), (machine, task.map(|task| machine_color(task.machine_color.as_deref())))];
        parts.extend([harness, cwd, every.as_deref()].into_iter().flatten().map(|part| (part, None)));
        for (part, color) in parts.into_iter().filter(|(part, _)| !part.is_empty()) {
            if !line.text.is_empty() {
                line = line.push(" · ", None);
            }
            line = line.push(part, color);
        }
        let at = task.and_then(|task| task.last_activity_at).or(scout.last_activity_at);
        let age = rules::age(at, shared.now()).map_or(String::new(), |age| intl.format(&words::age(age)));
        let unread = task.is_some_and(|task| rules::unread(task, shared.store.seen(&task.id), shared.store.seen_since()));
        let route = Route::Scouts(Some(scout.name.clone()));
        let row = ListRow::item(route.to_hash(), title).detail(line);
        let row = if unread { row.mark(Mark::Dot(UNREAD)) } else { row };
        ListEntry::of(row, Some(route)).trailing(age)
    }

    /// The Scouts that match, or what to say if none do.
    pub(super) fn rows<B: Backend>(&self, ui: &Ui<B>, shared: &Shared, status: Option<&WebbStatus>) -> Vec<ListEntry> {
        let Some(status) = status else { return Vec::new() };
        let filter = self.filter_text(ui);
        let mut rows: Vec<ListEntry> = status
            .scouts
            .iter()
            .filter(|scout| scout_matches(scout, self.tasks.get(&scout.id).map(|task| task.number), &filter))
            .map(|scout| self.row(ui, shared, scout))
            .collect();
        if rows.is_empty() {
            let words = if !status.configured {
                m::webb_not_set_up()
            } else if status.scouts.is_empty() {
                m::scouts_empty()
            } else {
                m::scouts_no_match()
            };
            rows.push(ListEntry::message(ui.intl().format(&words)));
        }
        rows
    }
}
