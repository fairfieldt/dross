//! A task's page: its transcript, what it's waiting on, and the message box.
use alloc::{collections::BTreeSet, string::{String, ToString}, vec::Vec};
use super::{MAX_INPUT, QUIET, Shared, truncated};
use crate::api::{Item, Page, Permission, Session};
use crate::net::{News, PAGE, Request};
use crate::transcript::{self, Pictures};
use crate::m;
use oscar_text::Truncate;
use oscar_ui::{
    AnyId, Backend, Event, Id, Key, Ui,
    widgets::{Activated, Align, Block, BlockRow, Button, Column, Document, Frame, Label, Picture, Row, Scroll, Section, Stack, TextArea},
};
use alloc::sync::Arc;

const MAX_ENTRIES: usize = 400;
/// The most memory an open task's pictures may keep. Past this, the rest show by name.
pub const MAX_PICTURES: usize = 64 << 20;
/// The row that asks for earlier messages. Items' own keys come from the server and have an id in them.
const OLDER: &str = "older";

struct Entry {
    item: Item,
    /// Whether it has a section in the document: some items have nothing to show.
    shown: bool,
}

struct OpenTask {
    id: String,
    epoch: i64,
    cursor: i64,
    has_more: bool,
    entries: Vec<Entry>,
    /// The rows opened in this task.
    opened: BTreeSet<String>,
    pictures: Pictures,
    /// What the pictures keep, in bytes.
    picture_bytes: usize,
    loaded: bool,
    /// A catch-up is on its way, and whether another is wanted after it.
    catching_up: bool,
    again: bool,
    reviewed: Option<String>,
}

/// One button on the permission strip.
struct Allow {
    id: String,
    decision: &'static str,
}

pub(super) struct TaskPage {
    heading: Id<Label>,
    pub(super) transcript: Id<Document>,
    scroll: Id<Scroll>,
    asks: Id<Column>,
    input: Id<TextArea>,
    send: Id<Button>,
    stop: Id<Button>,
    open: Option<OpenTask>,
    ask_choices: Vec<(Id<Button>, Allow)>,
    ask_rows: Vec<Id<Column>>,
    /// What's being sent and its id, reused if the same text is sent again after a failure: the
    /// server treats the two as one message.
    sending: Option<(String, String)>,
}

/// Asks for the pictures of an item that haven't been asked for yet, unless they wouldn't fit.
fn ask_for_pictures(open: &mut OpenTask, shared: &mut Shared, item: &Item) {
    for blob in item.pictures() {
        if !open.pictures.contains_key(blob) {
            open.pictures.insert(blob.to_string(), None);
            if open.picture_bytes < MAX_PICTURES {
                shared.ask(Request::Image(blob.to_string()));
            }
        }
    }
}

impl TaskPage {
    pub(super) fn build<B: Backend>(ui: &mut Ui<B>, pages: Id<Stack>) -> Self {
        let task = ui.add(pages, Column::new().gap(6));
        let heading = ui.add(task, Label::plain("").truncate(Truncate::End));
        let frame = ui.add(task, Frame::sunken());
        ui.set_flex(frame, 1);
        let scroll = ui.add(frame, Scroll::new().follow_end());
        let transcript = ui.add(scroll, Document::new());
        let asks = ui.add(task, Column::new().gap(4));
        let compose = ui.add(task, Row::new().gap(4).align(Align::Stretch));
        let input = ui.add(compose, TextArea::lines(2, 6).label(m::message()).submit_on_enter().max_bytes(MAX_INPUT));
        ui.set_flex(input, 1);
        let send = ui.add(compose, Button::new(m::send()));
        let stop = ui.add(compose, Button::new(m::stop()));
        Self {
            heading,
            transcript,
            scroll,
            asks,
            input,
            send,
            stop,
            open: None,
            ask_choices: Vec::new(),
            ask_rows: Vec::new(),
            sending: None,
        }
    }

    /// The task open here, shown or not.
    pub(super) fn open_id(&self) -> Option<&str> {
        self.open.as_ref().map(|o| o.id.as_str())
    }

