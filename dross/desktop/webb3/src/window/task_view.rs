//! A task's page: its transcript, what it's waiting on, and the message box.
use alloc::{collections::BTreeSet, string::{String, ToString}, vec::Vec};
use super::{MAX_INPUT, QUIET, Shared, truncated};
use crate::api::{Item, Page, Permission, Session};
use crate::endpoints::{Answer, Answers, Api};
use crate::net::{News, PAGE, Request};
use crate::rules::composer;
use crate::transcript::{self, Pictures};
use crate::m;
use super::questions::QuestionForm;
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
/// The note that history is being rebuilt, at the end of the transcript.
const REBUILDING: &str = "rebuilding";
/// How often to ask again while the server rebuilds a task's history.
const PROJECTION_POLL: u64 = 2_000_000_000;
/// How long a final reply stays in view before it counts as seen.
const DWELL: u64 = 800_000_000;
/// How often to look at whether it's in view, as nothing says when the user scrolls.
const REVIEW_POLL: u64 = 200_000_000;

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
    /// The final reply reported as seen.
    reviewed: Option<String>,
    /// Its row, kept here as a list might not have it.
    session: Option<Session>,
    /// The server is rebuilding its history, and when to ask again.
    rebuilding: bool,
    poll_at: Option<u64>,
}

/// One button on the permission strip.
struct Allow {
    id: String,
    /// What's sent as the decision.
    kind: String,
}

