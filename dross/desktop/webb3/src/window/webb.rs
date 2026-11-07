//! The Webb section, with Notes and Scouts under it: PARITY.md section 3. Webb is the user's one resident agent, and its
//! section is its conversation, or what's stopping there being one. This keeps what `GET /api/webb` says and the unread
//! count, and leaves each list and what it opens to `notes` and `scouts`.
use alloc::{string::{String, ToString}, vec::Vec};
use super::{Shared, list::Row as ListEntry, notes::Notes, scouts::Scouts};
use crate::{
    api::WebbStatus,
    display::is_webb,
    endpoints::{Answer, Api},
    m,
    net::{News, Request},
    route::Route,
    webb_rules::UnreadCount,
};
use oscar_ui::{
    Backend, Event, Id, Ui,
    widgets::{Button, Column, Label, Row, Stack},
};

/// How long after asking for Webb to start to look again.
const START_WAIT: u64 = 1_000_000_000;

// What's in its page, in the order they're added to the stack.
const SHOW_NOTHING: usize = 0;
const SHOW_STATE: usize = 1;
const SHOW_NOTE: usize = 2;

pub(super) struct Webb {
    above_list: Id<Column>,
    pages: Id<Stack>,
    state: Id<Label>,
    action: Id<Button>,
    /// What the server last said, with what it couldn't say if it couldn't.
    status: Option<WebbStatus>,
    failed: Option<String>,
    /// A look is on its way, and whether another is wanted after it.
    loading: bool,
    again: bool,
    /// Asked to start, and not yet seen what came of it.
    starting: bool,
    look_at: Option<u64>,
    /// The place on show, if it's in this section.
    showing: Option<Route>,
    unread: UnreadCount,
    notes: Notes,
    scouts: Scouts,
}

impl Webb {
    /// Whether links here open this section. Until then they're copied.
    pub(super) const READY: bool = true;

    /// Adds the section's page, and what it puts over the list beside it, which shows only while it's the one on show.
    pub(super) fn build<B: Backend>(ui: &mut Ui<B>, pages: Id<Stack>, above_list: Id<Column>) -> Self {
        let own = ui.add(pages, Stack::new());
        ui.add(own, Column::new());
        let states = ui.add(own, Column::new().padding(16).gap(12));
        let state = ui.add(states, Label::plain(""));
        let row = ui.add(states, Row::new());
        let action = ui.add(row, Button::new(m::webb_start()));
        let notes = Notes::build(ui, own, above_list);
        let scouts = Scouts::build(ui, above_list);
        ui.set_visible(above_list, false);
        Self {
            above_list,
            pages: own,
            state,
            action,
            status: None,
            failed: None,
            loading: false,
            again: false,
            starting: false,
            look_at: None,
            showing: None,
            unread: UnreadCount::default(),
            notes,
            scouts,
        }
    }

    /// How many of Webb's replies haven't been read, for its place in the sidebar.
    pub(super) fn unread_count(&self) -> usize {
        self.unread.count().max(0) as usize
    }

    /// The task this route shows. Nothing, for what shows here or isn't known yet.
    pub(super) fn task_of(&self, route: &Route) -> Option<&str> {
        let status = self.status.as_ref()?;
        match route {
            Route::Webb(_) => status.session.as_deref(),
            Route::Scouts(Some(name)) => status.scouts.iter().find(|scout| scout.name == *name || scout.id == *name).map(|scout| scout.id.as_str()),
            _ => None,
        }
    }

    /// A link to Webb's own session goes to the Webb tab: it would open in two places otherwise, and the read marker
    /// would never move.
    pub(super) fn redirect(&self, route: &Route) -> Option<Route> {
        match route {
            Route::Task { id, item } if self.is_chat(id) => Some(Route::Webb(item.clone())),
            _ => None,
        }
    }

    fn is_chat(&self, id: &str) -> bool {
        self.status.as_ref().and_then(|status| status.session.as_deref()) == Some(id)
    }

    /// Asks what the server says of Webb, once at a time.
    fn look(&mut self, shared: &mut Shared) {
        if self.loading {
            self.again = true;
        } else {
            self.loading = true;
            shared.ask(Request::Api(Api::Webb));
        }
    }

    fn count_asks(shared: &mut Shared, next: Option<Api>) {
        if let Some(call) = next {
            shared.ask(Request::Api(call));
        }
    }