    pub(super) fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        match event {
            Event::Activated(id) if id == self.send => self.send_message(ui, shared),
            Event::Submitted(id) if id == self.input => self.send_message(ui, shared),
            Event::Activated(id) if id == self.stop => self.interrupt(shared),
            Event::UnhandledKey { key: Key::PageUp, .. } => {
                ui.update(self.scroll, |scroll, cx| scroll.page(cx, -1));
            }
            Event::UnhandledKey { key: Key::PageDown, .. } => {
                ui.update(self.scroll, |scroll, cx| scroll.page(cx, 1));
            }
            Event::Activated(id) => return self.activated(ui, shared, id),
            _ => return false,
        }
        true
    }

    fn activated<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, id: AnyId) -> bool {
        if id == self.transcript {
            match ui.update(self.transcript, |document, _| document.take_activated()).flatten() {
                Some(Activated::Row(key)) => self.use_row(ui, shared, key),
                Some(Activated::Link(url)) => shared.follow(ui, self.transcript, &url),
                None => {}
            }
            return true;
        }
        if let Some((_, allow)) = self.ask_choices.iter().find(|(b, _)| id == *b) {
            shared.ask(Request::Permission { id: allow.id.clone(), decision: allow.decision.to_string(), answers: Default::default(), client_id: shared.new_id() });
            return true;
        }
        false
    }

    /// What's only about the open task.
    pub(super) fn take_news<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, news: News) {
        match news {
            News::Image { blob, picture } => self.picture_arrived(ui, blob, picture),
            News::Item(session, item) => {
                if self.open.as_ref().is_some_and(|o| o.id == session && o.loaded) {
                    if let Some(open) = &mut self.open {
                        open.cursor = open.cursor.max(item.seq);
                    }
                    self.upsert(ui, shared, item);
                    self.mark_reviewed(shared);
                }
            }
            News::TaskStale(session) => self.catch_up(shared, &session),
            News::TaskReset(session) => {
                if self.open.as_ref().is_some_and(|o| o.id == session) {
                    shared.ask(Request::Open(session));
                }
            }
            News::Page { session, page, older } => self.page(ui, shared, &session, page, older),
            News::CaughtUp { session, page, count } => self.caught_up(ui, shared, &session, page, count),
            News::Sent => self.sending = None,
            News::SendFailed(why) => {
                if let Some((text, _)) = &self.sending {
                    let text = text.clone();
                    let empty = ui.get(self.input).is_some_and(|i| i.text().is_empty());
                    if empty {
                        ui.update(self.input, |input, cx| input.set_text(cx, &text));
                    }
                }
                shared.say_plain(ui, &why);
            }
            _ => {}
        }
    }

    /// What everyone hears.
    pub(super) fn news<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, news: &News) {
        match news {
            News::Lists { .. } => {
                self.update_open_task(ui, shared);
                self.update_asks(ui, shared);
            }
            News::Session(_) => self.update_open_task(ui, shared),
            _ => {}
        }
    }

    pub(super) fn wake_at(&self) -> Option<u64> {
        None
    }
    pub(super) fn tick<B: Backend>(&mut self, _ui: &mut Ui<B>, _shared: &mut Shared, _now: u64) {}

    /// A picture came, or won't. Everything that shows it changes, and what's in view stays.
    fn picture_arrived<B: Backend>(&mut self, ui: &mut Ui<B>, blob: String, picture: Option<Arc<Picture>>) {
        let Some(open) = &mut self.open else { return };
        // One asked for by a task that has since closed.
        if !open.pictures.contains_key(&blob) {
            return;
        }
        let Some(picture) = picture else { return };
        let size = picture.pixels().len() * 4;
        if open.picture_bytes + size > MAX_PICTURES {
            return;
        }
        open.picture_bytes += size;
        open.pictures.insert(blob.clone(), Some(picture));
        let changed: Vec<Section> = open
            .entries
            .iter()
            .filter(|e| e.shown && e.item.pictures().contains(&blob.as_str()))
            .filter_map(|e| transcript::section(&e.item, &open.opened, &open.pictures, ui.intl()))
            .collect();
        for section in changed {
            ui.update(self.scroll, |scroll, cx| scroll.hold_position(cx));
            ui.update(self.transcript, |document, _| document.set_section(section));
        }
    }

    fn use_row<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, key: String) {
        let Some(open) = &mut self.open else { return };
        if key == OLDER {
            if let Some(first) = open.entries.first() {
                shared.ask(Request::Older(open.id.clone(), first.item.ord));
            }
            return;
        }
        if !open.opened.remove(&key) {
            open.opened.insert(key.clone());
        }
        let Some((item, _)) = key.rsplit_once('#') else { return };
        let Some(entry) = open.entries.iter().find(|e| e.item.id == item) else { return };
        let section = transcript::section(&entry.item, &open.opened, &open.pictures, ui.intl());
        if let Some(section) = section {
            ui.update(self.transcript, |document, _| document.set_section(section));
        }
    }

    /// Closes the open task, which nothing shows any more.
    pub(super) fn leave<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        if self.open.take().is_some() {
            ui.update(self.transcript, |document, _| document.clear());
            shared.ask(Request::ForgetImages);
            shared.ask(Request::Watch(None));
        }
    }

    pub(super) fn open<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, id: &str) {
        if self.open.as_ref().is_some_and(|o| o.id == id) {
            return;
        }
        self.leave(ui, shared);
        self.open = Some(OpenTask {
            id: id.to_string(),
            epoch: 0,
            cursor: 0,
            has_more: false,
            entries: Vec::new(),
            opened: BTreeSet::new(),
            pictures: Pictures::new(),
            picture_bytes: 0,
            loaded: false,
            catching_up: false,
            again: false,
            reviewed: None,
        });
        shared.ask(Request::Open(id.to_string()));
        shared.ask(Request::Watch(Some(id.to_string())));
        self.update_open_task(ui, shared);
        self.update_asks(ui, shared);
        ui.focus(self.input);
    }

    /// The open task's heading and what can be done to it.
    fn update_open_task<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let Some(open) = &self.open else { return };
        let session = shared.sessions.iter().find(|s| s.id == open.id);
        let label = session.map_or(String::new(), Session::label);
        let (can_send, can_interrupt) = session.map_or((false, false), |s| (s.control.can.send, s.control.can.interrupt));
        ui.update(self.heading, |heading, _| heading.set_plain(label));
        ui.set_enabled(self.send, can_send);
        ui.set_enabled(self.input, can_send);
        ui.set_enabled(self.stop, can_interrupt);
        if let Some(session) = session
            && open.epoch != 0
            && session.epoch != 0
            && session.epoch != open.epoch
        {
            let (id, epoch) = (session.id.clone(), session.epoch);
            shared.ask(Request::Open(id));
            if let Some(open) = &mut self.open {
                open.epoch = epoch;
            }
        }
        self.mark_reviewed(shared);
    }

    /// The task's final answer has now been shown.
    fn mark_reviewed(&mut self, shared: &mut Shared) {
        let Some(open) = &mut self.open else { return };
        let Some(session) = shared.sessions.iter().find(|s| s.id == open.id) else { return };
        if !open.loaded || session.reviewed {
            return;
        }
        if let Some(item) = &session.final_item
            && open.reviewed.as_ref() != Some(item)
            && open.entries.iter().any(|e| e.item.id == *item)
        {
            open.reviewed = Some(item.clone());
            let request = Request::Reviewed { session: session.id.clone(), item: item.clone() };
            shared.ask(request);
        }
    }

    /// Permissions the open task is waiting on, above its message box.
    fn update_asks<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &Shared) {
        for row in self.ask_rows.drain(..) {
            ui.remove(row);
        }
        self.ask_choices.clear();
        let Some(open) = &self.open else { return };
        let pending: Vec<Permission> = shared.permissions.iter().filter(|p| p.session == open.id).cloned().collect();
        for permission in pending {
            let row = ui.add(self.asks, Column::new().gap(2));
            ui.add(row, Label::new(m::permission(permission.tool.as_str())));
            if !permission.summary.is_empty() {
                ui.add(row, Label::plain(truncated(&permission.summary)).color(QUIET));
            }
            let buttons = ui.add(row, Row::new().gap(4));
            for (message, decision) in [(m::allow_once(), "allowOnce"), (m::allow_always(), "allowAlways"), (m::deny(), "deny")] {
                let button = ui.add(buttons, Button::new(message));
                self.ask_choices.push((button, Allow { id: permission.id.clone(), decision }));
            }
            self.ask_rows.push(row);
        }
    }

    fn catch_up(&mut self, shared: &mut Shared, session: &str) {
        let Some(open) = &mut self.open else { return };
        if open.id != session || !open.loaded {
            return;
        }
        if open.catching_up {
            open.again = true;
        } else {
            open.catching_up = true;
            shared.ask(Request::CatchUp(session.to_string(), open.cursor));
        }
    }

    fn page<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, session: &str, page: Page, older: bool) {
        let Some(open) = &mut self.open else { return };
        if open.id != session {
            return;
        }
        if !older {
            open.entries.clear();
        }
        open.epoch = page.epoch;
        open.has_more = page.has_more;
        if !older {
            open.cursor = page.head_seq;
            open.loaded = true;
        }
        let keep: Vec<Entry> = core::mem::take(&mut open.entries);
        let mut items: Vec<Item> = page.items;
        items.extend(keep.into_iter().map(|e| e.item));
        items.sort_by_key(|i| i.ord);
        items.dedup_by(|a, b| a.id == b.id);
        self.render_all(ui, shared, items);
        self.update_open_task(ui, shared);
    }

    fn caught_up<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, session: &str, page: Page, count: usize) {
        let Some(open) = &mut self.open else { return };
        if open.id != session {
            return;
        }
        open.catching_up = false;
        if page.epoch != open.epoch {
            open.epoch = page.epoch;
            shared.ask(Request::Open(session.to_string()));
            return;
        }
        let high = page.items.iter().map(|i| i.seq).max().unwrap_or(open.cursor);
        open.cursor = if count < PAGE { page.head_seq.max(high) } else { high };
        let again = core::mem::take(&mut open.again) || count >= PAGE;
        for item in page.items {
            self.upsert(ui, shared, item);
        }
        if again {
            self.catch_up(shared, session);
        }
        self.mark_reviewed(shared);
    }

    /// Replaces what's shown with these items, in order. What's in view stays in view.
    fn render_all<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, mut items: Vec<Item>) {
        let Some(open) = &mut self.open else { return };
        if items.len() > MAX_ENTRIES {
            items.drain(..items.len() - MAX_ENTRIES);
            open.has_more = true;
        }
        let mut sections = Vec::with_capacity(items.len() + 1);
        if open.has_more {
            let block = Block {
                row: Some(BlockRow { key: OLDER.to_string(), open: None }),
                ..Block::plain(ui.intl().format(&m::older()))
            };
            sections.push(Section { key: OLDER.to_string(), blocks: vec![block] });
        }
        let mut entries = Vec::with_capacity(items.len());
        for item in items {
            ask_for_pictures(open, shared, &item);
            let section = transcript::section(&item, &open.opened, &open.pictures, ui.intl());
            entries.push(Entry { item, shown: section.is_some() });
            sections.extend(section);
        }
        open.entries = entries;
        ui.update(self.scroll, |scroll, cx| scroll.hold_position(cx));
        ui.update(self.transcript, |document, _| document.set_sections(sections));
    }

    /// Adds an item or changes the one it updates.
    fn upsert<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, item: Item) {
        let Some(open) = &mut self.open else { return };
        ask_for_pictures(open, shared, &item);
        if let Some(at) = open.entries.iter().position(|e| e.item.id == item.id) {
            let entry = &mut open.entries[at];
            let same = entry.item.body == item.body;
            entry.item = item;
            if same {
                return;
            }
            let section = transcript::section(&entry.item, &open.opened, &open.pictures, ui.intl());
            // A section keeps its place when it changes, but it has no place to start from.
            if let Some(section) = section.filter(|_| entry.shown) {
                ui.update(self.transcript, |document, _| document.set_section(section));
            } else {
                let items: Vec<Item> = open.entries.iter().map(|e| e.item.clone()).collect();
                self.render_all(ui, shared, items);
            }
            return;
        }
        if open.entries.last().is_none_or(|e| e.item.ord < item.ord) && open.entries.len() < MAX_ENTRIES {
            let section = transcript::section(&item, &open.opened, &open.pictures, ui.intl());
            open.entries.push(Entry { item, shown: section.is_some() });
            if let Some(section) = section {
                ui.update(self.transcript, |document, _| document.set_section(section));
            }
            return;
        }
        let mut items: Vec<Item> = open.entries.iter().map(|e| e.item.clone()).collect();
        items.push(item);
        items.sort_by_key(|i| i.ord);
        self.render_all(ui, shared, items);
    }

    fn send_message<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let Some(open) = &self.open else { return };
        let id = open.id.clone();
        if !shared.sessions.iter().any(|s| s.id == id && s.control.can.send) {
            return;
        }
        let Some(text) = ui.get(self.input).map(|i| i.text().to_string()) else { return };
        if text.trim().is_empty() {
            return;
        }
        let client_id = match &self.sending {
            Some((sent, client_id)) if *sent == text => client_id.clone(),
            _ => shared.new_id(),
        };
        self.sending = Some((text.clone(), client_id.clone()));
        ui.update(self.input, |input, cx| input.set_text(cx, ""));
        shared.say_plain(ui, "");
        shared.ask(Request::Send { session: id, text, client_id });
    }

    fn interrupt(&mut self, shared: &mut Shared) {
        if let Some(open) = &self.open {
            let session = open.id.clone();
            shared.ask(Request::Interrupt { session, client_id: shared.new_id() });
        }
    }
}
