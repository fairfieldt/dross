//! Find in conversation: what's been written in the messages, not tools or thinking, as the web client's
//! `ConversationFind.tsx` looks. It goes through what's loaded, and asks for pages of what isn't. A hit that isn't loaded
//! is opened when it's reached.
use alloc::{string::{String, ToString}, vec::Vec};
use core::ops::Range;
use crate::{api::Item, m, transcript};
use super::QUIET;
use oscar_ui::{
    Backend, Event, Id, Key, Mods, Ui,
    widgets::{Align, Button, Column, Label, Row, Section, TextArea},
};

/// After typing stops, how long to wait before looking.
const SETTLE: u64 = 150_000_000;
/// How many hits it goes as far as, as the web client does.
const MAX_HITS: usize = 500;
/// The color behind a match.
const MATCH: u32 = 0xffe58a;

/// What an event came to, for what holds the bar.
pub(super) enum FindEvent {
    Not,
    Used,
    /// Go to the next hit, with 1, or the one before, with -1.
    Step(i32),
    Closed,
}

pub(super) struct FindBar {
    bar: Id<Row>,
    field: Id<TextArea>,
    count: Id<Label>,
    previous: Id<Button>,
    next: Id<Button>,
    close: Id<Button>,
    open: bool,
    query: String,
    /// When what's typed will have settled.
    settle_at: Option<u64>,
    /// The items with hits, newest first, and which it's on.
    hits: Vec<String>,
    at: usize,
    /// How far back it has looked, and whether there's more to look through.
    scanned_to: Option<i64>,
    more: bool,
    asked: Option<i64>,
}

/// Where a text has a query, as neither folds nor spaces change. A plain fold, since all this does is compare.
fn matches(text: &str, query: &str) -> Vec<Range<usize>> {
    let wanted: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
    if wanted.is_empty() {
        return Vec::new();
    }
    let chars: Vec<(usize, char)> = text.char_indices().flat_map(|(at, c)| c.to_lowercase().map(move |lower| (at, lower))).collect();
    let mut found = Vec::new();
    let mut from = 0;
    while from + wanted.len() <= chars.len() {
        if chars[from..from + wanted.len()].iter().map(|(_, c)| *c).eq(wanted.iter().copied()) {
            let (start, end_char) = (chars[from].0, chars[from + wanted.len() - 1]);
            found.push(start..end_char.0 + text[end_char.0..].chars().next().map_or(0, char::len_utf8));
            from += wanted.len();
        } else {
            from += 1;
        }
    }
    found
}

/// Marks a query in a section.
pub(super) fn mark(section: &mut Section, query: &str) {
    for block in &mut section.blocks {
        for range in matches(&block.text, query) {
            block.fills.push((range, MATCH));
        }
    }
}

impl FindBar {
    pub(super) fn build<B: Backend>(ui: &mut Ui<B>, parent: Id<Column>) -> Self {
        let bar = ui.add(parent, Row::new().gap(4).align(Align::Center));
        let field = ui.add(bar, TextArea::field().label(m::find()).placeholder(m::find()).submit_on_enter());
        ui.set_flex(field, 1);
        let count = ui.add(bar, Label::plain("").color(QUIET));
        let previous = ui.add(bar, Button::new(m::find_previous()));
        let next = ui.add(bar, Button::new(m::find_next()));
        let close = ui.add(bar, Button::new(m::find_close()));
        ui.set_visible(bar, false);
        Self { bar, field, count, previous, next, close, open: false, query: String::new(), settle_at: None, hits: Vec::new(), at: 0, scanned_to: None, more: false, asked: None }
    }