    /// `route` has become the place on show, in this section or not.
    pub(super) fn show<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, route: &Route) {
        let entered = self.showing.is_none();
        let ours = matches!(route, Route::Webb(_) | Route::Notes(_) | Route::Scouts(_));
        self.showing = ours.then(|| route.clone());
        self.notes.show(ui, shared, match route {
            Route::Notes(path) => Some(path.as_deref()),
            _ => None,
        });
        self.scouts.show(ui, matches!(route, Route::Scouts(_)));
        ui.set_visible(self.above_list, matches!(route, Route::Notes(_) | Route::Scouts(_)));
        if !ours {
            return;
        }
        if entered && !matches!(route, Route::Notes(_)) {
            self.look(shared);
        }
        self.show_page(ui);
    }

    /// Fills the section's own page, for a place that shows it.
    fn show_page<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let page = match &self.showing {
            Some(Route::Webb(_)) => SHOW_STATE,
            Some(Route::Notes(Some(_))) => SHOW_NOTE,
            _ => SHOW_NOTHING,
        };
        ui.update(self.pages, |pages, _| pages.show(page));
        // What's stopping there being a chat. Before the server has said, there's only what went wrong asking.
        let retry = self.status.is_none() && self.failed.is_some();
        let words = match &self.status {
            Some(status) if !status.configured => Some(m::webb_not_set_up()),
            Some(status) if !status.online => Some(m::webb_offline()),
            Some(_) => Some(m::webb_ready()),
            None => None,
        };
        let start = self.status.as_ref().is_some_and(|status| status.configured && status.online);
        let failed = self.failed.clone().filter(|_| retry).unwrap_or_else(|| if self.loading && self.status.is_none() { ui.intl().format(&m::files_loading()) } else { String::new() });
        ui.update(self.state, |state, _| match words {
            Some(words) => state.set_message(words),
            None => state.set_plain(failed),
        });
        ui.set_visible(self.action, start || retry);
        ui.set_enabled(self.action, !self.starting);
        ui.update(self.action, |button, _| button.set_message(if retry { m::webb_try_again() } else { m::webb_start() }));
    }

    /// Whether the event was this section's.
    pub(super) fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        if self.notes.handle(ui, shared, event) || self.scouts.handle(ui, shared, event) {
            return true;
        }
        match event {
            Event::Activated(id) if id == self.action => {
                if self.status.is_none() {
                    self.failed = None;
                    self.look(shared);
                    self.show_page(ui);
                } else if !self.starting {
                    self.starting = true;
                    shared.say_plain(ui, "");
                    shared.ask(Request::Api(Api::StartWebb));
                    self.show_page(ui);
                }
                true
            }
            _ => false,
        }
    }

    pub(super) fn news<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, news: &News) {
        let now = ui.backend().now();
        match news {
            News::Stale => {
                self.look(shared);
                Self::count_asks(shared, self.unread.refresh(now));
            }
            // Its machine may have come or gone, which is what this is about while there's no chat. Others that say this
            // cost one small look.
            News::Changed => {
                let waiting = self.status.as_ref().is_none_or(|status| status.session.is_none());
                if waiting || matches!(self.showing, Some(Route::Scouts(_))) {
                    self.look(shared);
                }
                Self::count_asks(shared, self.unread.refresh(now));
            }
            News::Settings(key) if key == "webb-read" => Self::count_asks(shared, self.unread.refresh(now)),
            News::Session(session) => {
                Self::count_asks(shared, self.unread.session_event(&session.id, now));
                let started = is_webb(session) && !self.is_chat(&session.id);
                let waiting = self.status.as_ref().is_some_and(|status| status.session.is_none()) && matches!(self.showing, Some(Route::Webb(_)));
                let scout = self.scouts.session_event(shared, session, self.status.as_ref(), matches!(self.showing, Some(Route::Scouts(_))));
                if started || waiting || scout {
                    self.look(shared);
                }
            }
            News::Answer(Answer::Webb(status)) => self.status_came(ui, shared, status.clone()),
            News::ApiFailed { call: Api::Webb, why, .. } => {
                self.loading = false;
                self.starting = false;
                self.failed = Some(why.clone());
                if core::mem::take(&mut self.again) {
                    self.look(shared);
                }
                self.show_page(ui);
            }
            News::Answer(Answer::WebbUnread(unread)) => Self::count_asks(shared, self.unread.answered(unread.clone(), now)),
            News::ApiFailed { call: Api::WebbUnread | Api::WebbRead { .. }, .. } => Self::count_asks(shared, self.unread.failed(now)),
            News::Answer(Answer::Done(Api::StartWebb)) => self.look_at = Some(now + START_WAIT),
            News::ApiFailed { call: Api::StartWebb, why, .. } => {
                self.starting = false;
                shared.say_plain(ui, why);
                self.show_page(ui);
            }
            _ => {}
        }
        self.notes.news(ui, shared, news);
        self.scouts.news(shared, news);
    }

    fn status_came<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, status: WebbStatus) {
        self.loading = false;
        self.failed = None;
        self.starting = self.starting && self.look_at.is_some();
        let before = self.showing.as_ref().and_then(|route| self.task_of(route)).map(str::to_string);
        let gone = self.scouts.status_came(ui, shared, &status, self.showing.as_ref(), before.as_deref());
        self.status = Some(status);
        if core::mem::take(&mut self.again) {
            self.look(shared);
        }
        // The chat already showing isn't navigated again. One that has only just come to be, or has moved, is.
        if let Some(route) = self.showing.clone()
            && !gone
            && self.task_of(&route).map(str::to_string) != before
        {
            shared.go_to(route);
        }
        shared.list_stale = true;
        self.show_page(ui);
    }

    /// Which chat is in front of the user and ready, if one is. Reading it marks it read, on every device.
    pub(super) fn reading<B: Backend>(&mut self, ui: &Ui<B>, shared: &mut Shared, session: Option<&str>) {
        Self::count_asks(shared, self.unread.reading(session, ui.backend().now()));
    }

    /// What the list beside the page shows for this route.
    pub(super) fn rows<B: Backend>(&self, ui: &Ui<B>, shared: &Shared, route: &Route) -> Vec<ListEntry> {
        match route {
            Route::Notes(_) => self.notes.rows(ui, shared),
            Route::Scouts(_) => self.scouts.rows(ui, shared, self.status.as_ref()),
            _ => Vec::new(),
        }
    }

    /// When `tick` should run, on the backend's clock.
    pub(super) fn wake_at(&self) -> Option<u64> {
        self.look_at
    }

    pub(super) fn tick<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, now: u64) {
        if self.look_at.is_some_and(|at| at <= now) {
            self.look_at = None;
            self.look(shared);
            self.show_page(ui);
        }
    }
}
