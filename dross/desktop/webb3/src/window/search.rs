//! Search across tasks: PARITY.md section 2.10. The field is above the sections, wherever the window is, and what it finds
//! takes the task list's place until the user goes back to the list. A result opens at the item it found. As on the web, it
//! searches once typing pauses, and the place is the same place until then, so that Back goes to where the search began.
use alloc::{string::{String, ToString}, vec, vec::Vec};
use super::{Shared, list::Row, tasks::UNREAD};
use crate::{
    api::SearchHit,
    endpoints::{Answer, Api},
    m,
    net::{News, Request},
    route::{Route, Section},
    rules, words,
};
use oscar_ui::{
    AnyId, Backend, Container, Event, Id, Key, Ui,
    widgets::{ListRow, RichLine, TextArea},
};

/// How long after a key to search, in nanoseconds, as the web client does.
const SETTLE: u64 = 250_000_000;
/// How often the ages on the rows are brought up to date, in nanoseconds.
const AGES_EVERY: u64 = 30_000_000_000;
const MAX_QUERY: usize = 256;
const TRY_AGAIN: &str = "search try again";

pub(super) struct Search {
    field: Id<TextArea>,
    /// What it found is what the Tasks section lists.
    listing: bool,
    /// What the list is of, and what it found. What was found last stays until the next answer.
    query: String,
    hits: Vec<SearchHit>,
    answered: bool,
    /// Why it failed, if it did.
    failed: Option<String>,
    /// The one search on its way. What's typed while it's out waits for it.
    asked: bool,
    /// When what's typed will have settled, and the ages are due.
    settle_at: Option<u64>,
    ages_at: Option<u64>,
    focused: bool,
    /// What had the keyboard before the field did, to give it back.
    came_from: Option<AnyId>,
}

/// The place a result opens.
fn route_of(hit: &SearchHit) -> Route {
    Route::Task { id: hit.session_id.clone(), item: (!hit.item_id.is_empty()).then(|| hit.item_id.clone()) }
}

/// A snippet on one line. The server marks what matched with \u{1} and \u{2}, which are its only markup, so what's between
/// them is every other part.
fn snippet_line(snippet: &str) -> RichLine {
    let mut line = RichLine::new();
    let mut space = false;
    let flat: String = snippet
        .chars()
        .filter(|c| {
            let keep = !(c.is_whitespace() && space);
            space = c.is_whitespace();
            keep
        })
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .collect();
    for (at, part) in flat.split(['\u{1}', '\u{2}']).enumerate() {
        line = line.push(part, (at % 2 == 1).then_some(UNREAD));
    }
    line
}

impl Search {
    pub(super) fn build<B: Backend, C: Container>(ui: &mut Ui<B>, parent: Id<C>) -> Self {
        let field = ui.add(parent, TextArea::field().label(m::search_label()).placeholder(m::search()).max_bytes(MAX_QUERY).submit_on_enter());
        ui.report_focus(field);
        Self {
            field,
            listing: false,
            query: String::new(),
            hits: Vec::new(),
            answered: false,
            failed: None,
            asked: false,
            settle_at: None,
            ages_at: None,
            focused: false,
            came_from: None,
        }
    }

    pub(super) fn field(&self) -> AnyId {
        self.field.into()
    }

    /// Whether what it found is what the Tasks section lists.
    pub(super) fn listing(&self) -> bool {
        self.listing
    }

    /// The list of what it found.
    pub(super) fn place(&self) -> Route {
        Route::Search(self.query.clone())
    }