    /// Opens it, with what's in it ready to replace.
    pub(super) fn show<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.open = true;
        ui.set_visible(self.bar, true);
        ui.focus(self.field);
        ui.update(self.field, |field, cx| field.select_all(cx));
    }

    pub(super) fn close<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.open = false;
        ui.set_visible(self.bar, false);
        ui.update(self.field, |field, cx| field.set_text(cx, ""));
        self.query.clear();
        self.hits.clear();
        self.settle_at = None;
        self.more = false;
    }

    /// What's being looked for, while the bar is open.
    pub(super) fn query(&self) -> Option<&str> {
        (self.open && !self.query.is_empty()).then_some(self.query.as_str())
    }

    pub(super) fn wake_at(&self) -> Option<u64> {
        self.settle_at
    }

    /// Whether what's typed has settled. It's dealt with once.
    pub(super) fn due(&mut self, now: u64) -> bool {
        let due = self.settle_at.is_some_and(|at| at <= now);
        if due {
            self.settle_at = None;
        }
        due
    }

    pub(super) fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, event: Event) -> FindEvent {
        if !self.open {
            return FindEvent::Not;
        }
        match event {
            Event::Changed(id) if id == self.field => {
                self.settle_at = Some(ui.backend().now() + SETTLE);
                FindEvent::Used
            }
            Event::Submitted(id) if id == self.field => FindEvent::Step(1),
            Event::UnhandledKey { key: Key::Enter, mods } if mods.has(Mods::SHIFT) && ui.focus_within(self.field) => FindEvent::Step(-1),
            Event::Activated(id) if id == self.next => FindEvent::Step(1),
            Event::Activated(id) if id == self.previous => FindEvent::Step(-1),
            Event::Activated(id) if id == self.close => {
                self.close(ui);
                FindEvent::Closed
            }
            Event::UnhandledKey { key: Key::Escape, .. } => {
                self.close(ui);
                FindEvent::Closed
            }
            _ => FindEvent::Not,
        }
    }

    /// Looks through these, newest first, from the start. `more` is whether there's more than these.
    pub(super) fn scan<'a, B: Backend>(&mut self, ui: &mut Ui<B>, items: impl Iterator<Item = &'a Item>, more: bool) {
        self.query = ui.get(self.field).map_or(String::new(), |field| field.text().trim().to_string());
        self.hits.clear();
        self.at = 0;
        self.scanned_to = None;
        self.asked = None;
        self.more = more && !self.query.is_empty();
        self.add_hits(ui, items);
    }

    /// Looks through a page of what wasn't loaded, newest first. `first` is the oldest of them.
    pub(super) fn scan_more<'a, B: Backend>(&mut self, ui: &mut Ui<B>, items: impl Iterator<Item = &'a Item>, has_more: bool, first: Option<i64>) {
        // A page for a query since replaced.
        if self.asked.take().is_none() {
            return;
        }
        self.add_hits(ui, items);
        self.scanned_to = first.or(self.scanned_to);
        self.more = has_more && first.is_some();
        self.show_count(ui);
    }

    fn add_hits<'a, B: Backend>(&mut self, ui: &Ui<B>, items: impl Iterator<Item = &'a Item>) {
        if self.query.is_empty() {
            return;
        }
        for item in items {
            if self.hits.len() >= MAX_HITS {
                self.more = false;
                break;
            }
            let text = transcript::find_text(item, ui.intl());
            if !matches(&text, &self.query).is_empty() && !self.hits.contains(&item.id) {
                self.hits.push(item.id.clone());
            }
        }
    }

    pub(super) fn scanned_to(&self) -> Option<i64> {
        self.scanned_to
    }
    pub(super) fn wants_more(&self) -> bool {
        self.open && self.more && self.asked.is_none()
    }
    pub(super) fn asked_for(&mut self, before: i64) {
        self.asked = Some(before);
    }

    fn show_count<B: Backend>(&self, ui: &mut Ui<B>) {
        let (at, count) = (self.at as i64 + 1, self.hits.len() as i64);
        let words = if self.query.is_empty() {
            String::new()
        } else if self.hits.is_empty() {
            ui.intl().format(&m::find_none())
        } else if self.more {
            ui.intl().format(&m::find_more(at, count))
        } else {
            ui.intl().format(&m::find_count(at, count))
        };
        ui.update(self.count, |label, _| label.set_plain(words));
    }

    /// Moves along the hits, around to the other end, and says which it's on.
    pub(super) fn step<B: Backend>(&mut self, ui: &mut Ui<B>, step: i32) -> Option<String> {
        if !self.hits.is_empty() {
            let count = self.hits.len() as i32;
            self.at = (self.at as i32 + step).rem_euclid(count) as usize;
        }
        self.show_count(ui);
        self.hits.get(self.at).map(|hit| hit.to_string())
    }
}