/// A message on its way. It's kept after a failure, so that sending the same words again is the same message: the
/// server treats the two as one.
struct Sending {
    session: String,
    text: String,
    client_id: String,
    failed: bool,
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
    /// The permissions on the strip, in order, with the questions each asks.
    ask_ids: Vec<String>,
    ask_forms: Vec<QuestionForm>,
    ask_choices: Vec<(Id<Button>, Allow)>,
    ask_rows: Vec<Id<Column>>,
    resume_note: Option<Id<Label>>,
    sending: Vec<Sending>,
    /// Whether its page is the one on show.
    showing: bool,
    /// When to look again at whether the final reply is in view, and how long it has been.
    review_check: Option<u64>,
    review_since: Option<u64>,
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
            ask_ids: Vec::new(),
            ask_forms: Vec::new(),
            ask_choices: Vec::new(),
            ask_rows: Vec::new(),
            resume_note: None,
            sending: Vec::new(),
            showing: false,
            review_check: None,
            review_since: None,
        }
    }

    /// The task open here, shown or not.
    pub(super) fn open_id(&self) -> Option<&str> {
        self.open.as_ref().map(|o| o.id.as_str())
    }

    pub(super) fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        if self.ask_forms.iter_mut().any(|form| form.handle(ui, shared, event)) {
            return true;
        }
        match event {
            Event::Activated(id) if id == self.send => self.send_message(ui, shared),
            Event::Submitted(id) if id == self.input => self.send_message(ui, shared),
            Event::Activated(id) if id == self.stop => self.interrupt(shared),
            Event::Changed(id) if id == self.input => self.keep_draft(ui, shared),
            Event::UnhandledKey { key: Key::PageUp, .. } if self.showing => {
                ui.update(self.scroll, |scroll, cx| scroll.page(cx, -1));
            }
            Event::UnhandledKey { key: Key::PageDown, .. } if self.showing => {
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
                Some(Activated::Image(_)) | None => {}
            }
            return true;
        }
        if let Some((_, allow)) = self.ask_choices.iter().find(|(b, _)| id == *b) {
            let (permission, kind) = (allow.id.clone(), allow.kind.clone());
            let form = self.ask_ids.iter().position(|shown| *shown == permission).and_then(|at| self.ask_forms.get(at));
            let answers = form.and_then(|form| form.answers(ui));
            // Allowing needs its questions answered. Denying doesn't.
            if answers.is_none() && kind.starts_with("allow") {
                if let Some(missing) = form.and_then(|form| form.first_missing(ui)) {
                    ui.focus(missing);
                }
                shared.say(ui, m::inbox_answer_all());
                return true;
            }
            let answers = answers.unwrap_or_else(Answers::new);
            if let Some(form) = form {
                form.clear_secrets(ui);
            }
            shared.ask(Request::Permission { id: permission, decision: kind, answers, client_id: shared.new_id() });
            return true;
        }
        false
    }

    /// What's only about the open task.
    pub(super) fn take_news<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, news: News) {
        match news {
            News::Image { blob, picture } => {
                for form in &mut self.ask_forms {
                    form.picture_arrived(ui, &blob, &picture);
                }
                self.picture_arrived(ui, blob, picture);
            }
            News::Item(session, item) => {
                if self.open.as_ref().is_some_and(|o| o.id == session && o.loaded) {
                    if let Some(open) = &mut self.open {
                        open.cursor = open.cursor.max(item.seq);
                    }
                    self.upsert(ui, shared, item);
                    self.mark_reviewed(ui);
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
            News::Sent { client_id, .. } => self.sending.retain(|sending| sending.client_id != client_id),
            News::SendFailed { session, client_id, why } => {
                // The words go back in their task's box, unless the user has started on something else.
                if let Some(sending) = self.sending.iter_mut().find(|sending| sending.client_id == client_id) {
                    sending.failed = true;
                    let text = sending.text.clone();
                    if self.open.as_ref().is_some_and(|o| o.id == session) {
                        let empty = ui.get(self.input).is_some_and(|i| i.text().is_empty());
                        if empty {
                            ui.update(self.input, |input, cx| input.set_text(cx, &text));
                            shared.store.set_draft(&session, &text);
                        }
                    } else if shared.store.draft(&session).is_none() {
                        shared.store.set_draft(&session, &text);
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
            News::Session(_) | News::Answer(Answer::Session(_)) => self.update_open_task(ui, shared),
            _ => {}
        }
    }

    pub(super) fn wake_at(&self) -> Option<u64> {
        [self.review_check, self.open.as_ref().and_then(|open| open.poll_at)].into_iter().flatten().min()
    }

    pub(super) fn tick<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, now: u64) {
        if let Some(open) = &mut self.open
            && open.poll_at.is_some_and(|at| at <= now)
        {
            open.poll_at = None;
            shared.ask(Request::Open(open.id.clone()));
        }
        if self.review_check.is_some_and(|at| at <= now) {
            self.look_for_review(ui, shared, now);
        }
    }

    pub(super) fn set_showing<B: Backend>(&mut self, ui: &Ui<B>, shared: &mut Shared, showing: bool) {
        self.showing = showing;
        self.note_seen(shared);
        self.mark_reviewed(ui);
    }

    pub(super) fn focus_changed<B: Backend>(&mut self, ui: &Ui<B>, shared: &Shared) {
        if !shared.focused {
            self.review_since = None;
        }
        self.mark_reviewed(ui);
    }

    /// The final reply that hasn't been reported as seen, if the task has finished with it: text it shows while still
    /// working isn't its final reply.
    fn review_target(&self) -> Option<(String, String)> {
        let open = self.open.as_ref()?;
        let session = open.session.as_ref()?;
        if !open.loaded || session.reviewed || session.is_busy() {
            return None;
        }
        let item = session.final_item.as_ref().filter(|item| open.reviewed.as_ref() != Some(*item))?;
        open.entries.iter().any(|e| e.shown && e.item.id == *item).then(|| (session.id.clone(), item.clone()))
    }

    /// Whether there's a reply to watch for. Looks soon if so.
    fn mark_reviewed<B: Backend>(&mut self, ui: &Ui<B>) {
        if self.review_target().is_none() {
            self.review_check = None;
            self.review_since = None;
        } else if self.review_check.is_none() {
            self.review_check = Some(ui.backend().now());
        }
    }

    /// A final reply counts as seen only once its task's page has been on show, in the focused window, with the end of
    /// the transcript in view, for a moment. A row in a list or a task behind another page doesn't count. With nothing to
    /// say where one section of a document is, this asks for the end of it all, which a reply followed by anything else
    /// asks too much of.
    fn look_for_review<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, now: u64) {
        let Some((session, item)) = self.review_target() else {
            self.review_check = None;
            self.review_since = None;
            return;
        };
        let in_view = self.showing && shared.focused && ui.get(self.scroll).is_some_and(Scroll::at_end);
        if !in_view {
            self.review_since = None;
        } else if now.saturating_sub(*self.review_since.get_or_insert(now)) >= DWELL {
            if let Some(open) = &mut self.open {
                open.reviewed = Some(item.clone());
            }
            self.review_since = None;
            self.review_check = None;
            shared.ask(Request::Reviewed { session, item });
            return;
        }
        self.review_check = Some(now + REVIEW_POLL);
    }

    /// While a task is on show, what it has done is seen.
    fn note_seen(&self, shared: &mut Shared) {
        if self.showing
            && let Some(session) = self.open.as_ref().and_then(|open| open.session.as_ref())
        {
            shared.store.set_seen(&session.id, session.last_activity_at.unwrap_or(0));
        }
    }

    fn keep_draft<B: Backend>(&self, ui: &Ui<B>, shared: &mut Shared) {
        if let Some(open) = &self.open {
            let text = ui.get(self.input).map_or(String::new(), |input| input.text().to_string());
            shared.store.set_draft(&open.id, &text);
        }
    }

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

    /// Closes the open task, which nothing shows any more. Its draft stays with it.
    pub(super) fn leave<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        if self.open.take().is_some() {
            ui.update(self.transcript, |document, _| document.clear());
            ui.update(self.input, |input, cx| input.set_text(cx, ""));
            self.review_check = None;
            self.review_since = None;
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
            session: shared.session(id).cloned(),
            rebuilding: false,
            poll_at: None,
        });
        if let Some(draft) = shared.store.draft(id) {
            ui.update(self.input, |input, cx| input.set_text(cx, draft));
        }
        shared.ask(Request::Open(id.to_string()));
        shared.ask(Request::Watch(Some(id.to_string())));
        // A link can lead to a task no list has.
        if shared.session(id).is_none() {
            shared.ask(Request::Api(Api::Session(id.to_string())));
        }
        self.update_open_task(ui, shared);
        self.update_asks(ui, shared);
        ui.focus(self.input);
    }

    /// The open task's heading and what can be done to it.
    fn update_open_task<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let Some(open) = &mut self.open else { return };
        if let Some(session) = shared.session(&open.id) {
            open.session = Some(session.clone());
        }
        let session = open.session.as_ref();
        let label = session.map_or(String::new(), Session::label);
        let rules = session.map(|s| composer(s, false));
        let can_send = rules.is_some_and(|r| r.can_send);
        ui.update(self.heading, |heading, _| heading.set_plain(label));
        ui.set_enabled(self.send, can_send);
        ui.set_enabled(self.input, can_send);
        ui.set_enabled(self.stop, rules.is_some_and(|r| r.can_interrupt));
        let resumes = rules.is_some_and(|r| r.resume);
        match self.resume_note {
            Some(note) if !resumes => {
                ui.remove(note);
                self.resume_note = None;
            }
            None if resumes => self.resume_note = Some(ui.add(self.asks, Label::new(m::will_resume()).color(QUIET))),
            _ => {}
        }
        if let Some(session) = session
            && open.epoch != 0
            && session.epoch != 0
            && session.epoch != open.epoch
        {
            let (id, epoch) = (session.id.clone(), session.epoch);
            shared.ask(Request::Open(id));
            open.epoch = epoch;
        }
        self.note_seen(shared);
        self.mark_reviewed(ui);
    }

    /// Permissions the open task is waiting on, above its message box. Left alone while they're the same, so that what's
    /// being typed into one stays.
    fn update_asks<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let pending: Vec<Permission> = match &self.open {
            Some(open) => shared.permissions.iter().filter(|p| p.session == open.id).cloned().collect(),
            None => Vec::new(),
        };
        if pending.iter().map(|p| &p.id).eq(self.ask_ids.iter()) {
            return;
        }
        for row in self.ask_rows.drain(..) {
            ui.remove(row);
        }
        self.ask_choices.clear();
        self.ask_forms.clear();
        self.ask_ids = pending.iter().map(|p| p.id.clone()).collect();
        for permission in pending {
            let row = ui.add(self.asks, Column::new().gap(2));
            ui.add(row, Label::new(m::permission(permission.tool.as_str())));
            if !permission.summary.is_empty() {
                ui.add(row, Label::plain(truncated(&permission.summary)).color(QUIET));
            }
            let mut form = QuestionForm::default();
            form.add(ui, row, &permission.questions);
            form.ask_for_pictures(shared, &permission.questions);
            self.ask_forms.push(form);
            // With no options, only the Claude app can answer it, as the server would say.
            if permission.options.is_empty() {
                ui.add(row, Label::new(m::answer_in_claude()).color(QUIET));
            } else {
                let buttons = ui.add(row, Row::new().gap(4));
                for option in &permission.options {
                    let button = ui.add(buttons, Button::plain(option.label.clone()));
                    self.ask_choices.push((button, Allow { id: permission.id.clone(), kind: option.kind.clone() }));
                }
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
        if page.projecting && !older {
            // What's there stays until the server has it all. With nothing there, show what it has so far: no cursor is
            // kept from it, and the finished page replaces it.
            open.poll_at = Some(ui.backend().now() + PROJECTION_POLL);
            let notice = !open.rebuilding || open.entries.is_empty();
            open.rebuilding = true;
            if open.entries.is_empty() {
                open.has_more = page.has_more;
                self.render_all(ui, shared, page.items);
            }
            if notice {
                let block = Block::plain(ui.intl().format(&m::loading_history()));
                let section = Section { key: REBUILDING.to_string(), blocks: vec![block] };
                ui.update(self.transcript, |document, _| document.set_section(section));
            }
            return;
        }
        if !older {
            open.rebuilding = false;
            open.poll_at = None;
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
        if page.projecting {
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
        self.mark_reviewed(ui);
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
        if !open.session.as_ref().is_some_and(|session| composer(session, false).can_send) {
            return;
        }
        let id = open.id.clone();
        let Some(text) = ui.get(self.input).map(|i| i.text().to_string()) else { return };
        if text.trim().is_empty() {
            return;
        }
        let again = self.sending.iter().find(|s| s.failed && s.session == id && s.text == text).map(|s| s.client_id.clone());
        let client_id = again.unwrap_or_else(|| shared.new_id());
        // Only this one is to be sent as a retry now: others of this task were given up on.
        self.sending.retain(|s| !(s.failed && s.session == id));
        self.sending.push(Sending { session: id.clone(), text: text.clone(), client_id: client_id.clone(), failed: false });
        ui.update(self.input, |input, cx| input.set_text(cx, ""));
        shared.store.set_draft(&id, "");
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