    /// Takes the keyboard, with what's there ready to be replaced.
    pub(super) fn focus<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let holding = ui.describe().into_iter().find(|info| info.focused).map(|info| info.id).filter(|id| *id != self.field);
        if holding.is_some() {
            self.came_from = holding;
        }
        ui.focus(self.field);
        ui.update(self.field, |field, cx| field.select_all(cx));
    }

    fn text<B: Backend>(&self, ui: &Ui<B>) -> String {
        ui.get(self.field).map_or(String::new(), |field| field.text().trim().to_string())
    }

    /// Whether the event was this field's, or for what it listed.
    pub(super) fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        match event {
            Event::Changed(id) if id == self.field => self.settle_at = Some(ui.backend().now().saturating_add(SETTLE)),
            Event::FocusChanged(id, focused) if id == self.field => self.focused = focused,
            // What's typed is what's wanted now, and the keyboard goes on to the results.
            Event::Submitted(id) if id == self.field => {
                self.settled(ui, shared);
                shared.leaving_filter = !self.text(ui).is_empty();
            }
            Event::UnhandledKey { key: Key::Escape, .. } if self.focused => self.escape(ui, shared),
            Event::RowActivated(id, row) if id == shared.list && self.listing && ui.get(shared.list).and_then(|list| list.key_of(row)) == Some(TRY_AGAIN) => {
                self.ask_again(shared);
            }
            _ => return false,
        }
        true
    }

    /// Escape takes away what's typed, and then gives the keyboard back.
    fn escape<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        if ui.get(self.field).is_some_and(|field| !field.text().is_empty()) {
            ui.update(self.field, |field, cx| field.set_text(cx, ""));
            self.settled(ui, shared);
        } else {
            match self.came_from.take() {
                Some(id) => ui.focus(id),
                None => shared.leaving_filter = true,
            }
        }
    }

    /// Acts on what's typed. Nothing typed is the end of a search: a list of results goes back to where the search began.
    fn settled<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        self.settle_at = None;
        let text = self.text(ui);
        if !text.is_empty() {
            shared.go_to(Route::Search(text));
        } else if self.listing {
            shared.leave_search = true;
        }
    }

    /// Stops listing what it found. What's open stays open.
    pub(super) fn stop<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        self.listing = false;
        self.query.clear();
        self.hits.clear();
        self.ages_at = None;
        self.say_query(ui, "");
        shared.list_stale = true;
        shared.layout_stale = true;
    }

    /// What it's looking for goes in the field, unless that's being typed.
    fn say_query<B: Backend>(&self, ui: &mut Ui<B>, query: &str) {
        if self.settle_at.is_none() && self.text(ui) != query {
            ui.update(self.field, |field, cx| field.set_text(cx, query));
        }
    }

    /// `route` has become the place on show.
    pub(super) fn arrive<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, route: &Route) {
        match route {
            Route::Search(query) => {
                self.listing = true;
                if *query != self.query {
                    self.query = query.clone();
                    self.answered = false;
                    self.failed = None;
                    self.ask(shared);
                }
            }
            route if self.is_result(route) => {}
            route if self.listing && route.section() == Section::Tasks => self.stop(ui, shared),
            _ => {}
        }
        // Its words are for the Tasks section, and come back with it.
        let shows = if self.listing && route.section() == Section::Tasks { self.query.clone() } else { String::new() };
        self.say_query(ui, &shows);
    }

    fn is_result(&self, route: &Route) -> bool {
        self.listing && self.hits.iter().any(|hit| route_of(hit) == *route)
    }

    /// Asks for what's wanted, once at a time.
    fn ask(&mut self, shared: &mut Shared) {
        if self.query.is_empty() {
            self.hits.clear();
            self.answered = true;
            shared.list_stale = true;
        } else if !self.asked {
            self.asked = true;
            shared.ask(Request::Api(Api::Search(self.query.clone())));
        }
    }

    fn ask_again(&mut self, shared: &mut Shared) {
        self.failed = None;
        self.answered = false;
        self.ask(shared);
        shared.list_stale = true;
    }

    pub(super) fn news(&mut self, shared: &mut Shared, news: &News) {
        match news {
            News::Answer(Answer::Search { query, hits }) => {
                self.asked = false;
                if *query == self.query {
                    self.hits.clear();
                    for hit in hits {
                        // The server puts a task asked for by number first, and it may also have matched.
                        if !self.hits.iter().any(|kept| kept.session_id == hit.session_id && kept.item_id == hit.item_id) {
                            self.hits.push(hit.clone());
                        }
                    }
                    self.answered = true;
                    self.failed = None;
                    shared.list_stale = true;
                } else {
                    self.ask(shared);
                }
            }
            News::ApiFailed { call: Api::Search(query), why, .. } => {
                self.asked = false;
                if *query == self.query {
                    self.failed = Some(why.clone());
                    shared.list_stale = true;
                } else {
                    self.ask(shared);
                }
            }
            News::Stale if self.listing => self.ask_again(shared),
            _ => {}
        }
    }

    pub(super) fn wake_at(&self) -> Option<u64> {
        [self.settle_at, self.ages_at].into_iter().flatten().min()
    }

    pub(super) fn tick<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, now: u64) {
        if self.settle_at.is_some_and(|at| at <= now) {
            self.settled(ui, shared);
        }
        if self.ages_at.is_some_and(|at| at <= now) {
            self.ages_at = None;
            shared.list_stale = true;
        }
    }

    /// What it found, or why there's nothing.
    pub(super) fn rows<B: Backend>(&mut self, ui: &Ui<B>, shared: &Shared) -> Vec<Row> {
        let word = |message| ui.intl().format(&message);
        let clock = shared.now();
        if clock.is_some() && !self.hits.is_empty() {
            self.ages_at = Some(ui.backend().now().saturating_add(AGES_EVERY));
        }
        let mut rows: Vec<Row> = self
            .hits
            .iter()
            .map(|hit| {
                let route = route_of(hit);
                let title = hit.title.clone().filter(|title| !title.is_empty()).unwrap_or_else(|| word(m::search_untitled()));
                let mut row = ListRow::item(route.to_hash(), title).detail(snippet_line(&hit.snippet)).detail_lines(2);
                if let Some(age) = rules::age(hit.last_activity_at, clock) {
                    row = row.trailing(word(words::age(age)));
                }
                if let Some(at) = hit.last_activity_at {
                    row = row.tooltip(words::date_time(rules::utc_time(at)));
                }
                Row::of(row, Some(route))
            })
            .collect();
        if self.query.is_empty() {
            return rows;
        }
        if let Some(why) = &self.failed {
            rows.push(Row::message(word(m::search_failed())));
            if !why.is_empty() {
                rows.push(Row::of(ListRow::message("failed why", why.clone()).title_lines(3), None));
            }
            rows.push(Row::of(ListRow::action(TRY_AGAIN, word(m::search_try_again())), None));
        } else if rows.is_empty() {
            rows.push(Row::message(word(if self.answered { m::search_none() } else { m::search_looking() })));
        }
        rows
    }
}
