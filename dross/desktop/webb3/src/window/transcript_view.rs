//! A conversation, as it happens: what a task has said, the text it's writing now, what's on its way to it, what it's doing
//! and what it's asking. Any page can have one. It's given a session to show, and if that's Webb's own thread, what Settings
//! says the thread shows (PARITY.md section 3.3). Whoever holds it gives it `news` and `tick`, and sends through `send`.
//!
//! The text is one `Document`, with one section for each item and, after those, one for each stream, each send, and what's
//! going on now. Only what changed is replaced, so what's shaped stays, and text as it's written is drawn at most once a
//! frame. Questions and approvals are real controls, in a column under the document in the same scrolling view.
use alloc::{boxed::Box, collections::{BTreeMap, BTreeSet}, string::{String, ToString}, sync::Arc, vec::Vec};
use super::{QUIET, Shared, find::{FindBar, FindEvent}, questions::QuestionForm, saves::SaveWanted, truncated};
use crate::api::{BackgroundTask, Command, InboxItem, Item, ItemBody, Page, Permission, Session, WebbDisplay};
use crate::display;
use crate::endpoints::{Answer, Api, ItemsQuery};
use crate::net::{News, PAGE, Request};
use crate::pending;
use crate::rules::{self, Age, composer};
use crate::streams::{Streams, replaces};
use crate::transcript::{self, ACTIVITY, Action, BACKGROUND, Context, FileCard, FileCards, Pictures};
use crate::{m, text, words};
use oscar_ui::{
    AnyId, Backend, Dialog, Event, Id, Key, OpenDialog, Ui,
    widgets::{Activated, Block, BlockRow, Button, Column, Document, DocumentPlace, Frame, Image, Picture, Row, Scroll, Section},
};
use serde_json::{Value, json};

/// How wide a conversation gets, however wide the window.
pub(super) const MAX_LINE: u32 = 780;
/// How many items a conversation keeps while its end is on show. Past this, the oldest go as new ones come, and scrolling
/// up brings them back. A frame of text costs about the same here as at 400: `examples/cost.rs`, with `live`.
const MAX_ENTRIES: usize = 2000;
/// How far back scrolling up goes, as a limit on what one conversation can keep, which is the most the server gives at once.
const MOST_ENTRIES: usize = 5000;
/// The most memory an open task's pictures may keep. Past this, the rest show by name.
pub const MAX_PICTURES: usize = 64 << 20;
/// The row that asks for earlier messages. Items' own keys come from the server and have an id in them.
const OLDER: &str = "older";
/// The note that a linked message isn't here.
const MISSING: &str = "missing";
/// The note that history is being rebuilt, at the end of the transcript.
const REBUILDING: &str = "rebuilding";
/// How often to ask again while the server rebuilds a task's history.
const PROJECTION_POLL: u64 = 2_000_000_000;
/// How long a final reply stays in view before it counts as seen.
const DWELL: u64 = 800_000_000;
/// How often to look at whether it's in view, while it's waiting to be seen.
const REVIEW_POLL: u64 = 200_000_000;
/// Text as it's written goes on screen this often, however fast it comes: about a frame.
const FLUSH: u64 = 33_000_000;
/// How often to look at whether a time on show has changed.
const AGE_TICK: u64 = 30_000_000_000;
/// How near the top of the view earlier messages start coming, in logical pixels.
const NEAR_TOP: u32 = 200;
/// How many pages back to look for where a task was left, and for the item a link named.
const MAX_BACK_PAGES: u32 = 5;
/// A text match against what's already here is only worth looking for among the newest.
const RECENT: usize = 16;
/// How Find reads what isn't loaded: pages of messages only, as it only looks at those.
const FIND_PAGE: i64 = 500;
const FIND_KINDS: &str = "userMessage,agentMessage";

struct Entry {
    item: Item,
    /// Whether it has a section in the document: some items have nothing to show, and some Webb's display hides.
    shown: bool,
    /// It's the last of a run of tools and thinking, and says when the run was.
    ends_run: bool,
    /// What its time says now.
    age: Option<Age>,
}

/// An open conversation.
struct Thread {
    id: String,
    epoch: i64,
    cursor: i64,
    has_more: bool,
    entries: Vec<Entry>,
    /// The rows opened in it.
    opened: BTreeSet<String>,
    pictures: Pictures,
    /// The shared files messages link to: which have been asked about, and what's come.
    file_cards: FileCards,
    cards_asked: BTreeSet<String>,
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
    streams: Streams,
    /// Streams with more to show, and when to show it.
    dirty: BTreeSet<String>,
    flush_at: Option<u64>,
    /// The streams finished items have taken the place of, by id. A word that comes late doesn't bring one back.
    finished: BTreeSet<String>,
    commands: Vec<Command>,
    /// They've been asked for, and the answer hasn't come.
    commands_asked: bool,
    /// Sends taken back here, whose words go back in the message box, and what went wrong taking one back.
    restoring: BTreeSet<String>,
    unsend_errors: BTreeMap<String, String>,
    /// The next-step box that takes an answer.
    answerable: Option<String>,
    /// What the document has after the items, in order.
    tail: Vec<String>,
    /// What it shows, if it's Webb's own thread. Only that has this.
    display: Option<WebbDisplay>,
    /// The item a link named, until it's found.
    target: Option<String>,
    /// Where it was left, until that's back.
    back: Option<DocumentPlace>,
    back_pages: u32,
    /// The linked item that isn't in this task, to say so.
    missing: bool,
    /// Where earlier messages have been asked for from, so as to ask once.
    older_asked: Option<i64>,
    /// The item Find has reached, which shows in full whatever Webb's display says.
    find_hit: Option<String>,
    age_at: Option<u64>,
}
impl Thread {
    fn new(id: &str, session: Option<Session>) -> Self {
        Self {
            id: id.to_string(),
            epoch: 0,
            cursor: 0,
            has_more: false,
            entries: Vec::new(),
            opened: BTreeSet::new(),
            pictures: Pictures::new(),
            file_cards: FileCards::new(),
            cards_asked: BTreeSet::new(),
            picture_bytes: 0,
            loaded: false,
            catching_up: false,
            again: false,
            reviewed: None,
            session,
            rebuilding: false,
            poll_at: None,
            streams: Streams::default(),
            dirty: BTreeSet::new(),
            flush_at: None,
            finished: BTreeSet::new(),
            commands: Vec::new(),
            commands_asked: true,
            restoring: BTreeSet::new(),
            unsend_errors: BTreeMap::new(),
            answerable: None,
            tail: Vec::new(),
            display: None,
            target: None,
            back: None,
            back_pages: 0,
            missing: false,
            older_asked: None,
            find_hit: None,
            age_at: None,
        }
    }
    fn harness(&self) -> Option<&str> {
        self.session.as_ref().and_then(|s| s.harness.as_deref())
    }
    /// Whether Webb's display hides this item. The item a link named and the Find hit always show.
    fn hidden(&self, item: &Item) -> bool {
        if self.target.as_deref() == Some(&item.id) || self.find_hit.as_deref() == Some(&item.id) {
            return false;
        }
        display::hides(self.webb_display(), display::item_category(item))
    }
    fn webb_display(&self) -> Option<&WebbDisplay> {
        self.display.as_ref()
    }
    fn at(&self, item: &str) -> Option<usize> {
        self.entries.iter().position(|e| e.item.id == item)
    }
    fn context<'a>(&'a self, ui_intl: &'a oscar_intl::Intl, now: Option<i64>) -> Context<'a> {
        Context { open: &self.opened, pictures: &self.pictures, file_cards: &self.file_cards, intl: ui_intl, now, ends_run: false, answerable: false, reveal: false }
    }
    /// An entry's section, by what it is now.
    fn section_of(&self, at: usize, intl: &oscar_intl::Intl, now: Option<i64>, query: Option<&str>) -> Option<Section> {
        let entry = self.entries.get(at)?;
        if self.hidden(&entry.item) {
            return None;
        }
        let reveal = self.find_hit.as_deref() == Some(&entry.item.id);
        let context = Context {
            ends_run: entry.ends_run,
            answerable: self.answerable.as_deref() == Some(&entry.item.id),
            reveal,
            ..self.context(intl, now)
        };
        let mut section = transcript::section(&entry.item, context)?;
        if let Some(query) = query.filter(|_| reveal) {
            super::find::mark(&mut section, query);
        }
        Some(section)
    }
    /// The key of the first section after this entry that's in the document, to put it before.
    fn key_after(&self, at: usize) -> String {
        self.entries[at + 1..].iter().find(|e| e.shown).map(|e| e.item.id.clone()).or_else(|| self.tail.first().cloned()).unwrap_or_default()
    }
    /// The newest next-step box, while there's no message after it and the task can be sent one.
    fn find_answerable(&self) -> Option<String> {
        let can_send = self.session.as_ref().is_some_and(|s| composer(s, false).can_send);
        for entry in self.entries.iter().rev() {
            match &entry.item.body {
                ItemBody::Tool(call) if call.is_next_step() => return can_send.then(|| entry.item.id.clone()),
                ItemBody::User(_) => return None,
                _ => {}
            }
        }
        None
    }
    fn in_run(&self, at: usize) -> bool {
        self.entries.get(at).is_some_and(|e| transcript::in_run(&e.item))
    }
    /// What's running in the background. Older machines only say through their running items.
    fn background_tasks(&self) -> (Vec<BackgroundTask>, i64) {
        let Some(session) = &self.session else { return (Vec::new(), 0) };
        let count = session.background_tasks_running;
        let details: Vec<BackgroundTask> = session.background_task_details.iter().filter_map(BackgroundTask::parse).collect();
        if !details.is_empty() || count == 0 || session.state == "running" {
            return (details, count);
        }
        let running: Vec<&Entry> = self.entries.iter().filter(|e| matches!(&e.item.body, ItemBody::Tool(call) if call.kind == "exec") && e.item.status == "running").collect();
        if running.len() as i64 != count {
            return (Vec::new(), count);
        }
        let tasks = running
            .iter()
            .filter_map(|entry| {
                let ItemBody::Tool(call) = &entry.item.body else { return None };
                let mut output = call.output_text();
                if let Some(stream) = self.streams.get(&call.call_id) {
                    output.push_str(&stream.text);
                }
                Some(BackgroundTask {
                    id: call.call_id.clone(),
                    title: call.title.clone(),
                    command: call.given.get("command").and_then(Value::as_str).map(str::to_string),
                    cwd: call.given.get("cwd").and_then(Value::as_str).map(str::to_string),
                    output,
                    output_truncated: false,
                })
            })
            .collect();
        (tasks, count)
    }
    /// Whether a stream's already been replaced by something here.
    fn replaced(&self, stream: &crate::streams::Stream) -> bool {
        self.finished.contains(&stream.id) || {
            let harness = self.harness();
            self.entries.iter().rev().take(RECENT).any(|e| !e.item.unfinished() && replaces(&e.item, stream, harness))
        }
    }
}

/// What a question or approval's button does.
enum Do {
    Answer(String),
    Skip(String),
    Reply(String, Value),
    Allow { permission: String, kind: String },
}

/// A question or approval in the conversation, with what's typed into it kept as long as it's the same one.
struct Card {
    key: String,
    revision: i64,
    group: Id<Column>,
    form: QuestionForm,
    /// The words of an approval.
    words: Option<Id<Document>>,
    buttons: Vec<(Id<Button>, Do)>,
}

pub(super) struct TranscriptView {
    pub(super) document: Id<Document>,
    pub(super) scroll: Id<Scroll>,
    /// Under the document, in the same view.
    forms: Id<Column>,
    find: FindBar,
    thread: Option<Thread>,
    cards: Vec<Card>,
    /// Whether its page is the one on show.
    showing: bool,
    /// When to look again at whether the final reply is in view, and how long it has been.
    review_check: Option<u64>,
    review_since: Option<u64>,
    /// Where each task was left, for coming back. A task left at its end has nothing here, and opens at its end.
    places: BTreeMap<String, DocumentPlace>,
    /// A picture that's been enlarged.
    enlarged: Option<OpenDialog>,
    /// Words of a send that was taken back, for the message box.
    restored: Option<Command>,
    find_was_closed: bool,
}

/// Asks for the pictures of an item that haven't been asked for yet, unless they wouldn't fit.
fn ask_for_pictures(thread: &mut Thread, shared: &mut Shared, item: &Item) {
    for blob in item.pictures() {
        if !thread.pictures.contains_key(blob) {
            thread.pictures.insert(blob.to_string(), None);
            if thread.picture_bytes < MAX_PICTURES {
                shared.ask(Request::Image(blob.to_string()));
            }
        }
    }
    for id in transcript::file_links(item) {
        if thread.cards_asked.insert(id.clone()) {
            shared.ask(Request::Api(Api::File(id)));
        }
    }
}

fn older_section<B: Backend>(ui: &Ui<B>) -> Section {
    let block = Block { row: Some(BlockRow { key: OLDER.to_string(), open: None }), ..Block::plain(ui.intl().format(&m::older())) };
    Section { key: OLDER.to_string(), blocks: vec![block] }
}

fn age_of(item: &Item, now: Option<i64>) -> Option<Age> {
    rules::age(item.created_at, now)
}

impl TranscriptView {
    /// Adds it to a column, where it takes what room's left.
    pub(super) fn build<B: Backend>(ui: &mut Ui<B>, parent: Id<Column>) -> Self {
        let find = FindBar::build(ui, parent);
        let frame = ui.add(parent, Frame::sunken());
        ui.set_flex(frame, 1);
        let scroll = ui.add(frame, Scroll::new().follow_end().report_scrolling());
        let thread = ui.add(scroll, Column::new());
        let document = ui.add(thread, Document::new().most_width(MAX_LINE));
        let forms = ui.add(thread, Column::new().padding(6).gap(8));
        ui.set_visible(forms, false);
        Self {
            document,
            scroll,
            forms,
            find,
            thread: None,
            cards: Vec::new(),
            showing: false,
            review_check: None,
            review_since: None,
            places: BTreeMap::new(),
            enlarged: None,
            restored: None,
            find_was_closed: false,
        }
    }

    /// The questions and approvals in view, as the server knows them: most of a short card, or a good part of a tall one, as
    /// the web client counts them.
    pub(super) fn cards_in_view<B: Backend>(&self, ui: &mut Ui<B>) -> Vec<String> {
        if self.cards.is_empty() {
            return Vec::new();
        }
        let shown = ui.describe();
        let rect_of = |id: AnyId| shown.iter().find(|info| info.id == id && info.shown).map(|info| info.rect);
        let Some(view) = rect_of(self.scroll.into()) else { return Vec::new() };
        self.cards
            .iter()
            .filter(|card| {
                rect_of(card.group.into()).is_some_and(|card| {
                    let top = card.y.max(view.y);
                    let bottom = (card.y + card.h as i32).min(view.y + view.h as i32);
                    bottom - top >= (card.h as i32 * 6 / 10).min(120)
                })
            })
            .map(|card| card.key.clone())
            .collect()
    }

    /// The session open here, once what it has said has come.
    pub(super) fn ready_id(&self) -> Option<&str> {
        self.thread.as_ref().filter(|t| t.loaded).map(|t| t.id.as_str())
    }

    /// The session open here, shown or not.
    pub(super) fn open_id(&self) -> Option<&str> {
        self.thread.as_ref().map(|t| t.id.as_str())
    }

    /// Its row, as last heard.
    pub(super) fn session(&self) -> Option<&Session> {
        self.thread.as_ref().and_then(|t| t.session.as_ref())
    }

    /// Whether Find has just closed, once, so that the keyboard can go back where it was.
    pub(super) fn take_find_closed(&mut self) -> bool {
        core::mem::take(&mut self.find_was_closed)
    }

    /// Words of a send taken back, once, for the message box.
    pub(super) fn take_restored(&mut self) -> Option<Command> {
        self.restored.take()
    }

    pub(super) fn set_showing<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, showing: bool) {
        let was = core::mem::replace(&mut self.showing, showing);
        self.note_seen(shared);
        self.mark_reviewed(ui);
        if showing && !was {
            if let Some(thread) = &self.thread {
                // A stream carries one session, and another page may have had it.
                shared.watch(Some(&thread.id));
            }
            self.flush_streams(ui, shared);
            self.schedule_ages(ui, shared);
        }
    }

    pub(super) fn focus_changed<B: Backend>(&mut self, ui: &Ui<B>, shared: &Shared) {
        if !shared.focused {
            self.review_since = None;
        }
        self.mark_reviewed(ui);
    }

    /// Opens a session here, at its end, or where it was left, or if `item` is given, at that.
    pub(super) fn open<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, id: &str, item: Option<&str>) {
        if self.thread.as_ref().is_some_and(|t| t.id == id) {
            if let Some(item) = item {
                self.jump(ui, shared, item);
            }
            return;
        }
        self.leave(ui, shared);
        let mut thread = Thread::new(id, shared.session(id).cloned());
        thread.target = item.map(str::to_string);
        thread.back = if item.is_none() { self.places.get(id).cloned() } else { None };
        self.thread = Some(thread);
        match item {
            Some(item) => shared.ask(Request::OpenAt { session: id.to_string(), item: item.to_string() }),
            None => shared.ask(Request::Open(id.to_string())),
        }
        shared.watch(Some(id));
        shared.ask(Request::Api(Api::Commands(id.to_string())));
        // A link can lead to a task no list has.
        if shared.session(id).is_none() {
            shared.ask(Request::Api(Api::Session(id.to_string())));
        }
        self.session_changed(ui, shared);
        self.sync_cards(ui, shared);
        self.schedule_ages(ui, shared);
    }

    /// Closes what's open, which nothing shows any more, noting where it was left.
    pub(super) fn leave<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let Some(thread) = self.thread.take() else { return };
        let at_end = ui.get(self.scroll).is_none_or(Scroll::at_end);
        match ui.get(self.document).and_then(Document::first_visible).filter(|_| !at_end) {
            Some(place) => {
                self.places.insert(thread.id, place);
            }
            None => {
                self.places.remove(&thread.id);
            }
        }
        ui.update(self.document, |document, _| document.clear());
        self.remove_cards(ui);
        self.find.close(ui);
        self.review_check = None;
        self.review_since = None;
        shared.ask(Request::ForgetImages);
        shared.watch(None);
    }

    pub(super) fn wake_at(&self) -> Option<u64> {
        let thread = self.thread.as_ref();
        [
            self.review_check,
            thread.and_then(|t| t.poll_at),
            thread.and_then(|t| t.flush_at).filter(|_| self.showing),
            thread.and_then(|t| t.age_at).filter(|_| self.showing),
            self.find.wake_at(),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    pub(super) fn tick<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, now: u64) {
        if let Some(thread) = &mut self.thread
            && thread.poll_at.is_some_and(|at| at <= now)
        {
            thread.poll_at = None;
            shared.ask(Request::Open(thread.id.clone()));
        }
        if self.review_check.is_some_and(|at| at <= now) {
            self.look_for_review(ui, shared, now);
        }
        if self.showing && self.thread.as_ref().is_some_and(|t| t.flush_at.is_some_and(|at| at <= now)) {
            self.flush_streams(ui, shared);
        }
        if self.showing && self.thread.as_ref().is_some_and(|t| t.age_at.is_some_and(|at| at <= now)) {
            self.refresh_ages(ui, shared);
        }
        if self.find.due(now) {
            self.find_query_changed(ui, shared);
        }
    }

    /// Whether the event was for this.
    pub(super) fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        if let Some(dialog) = &self.enlarged
            && dialog.handle(&event).is_some()
        {
            dialog.close(ui);
            self.enlarged = None;
            return true;
        }
        for at in 0..self.cards.len() {
            if self.cards[at].form.handle(ui, shared, event) {
                return true;
            }
        }
        // Its Find isn't for a window that's showing something else.
        match if self.showing { self.find.handle(ui, event) } else { FindEvent::Not } {
            FindEvent::Not => {}
            FindEvent::Used => return true,
            FindEvent::Step(step) => {
                self.find_step(ui, shared, step);
                return true;
            }
            FindEvent::Closed => {
                self.find_closed(ui, shared);
                return true;
            }
        }
        match event {
            Event::Scrolled(id) if id == self.scroll => self.scrolled(ui, shared),
            Event::UnhandledKey { key: Key::PageUp, .. } if self.showing => {
                ui.update(self.scroll, |scroll, cx| scroll.page(cx, -1));
            }
            Event::UnhandledKey { key: Key::PageDown, .. } if self.showing => {
                ui.update(self.scroll, |scroll, cx| scroll.page(cx, 1));
            }
            Event::UnhandledKey { key: Key::Character('f' | 'F'), mods } if self.showing && mods.shortcut() && self.thread.is_some() => {
                self.show_find(ui);
            }
            Event::Activated(id) => return self.activated(ui, shared, id),
            _ => return false,
        }
        true
    }

    fn activated<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, id: AnyId) -> bool {
        if id == self.document {
            match ui.update(self.document, |document, _| document.take_activated()).flatten() {
                Some(Activated::Row(key)) => self.use_row(ui, shared, key),
                Some(Activated::Link(url)) => match Action::parse(&url) {
                    Some(action) => self.act(ui, shared, action),
                    None => shared.follow(ui, self.document, &url),
                },
                Some(Activated::Image(blob)) => self.enlarge(ui, &blob),
                None => {}
            }
            return true;
        }
        let card = self.cards.iter().position(|card| card.buttons.iter().any(|(button, _)| id == *button));
        if let Some(at) = card {
            self.use_card_button(ui, shared, at, id);
            return true;
        }
        for card in &self.cards {
            if let Some(words) = card.words.filter(|words| id == *words) {
                if let Some(Activated::Link(url)) = ui.update(words, |document, _| document.take_activated()).flatten() {
                    shared.follow(ui, words, &url);
                }
                return true;
            }
        }
        false
    }

    /// A picture at the size it was kept, over the window.
    fn enlarge<B: Backend>(&mut self, ui: &mut Ui<B>, blob: &str) {
        let Some(picture) = self.thread.as_ref().and_then(|t| t.pictures.get(blob)).cloned().flatten() else { return };
        let mut form = Dialog::new(ui, m::picture()).dismiss(m::close()).max_size(crate::image::KEPT_WIDTH + 24, crate::image::KEPT_HEIGHT + 90);
        let body = form.body();
        let name = ui.intl().format(&m::picture());
        form.window().add(body, Image::new(name).picture(picture));
        self.enlarged = form.open(ui).ok();
    }

    /// What's only about the open session.
    pub(super) fn take_news<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, news: News) {
        match news {
            News::Image { blob, picture } => {
                for card in &mut self.cards {
                    card.form.picture_arrived(ui, &blob, &picture);
                }
                self.picture_arrived(ui, shared, blob, picture);
            }
            News::Item(session, item) => {
                if self.thread.as_ref().is_some_and(|t| t.id == session && t.loaded) {
                    if let Some(thread) = &mut self.thread {
                        thread.cursor = thread.cursor.max(item.seq);
                    }
                    self.upsert(ui, shared, item);
                    self.after_items(ui, shared);
                }
            }
            News::TaskStale(session) => {
                self.catch_up(shared, &session);
                let Some(thread) = self.thread.as_mut().filter(|t| t.id == session && t.loaded) else { return };
                if !core::mem::replace(&mut thread.commands_asked, true) {
                    shared.ask(Request::Api(Api::Commands(session)));
                }
            }
            News::TaskReset(session) => {
                if self.thread.as_ref().is_some_and(|t| t.id == session) {
                    shared.ask(Request::Open(session));
                }
            }
            News::Page { session, page, older } => self.page(ui, shared, &session, page, older),
            News::CaughtUp { session, page, count } => self.caught_up(ui, shared, &session, page, count),
            News::Delta(delta) => self.delta(ui, delta),
            News::Streams { session, streams } => {
                let Some(thread) = self.thread.as_mut().filter(|t| t.id == session) else { return };
                let (gone, changed) = thread.streams.snapshot(&streams);
                thread.dirty.extend(changed);
                self.streams_gone(ui, shared, &gone);
                self.schedule_flush(ui);
            }
            News::StreamsEnded { session, streams } => {
                let Some(thread) = self.thread.as_mut().filter(|t| t.id == session) else { return };
                let gone = thread.streams.end(streams.iter().map(String::as_str));
                self.streams_gone(ui, shared, &gone);
            }
            News::Command(command) => self.command(ui, shared, command),
            _ => {}
        }
    }

    /// What everyone hears.
    pub(super) fn news<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, news: &News) {
        match news {
            News::Lists { .. } => {
                self.session_changed(ui, shared);
                self.sync_cards(ui, shared);
            }
            News::Answer(Answer::File(file)) => self.file_card_arrived(ui, shared, &file.id, FileCard::Known(Box::new(file.clone()))),
            News::ApiFailed { call: Api::File(id), status, .. } => {
                self.file_card_arrived(ui, shared, id, if *status == Some(404) { FileCard::Gone } else { FileCard::Failed });
            }
            // The Inbox has come on its own.
            News::Answer(Answer::Permissions(_)) => self.sync_cards(ui, shared),
            News::Session(_) | News::Answer(Answer::Session(_)) => self.session_changed(ui, shared),
            News::Answer(Answer::Commands { session, commands }) => {
                if let Some(thread) = self.thread.as_mut().filter(|t| t.id == *session) {
                    thread.commands_asked = false;
                    // A send still on its way isn't one the server knows of yet.
                    let local: Vec<Command> = thread
                        .commands
                        .drain(..)
                        .filter(|c| c.id.starts_with(LOCAL) && !commands.iter().any(|known| known.client_message_id == c.client_message_id))
                        .collect();
                    thread.commands = local;
                    thread.commands.extend(commands.iter().cloned());
                    self.sends_changed(ui, shared);
                }
            }
            News::Answer(Answer::Command(command)) => self.command(ui, shared, command.clone()),
            News::Answer(Answer::WebbDisplay(_)) if self.thread.as_ref().is_some_and(|t| t.display.is_some()) => {
                self.set_display(ui, shared, shared.webb_display().clone());
            }
            News::Answer(Answer::Items { session, page }) if self.open_id() == Some(session.as_str()) => self.find_page(ui, shared, page),
            // Its card goes when the list says it's gone.
            News::Answer(Answer::Done(Api::AnswerInbox { .. })) => shared.refresh(),
            News::ApiFailed { call, status: _, why } => self.call_failed(ui, shared, call, why),
            _ => {}
        }
    }

    /// What's open is Webb's own thread, which shows what Settings says. The Webb tab knows that before there's a row to
    /// say so, and says so first, so that nothing shows that shouldn't.
    pub(super) fn is_webbs_thread<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        shared.want_webb_display();
        self.set_display(ui, shared, shared.webb_display().clone());
        self.session_changed(ui, shared);
    }

    /// What Webb's thread shows has changed: everything that it hides goes, and what it shows comes back.
    fn set_display<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, display: WebbDisplay) {
        let Some(thread) = &mut self.thread else { return };
        if thread.display.as_ref() == Some(&display) {
            return;
        }
        thread.display = Some(display);
        let items: Vec<Item> = thread.entries.drain(..).map(|e| e.item).collect();
        self.render_all(ui, shared, items);
    }

    fn call_failed<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, call: &Api, why: &str) {
        let Some(thread) = &mut self.thread else { return };
        match call {
            Api::Unsend { session, message, .. } if *session == thread.id => {
                thread.restoring.remove(message);
                thread.unsend_errors.insert(message.clone(), why.to_string());
                self.sends_changed(ui, shared);
            }
            Api::AnswerInbox { id, .. } => {
                if let Some(card) = self.cards.iter().find(|card| card.key == format!("inbox:{id}")) {
                    for (button, _) in &card.buttons {
                        ui.set_enabled(*button, true);
                    }
                    shared.say_plain(ui, why);
                }
            }
            _ => {}
        }
    }

    /// While it's on show, what it has done is seen.
    fn note_seen(&self, shared: &mut Shared) {
        if self.showing
            && let Some(session) = self.session()
        {
            shared.store.set_seen(&session.id, session.last_activity_at.unwrap_or(0));
        }
    }

    /// The session's row has changed, or may have.
    pub(super) fn session_changed<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let Some(thread) = &mut self.thread else { return };
        if let Some(session) = shared.session(&thread.id) {
            thread.session = Some(session.clone());
        }
        if thread.display.is_none() && thread.session.as_ref().is_some_and(display::is_webb) {
            return self.is_webbs_thread(ui, shared);
        }
        if let Some(session) = &thread.session
            && thread.epoch != 0
            && session.epoch != 0
            && session.epoch != thread.epoch
        {
            let (id, epoch) = (session.id.clone(), session.epoch);
            shared.ask(Request::Open(id));
            thread.epoch = epoch;
        }
        self.sync_answerable(ui, shared);
        self.sync_tail(ui, shared);
        self.note_seen(shared);
        self.mark_reviewed(ui);
    }

    /// The final reply that hasn't been reported as seen, if the task has finished with it: text it shows while still
    /// working isn't its final reply.
    fn review_target(&self) -> Option<(String, String)> {
        let thread = self.thread.as_ref()?;
        let session = thread.session.as_ref()?;
        if !thread.loaded || session.reviewed || session.is_busy() {
            return None;
        }
        let item = session.final_item.as_ref().filter(|item| thread.reviewed.as_ref() != Some(*item))?;
        thread.entries.iter().any(|e| e.shown && e.item.id == *item).then(|| (session.id.clone(), item.clone()))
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

    /// The end of a section is inside the view, with room on screen, as the web client's `review.ts` has it.
    fn end_in_view<B: Backend>(&self, ui: &Ui<B>, key: &str) -> bool {
        let (Some(scroll), Some(document)) = (ui.get(self.scroll), ui.get(self.document)) else { return false };
        let Some(rect) = document.section_rect(key) else { return false };
        let (view, height) = (scroll.view() as i32, rect.h as i32);
        if view <= 0 || height <= 0 {
            return false;
        }
        let bottom = rect.y + height - scroll.offset() as i32;
        bottom <= view + 2 && bottom > height.min(24)
    }

    /// A final reply counts as seen only once its task's page has been on show, in the focused window, with the end of
    /// the reply in view, for a moment. A row in a list or a task behind another page doesn't count.
    fn look_for_review<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, now: u64) {
        let Some((session, item)) = self.review_target() else {
            self.review_check = None;
            self.review_since = None;
            return;
        };
        let in_view = self.showing && shared.focused && self.end_in_view(ui, &item);
        if !in_view {
            self.review_since = None;
        } else if now.saturating_sub(*self.review_since.get_or_insert(now)) >= DWELL {
            if let Some(thread) = &mut self.thread {
                thread.reviewed = Some(item.clone());
            }
            self.review_since = None;
            self.review_check = None;
            shared.ask(Request::Reviewed { session, item });
            return;
        }
        self.review_check = Some(now + REVIEW_POLL);
    }

    fn scrolled<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let near_top = ui.get(self.scroll).is_some_and(|scroll| scroll.offset() < NEAR_TOP);
        if near_top {
            self.ask_older(shared);
        }
    }

    /// Asks for earlier messages, once for each place they'd start from. Scrolling up does this, as does the row that says so.
    fn ask_older(&mut self, shared: &mut Shared) {
        let Some(thread) = self.thread.as_mut().filter(|t| t.has_more && t.entries.len() < MOST_ENTRIES) else { return };
        let Some(first) = thread.entries.first().map(|e| e.item.ord) else { return };
        if thread.older_asked != Some(first) {
            thread.older_asked = Some(first);
            shared.ask(Request::Older(thread.id.clone(), first));
        }
    }

    /// A picture came, or won't. Everything that shows it changes, and what's in view stays.
    fn picture_arrived<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &Shared, blob: String, picture: Option<Arc<Picture>>) {
        let Some(thread) = &mut self.thread else { return };
        // One asked for by a task that has since closed.
        if !thread.pictures.contains_key(&blob) {
            return;
        }
        let Some(picture) = picture else { return };
        let size = picture.pixels().len() * 4;
        if thread.picture_bytes + size > MAX_PICTURES {
            return;
        }
        thread.picture_bytes += size;
        thread.pictures.insert(blob.clone(), Some(picture));
        let now = shared.now();
        let query = self.find.query();
        let changed: Vec<Section> = (0..thread.entries.len())
            .filter(|at| thread.entries[*at].shown && thread.entries[*at].item.pictures().contains(&blob.as_str()))
            .filter_map(|at| thread.section_of(at, ui.intl(), now, query))
            .collect();
        for section in changed {
            self.replace_section(ui, section);
        }
    }

    /// What a message links to has come. Everything that shows it changes, and what's in view stays.
    fn file_card_arrived<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &Shared, id: &str, card: FileCard) {
        let Some(thread) = self.thread.as_mut().filter(|thread| thread.cards_asked.contains(id)) else { return };
        thread.file_cards.insert(id.to_string(), card);
        let now = shared.now();
        let query = self.find.query();
        let changed: Vec<Section> = (0..thread.entries.len())
            .filter(|at| thread.entries[*at].shown && transcript::file_links(&thread.entries[*at].item).iter().any(|link| link == id))
            .filter_map(|at| thread.section_of(at, ui.intl(), now, query))
            .collect();
        for section in changed {
            self.replace_section(ui, section);
        }
    }

    /// Replaces a section. What's in view stays.
    fn replace_section<B: Backend>(&self, ui: &mut Ui<B>, section: Section) {
        ui.update(self.scroll, |scroll, cx| scroll.hold_position(cx));
        ui.update(self.document, |document, _| document.set_section(section));
    }

    fn use_row<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, key: String) {
        if key == OLDER {
            if let Some(thread) = &mut self.thread {
                // The row is also how to try again.
                thread.older_asked = None;
            }
            return self.ask_older(shared);
        }
        let Some(thread) = &mut self.thread else { return };
        if !thread.opened.remove(&key) {
            thread.opened.insert(key.clone());
        }
        let Some((owner, _)) = key.rsplit_once('#') else { return };
        if owner.starts_with("stream:") {
            let stream = owner.trim_start_matches("stream:").to_string();
            thread.dirty.insert(stream);
            return self.flush_streams(ui, shared);
        }
        if owner.starts_with("send:") || owner == BACKGROUND {
            return self.sync_tail(ui, shared);
        }
        let Some(at) = thread.at(owner) else { return };
        let section = thread.section_of(at, ui.intl(), shared.now(), self.find.query());
        if let Some(section) = section {
            self.replace_section(ui, section);
        }
    }

    /// A link that does something.
    fn act<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, action: Action) {
        let Some(thread) = &mut self.thread else { return };
        let session = thread.id.clone();
        match action {
            Action::SendNow(message) => {
                shared.ask(Request::Api(Api::SendNow { session, message, client_id: shared.new_id() }));
            }
            Action::Unsend(message) => {
                thread.unsend_errors.remove(&message);
                thread.restoring.insert(message.clone());
                shared.ask(Request::Api(Api::Unsend { session, message, client_id: shared.new_id() }));
                self.sends_changed(ui, shared);
            }
            Action::Dismiss(message) => {
                thread.unsend_errors.remove(&message);
                shared.ask(Request::Api(Api::Unsend { session, message, client_id: shared.new_id() }));
            }
            Action::Say(words) => {
                let client_id = shared.new_id();
                self.send(ui, shared, &words, client_id);
            }
            Action::SaveFile(id) => {
                if let Some(FileCard::Known(file)) = thread.file_cards.get(&id) {
                    shared.save(SaveWanted::file(file));
                }
            }
            Action::SaveAttachment { blob, name } => shared.save(SaveWanted::attachment(&blob, &name)),
        }
    }

    /// Sends a message of only words to the open session.
    pub(super) fn send<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, words: &str, client_id: String) {
        let Some(session) = self.open_id().map(str::to_string) else { return };
        shared.ask(Request::Send { session, text: words.to_string(), client_id: client_id.clone() });
        self.sending(ui, shared, json!({"content": [{"type": "text", "text": words}], "delivery": "auto"}), &client_id);
    }

    /// A message to the open session shows as on its way at once, and the view goes back to its end. `payload` is what's sent.
    pub(super) fn sending<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, payload: Value, client_id: &str) {
        let Some(thread) = &mut self.thread else { return };
        let session = thread.id.clone();
        thread.commands.retain(|c| !(c.id.starts_with(LOCAL) && c.client_message_id.as_deref() == Some(client_id)));
        // Without a clock, nothing already in the transcript can count as its copy.
        let created_at = shared.now().unwrap_or(i64::MAX / 2);
        let local = json!({
            "id": format!("{LOCAL}{client_id}"), "sessionId": session, "kind": "send", "state": "queued", "clientMessageId": client_id,
            "payload": payload, "createdAt": created_at,
        });
        thread.commands.extend(Command::parse(&local));
        self.sends_changed(ui, shared);
        ui.update(self.scroll, |scroll, cx| scroll.scroll_to(cx, u32::MAX));
    }

    /// It didn't arrive, or isn't known to have.
    pub(super) fn send_failed<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, client_id: &str) {
        let Some(thread) = &mut self.thread else { return };
        thread.commands.retain(|c| !(c.id.starts_with(LOCAL) && c.client_message_id.as_deref() == Some(client_id)));
        self.sends_changed(ui, shared);
    }

    fn command<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, command: Command) {
        let Some(thread) = &mut self.thread else { return };
        if command.session_id.as_deref().is_some_and(|session| session != thread.id) {
            return;
        }
        if command.kind == "unsend"
            && command.state == "applied"
            && let Some(message) = command.payload.get("messageId").and_then(Value::as_str)
        {
            for send in thread.commands.iter_mut().filter(|c| c.kind == "send" && c.client_message_id.as_deref() == Some(message)) {
                send.state = String::from("canceled");
            }
        }
        thread.commands.retain(|c| c.id != command.id && !(c.id.starts_with(LOCAL) && c.client_message_id == command.client_message_id));
        thread.commands.insert(0, command);
        // Taken back: its words go back in the message box.
        let restored = thread.commands.iter().find(|c| {
            c.kind == "send" && c.state == "canceled" && c.client_message_id.as_ref().is_some_and(|id| thread.restoring.contains(id))
        });
        if let Some(send) = restored {
            self.restored = Some(send.clone());
            if let Some(id) = &send.client_message_id {
                let id = id.clone();
                thread.restoring.remove(&id);
            }
        }
        self.sends_changed(ui, shared);
    }

    fn sends_changed<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        self.sync_tail(ui, shared);
    }

    /// Text as it's written. It's only kept until the next frame says to show it.
    fn delta<B: Backend>(&mut self, ui: &Ui<B>, delta: crate::api::Delta) {
        let Some(thread) = self.thread.as_mut().filter(|t| delta.session.is_empty() || t.id == delta.session) else { return };
        if thread.streams.receive(&delta) {
            thread.dirty.insert(delta.stream);
        }
        self.schedule_flush(ui);
    }

    fn schedule_flush<B: Backend>(&mut self, ui: &Ui<B>) {
        let Some(thread) = &mut self.thread else { return };
        if !thread.dirty.is_empty() && thread.flush_at.is_none() {
            thread.flush_at = Some(ui.backend().now() + FLUSH);
        }
    }

    /// Shows what's been written since the last frame.
    fn flush_streams<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let Some(thread) = &mut self.thread else { return };
        thread.flush_at = None;
        if thread.dirty.is_empty() {
            return;
        }
        // What's been replaced meanwhile doesn't come back.
        let replaced: Vec<String> = thread.streams.open().iter().filter(|s| thread.dirty.contains(&s.id) && thread.replaced(s)).map(|s| s.id.clone()).collect();
        let gone = thread.streams.end(replaced.iter().map(String::as_str));
        for id in &gone {
            thread.dirty.remove(id);
        }
        self.streams_gone(ui, shared, &gone);
        self.sync_tail(ui, shared);
    }

    fn streams_gone<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, gone: &[String]) {
        let Some(thread) = &mut self.thread else { return };
        for id in gone {
            thread.dirty.remove(id);
        }
        if !gone.is_empty() {
            self.sync_tail(ui, shared);
        }
    }

    /// Brings what comes after the items up to date: the streams with more to show, each send, and what's going on now.
    fn sync_tail<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let Some(thread) = &mut self.thread else { return };
        let now = shared.now();
        let intl = ui.intl();
        let context = Context { open: &thread.opened, pictures: &thread.pictures, file_cards: &thread.file_cards, intl, now, ends_run: false, answerable: false, reveal: false };
        let (tasks, count) = thread.background_tasks();
        let display = thread.display.as_ref();
        let mut wanted: Vec<(String, Option<Section>)> = Vec::new();
        for stream in thread.streams.open() {
            let hides = match stream.kind.as_str() {
                "reasoning" => display::hides(display, Some("thinking")),
                "output" => display::hides(display, Some("tools")),
                _ => false,
            };
            if !stream.shown() || hides || tasks.iter().any(|t| t.id == stream.id) {
                continue;
            }
            let key = transcript::stream_key(&stream.id);
            let fresh = thread.dirty.contains(&stream.id) || !thread.tail.contains(&key);
            wanted.push((key, if fresh { transcript::stream_section(stream, context) } else { None }));
        }
        if let Some(session) = &thread.session {
            let open = thread.commands.iter().any(|c| c.kind == "send" && c.state != "applied" && c.state != "canceled");
            if open {
                let messages = pending::shown_messages(thread.entries.iter().map(|e| &e.item), &thread.commands, thread.harness());
                for send in pending::shown_waiting(pending::waiting_sends(&thread.commands, &messages)) {
                    if display::hides(display, display::text_category(&send.text(), pending::attachment_count(send) != 0, send.from_webb3())) {
                        continue;
                    }
                    let id = send.client_message_id.as_deref().unwrap_or("");
                    let mut row = pending::send_row(send, &thread.commands, session, thread.unsend_errors.get(id).map(String::as_str));
                    if send.id.starts_with(LOCAL) {
                        // The server hasn't heard of it, so there's nothing yet to take back.
                        row.unsend = false;
                    }
                    let section = transcript::send_section(send, &row, context);
                    wanted.push((section.key.clone(), Some(section)));
                }
            }
        }
        if thread.rebuilding {
            let block = Block::plain(intl.format(&m::loading_history()));
            wanted.push((REBUILDING.to_string(), Some(Section { key: REBUILDING.to_string(), blocks: vec![block] })));
        }
        if let Some(session) = &thread.session {
            if count > 0 {
                wanted.push((BACKGROUND.to_string(), Some(transcript::background_section(&tasks, count, context))));
            }
            let waiting_state = matches!(session.state.as_str(), "awaitingApproval" | "awaitingInput" | "error");
            let working = session.is_working() && !waiting_state;
            if working && (session.state == "running" || count == 0)
                && let Some(words) = words::status(rules::task_status(session))
            {
                let what = intl.format(&words);
                let line = intl.format(&m::activity_now(what.as_str()));
                wanted.push((ACTIVITY.to_string(), Some(transcript::activity_section(&line))));
            }
        }
        let was = core::mem::take(&mut thread.tail);
        thread.tail = wanted.iter().map(|(key, _)| key.clone()).collect();
        thread.dirty.clear();
        ui.update(self.scroll, |scroll, cx| scroll.hold_position(cx));
        ui.update(self.document, |document, _| {
            for key in was.iter().filter(|key| !wanted.iter().any(|(k, _)| k == *key)) {
                document.remove_section(key);
            }
            for at in 0..wanted.len() {
                let Some(section) = wanted[at].1.take() else { continue };
                if was.contains(&wanted[at].0) {
                    document.set_section(section);
                } else {
                    let before = wanted[at + 1..].iter().find(|(key, _)| was.contains(key)).map_or("", |(key, _)| key.as_str());
                    document.insert_section(section, before);
                }
            }
        });
    }

    /// Takes the question and approval cards off the screen.
    fn remove_cards<B: Backend>(&mut self, ui: &mut Ui<B>) {
        for card in self.cards.drain(..) {
            ui.remove(card.group);
        }
        ui.set_visible(self.forms, false);
    }

    /// Questions and approvals for this session, in the conversation. Those that haven't changed are left alone, so that
    /// what's being typed into one stays.
    fn sync_cards<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let Some(thread) = &self.thread else { return };
        let id = thread.id.clone();
        let items: Vec<&InboxItem> = shared
            .inbox
            .iter()
            .filter(|i| i.session_id.as_deref() == Some(&id) && i.state == "open" && matches!(i.kind.as_str(), "question" | "approval"))
            .collect();
        let permissions: Vec<&Permission> = shared.permissions.iter().filter(|p| p.session == id && !p.questions.is_empty()).collect();
        let wanted: Vec<(String, i64)> = items
            .iter()
            .map(|i| (format!("inbox:{}", i.id), i.revision))
            .chain(permissions.iter().map(|p| (format!("perm:{}", p.id), 0)))
            .collect();
        let mut kept = Vec::new();
        for card in self.cards.drain(..) {
            if wanted.iter().any(|(key, revision)| *key == card.key && *revision == card.revision) {
                kept.push(card);
            } else {
                ui.remove(card.group);
            }
        }
        self.cards = kept;
        let mut pictures = Vec::new();
        for item in items {
            if !self.cards.iter().any(|c| c.key == format!("inbox:{}", item.id)) {
                self.add_inbox_card(ui, item);
                pictures.extend(self.cards.last().map_or(Vec::new(), |card| card.form.wanted_pictures()));
            }
        }
        for permission in permissions {
            if !self.cards.iter().any(|c| c.key == format!("perm:{}", permission.id)) {
                self.add_permission_card(ui, permission);
                pictures.extend(self.cards.last().map_or(Vec::new(), |card| card.form.wanted_pictures()));
            }
        }
        for blob in pictures {
            shared.ask(Request::Image(blob));
        }
        ui.set_visible(self.forms, !self.cards.is_empty());
    }

    fn add_inbox_card<B: Backend>(&mut self, ui: &mut Ui<B>, item: &InboxItem) {
        let group = ui.add(self.forms, Column::new().gap(4));
        let mut form = QuestionForm::default();
        let mut words = None;
        let mut buttons = Vec::new();
        if item.kind == "question" && !item.questions.is_empty() {
            form.add(ui, group, &item.questions);
            let row = ui.add(group, Row::new().gap(4));
            buttons.push((ui.add(row, Button::new(m::answer())), Do::Answer(item.id.clone())));
            buttons.push((ui.add(row, Button::new(m::skip())), Do::Skip(item.id.clone())));
        } else {
            let document = ui.add(group, Document::new());
            let blocks = if item.kind == "approval" { transcript::approval_blocks(item, ui.intl()) } else { crate::markdown::blocks(&truncated(&text::strip_ansi(&item.text))) };
            ui.update(document, |document, _| document.set_sections(vec![Section { key: String::from("body"), blocks }]));
            words = Some(document);
            let row = ui.add(group, Row::new().gap(4));
            if item.kind == "approval" {
                buttons.push((ui.add(row, Button::new(m::allow())), Do::Reply(item.id.clone(), json!({"action": "approve"}))));
                buttons.push((ui.add(row, Button::new(m::deny())), Do::Reply(item.id.clone(), json!({"action": "deny"}))));
            } else {
                buttons.push((ui.add(row, Button::new(m::skip())), Do::Skip(item.id.clone())));
            }
        }
        self.cards.push(Card { key: format!("inbox:{}", item.id), revision: item.revision, group, form, words, buttons });
    }

    /// Claude's question tool, and Codex's: a permission that asks questions.
    fn add_permission_card<B: Backend>(&mut self, ui: &mut Ui<B>, permission: &Permission) {
        let group = ui.add(self.forms, Column::new().gap(4));
        let mut form = QuestionForm::default();
        form.add(ui, group, &permission.questions);
        let row = ui.add(group, Row::new().gap(4));
        let answer = ui.add(row, Button::new(m::answer()));
        let skip = ui.add(row, Button::new(m::skip()));
        let buttons = vec![
            (answer, Do::Allow { permission: permission.id.clone(), kind: String::from("allowOnce") }),
            (skip, Do::Allow { permission: permission.id.clone(), kind: String::from("deny") }),
        ];
        self.cards.push(Card { key: format!("perm:{}", permission.id), revision: 0, group, form, words: None, buttons });
    }

    fn use_card_button<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, at: usize, id: AnyId) {
        let card = &self.cards[at];
        let Some((_, action)) = card.buttons.iter().find(|(button, _)| id == *button) else { return };
        match action {
            Do::Answer(item) => {
                // Nothing happens until every question has one.
                let Some(answers) = card.form.answers(ui) else { return };
                card.form.clear_secrets(ui);
                shared.ask(Request::Api(Api::AnswerInbox { id: item.clone(), body: json!({"action": "answer", "answers": answers}) }));
            }
            Do::Skip(item) => shared.ask(Request::Api(Api::AnswerInbox { id: item.clone(), body: json!({"action": "skip"}) })),
            Do::Reply(item, body) => shared.ask(Request::Api(Api::AnswerInbox { id: item.clone(), body: body.clone() })),
            Do::Allow { permission, kind } => {
                let answers = card.form.answers(ui);
                // Allowing needs its questions answered. Denying doesn't.
                if answers.is_none() && kind.starts_with("allow") {
                    return;
                }
                card.form.clear_secrets(ui);
                let answers = answers.unwrap_or_default();
                shared.ask(Request::Permission { id: permission.clone(), decision: kind.clone(), answers, client_id: shared.new_id() });
            }
        }
        // Until it's gone, or the server said no.
        for (button, _) in &card.buttons {
            ui.set_enabled(*button, false);
        }
    }

    fn catch_up(&mut self, shared: &mut Shared, session: &str) {
        let Some(thread) = &mut self.thread else { return };
        if thread.id != session || !thread.loaded {
            return;
        }
        if thread.catching_up {
            thread.again = true;
        } else {
            thread.catching_up = true;
            shared.ask(Request::CatchUp(session.to_string(), thread.cursor));
        }
    }

    fn page<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, session: &str, page: Page, older: bool) {
        let Some(thread) = self.thread.as_mut().filter(|t| t.id == session) else { return };
        if page.projecting && !older {
            // What's there stays until the server has it all. With nothing there, show what it has so far: no cursor is
            // kept from it, and the finished page replaces it.
            thread.poll_at = Some(ui.backend().now() + PROJECTION_POLL);
            let notice = !thread.rebuilding || thread.entries.is_empty();
            thread.rebuilding = true;
            if thread.entries.is_empty() {
                thread.has_more = page.has_more;
                self.render_all(ui, shared, page.items);
            } else if notice {
                self.sync_tail(ui, shared);
            }
            return;
        }
        thread.epoch = page.epoch;
        if older {
            thread.has_more = page.has_more;
            return self.prepend(ui, shared, page.items);
        }
        thread.rebuilding = false;
        thread.poll_at = None;
        thread.entries.clear();
        thread.has_more = page.has_more;
        thread.cursor = page.head_seq;
        thread.loaded = true;
        if page.found == Some(false) && thread.target.take().is_some() {
            thread.missing = true;
        }
        let mut items = page.items;
        items.sort_by_key(|i| i.ord);
        items.dedup_by(|a, b| a.id == b.id);
        self.render_all(ui, shared, items);
        self.session_changed(ui, shared);
        self.arrive(ui, shared);
    }

    /// Earlier messages go in above, and everything else stays as it is, shaped.
    fn prepend<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, mut items: Vec<Item>) {
        let Some(thread) = &mut self.thread else { return };
        items.sort_by_key(|i| i.ord);
        items.retain(|item| !thread.entries.iter().any(|e| e.item.id == item.id));
        let first_ord = thread.entries.first().map_or(i64::MAX, |e| e.item.ord);
        items.retain(|item| item.ord < first_ord);
        let before = thread.entries.iter().find(|e| e.shown).map(|e| e.item.id.clone()).or_else(|| thread.tail.first().cloned()).unwrap_or_default();
        let now = shared.now();
        let mut fresh = Vec::with_capacity(items.len());
        for item in items {
            ask_for_pictures(thread, shared, &item);
            let age = age_of(&item, now);
            fresh.push(Entry { item, shown: false, ends_run: false, age });
        }
        let count = fresh.len();
        thread.entries.splice(0..0, fresh);
        for at in 0..count {
            thread.entries[at].ends_run = thread.in_run(at) && !thread.in_run(at + 1);
        }
        let mut sections = Vec::with_capacity(count);
        for at in 0..count {
            let section = thread.section_of(at, ui.intl(), now, None);
            thread.entries[at].shown = section.is_some();
            sections.extend(section);
        }
        let has_more = thread.has_more;
        ui.update(self.scroll, |scroll, cx| scroll.hold_position(cx));
        ui.update(self.document, |document, _| {
            for section in sections {
                document.insert_section(section, &before);
            }
            if !has_more {
                document.remove_section(OLDER);
            }
        });
        self.sync_answerable(ui, shared);
        self.arrive(ui, shared);
    }

    /// With what's come so far: goes to the place it was opened for, or asks for more to find it in.
    fn arrive<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let Some(thread) = &mut self.thread else { return };
        if let Some(item) = thread.target.clone() {
            match thread.at(&item) {
                Some(at) => {
                    // One that shows nothing of its own is found at the nearest before it that does.
                    let key = thread.entries[..=at].iter().rev().find(|e| e.shown).map(|e| e.item.id.clone());
                    thread.target = None;
                    if let Some(key) = key {
                        ui.update(self.document, |document, cx| document.scroll_to_section(cx, &key, true));
                    }
                }
                None if thread.has_more && thread.back_pages < MAX_BACK_PAGES => {
                    thread.back_pages += 1;
                    self.ask_older(shared);
                }
                None => {
                    thread.target = None;
                    thread.missing = true;
                }
            }
        } else if let Some(place) = thread.back.clone() {
            if thread.at(&place.key).is_some_and(|at| thread.entries[at].shown) {
                thread.back = None;
                ui.update(self.document, |document, cx| document.scroll_to_place(cx, &place));
            } else if thread.has_more && thread.back_pages < MAX_BACK_PAGES {
                thread.back_pages += 1;
                self.ask_older(shared);
            } else {
                thread.back = None;
            }
        }
        self.show_missing(ui);
    }

    /// Says that the message a link named isn't here, above the rest.
    fn show_missing<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let Some(thread) = &self.thread else { return };
        if thread.missing {
            let words = ui.intl().format(&m::message_not_here());
            let section = Section { key: MISSING.to_string(), blocks: vec![Block { color: Some(QUIET), ..Block::plain(words) }] };
            let before = if thread.has_more { Some(OLDER.to_string()) } else { thread.entries.iter().find(|e| e.shown).map(|e| e.item.id.clone()) };
            ui.update(self.document, |document, _| document.insert_section(section, before.as_deref().unwrap_or("")));
        }
    }

    /// Goes to an item of what's open, from a link or Find. If it isn't here, it's fetched.
    pub(super) fn jump<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, item: &str) {
        let Some(thread) = &mut self.thread else { return };
        thread.target = Some(item.to_string());
        thread.back = None;
        thread.back_pages = 0;
        if thread.at(item).is_some() {
            // Webb's display may have hidden it, and now it's what was asked for.
            if thread.at(item).is_some_and(|at| !thread.entries[at].shown) {
                let items: Vec<Item> = thread.entries.drain(..).map(|e| e.item).collect();
                self.render_all(ui, shared, items);
            }
            self.arrive(ui, shared);
        } else {
            shared.ask(Request::OpenAt { session: thread.id.clone(), item: item.to_string() });
        }
    }

    fn caught_up<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, session: &str, page: Page, count: usize) {
        let Some(thread) = self.thread.as_mut().filter(|t| t.id == session) else { return };
        thread.catching_up = false;
        if page.epoch != thread.epoch {
            thread.epoch = page.epoch;
            shared.ask(Request::Open(session.to_string()));
            return;
        }
        if page.projecting {
            shared.ask(Request::Open(session.to_string()));
            return;
        }
        let high = page.items.iter().map(|i| i.seq).max().unwrap_or(thread.cursor);
        thread.cursor = if count < PAGE { page.head_seq.max(high) } else { high };
        let again = core::mem::take(&mut thread.again) || count >= PAGE;
        for item in page.items {
            self.upsert(ui, shared, item);
        }
        if again {
            self.catch_up(shared, session);
        }
        self.after_items(ui, shared);
    }

    /// What changes once items have.
    fn after_items<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        self.sync_answerable(ui, shared);
        self.sync_tail(ui, shared);
        self.mark_reviewed(ui);
    }

    fn sync_answerable<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &Shared) {
        let Some(thread) = &mut self.thread else { return };
        let answerable = thread.find_answerable();
        if answerable == thread.answerable {
            return;
        }
        let was = core::mem::replace(&mut thread.answerable, answerable.clone());
        let now = shared.now();
        let sections: Vec<Section> = [was, answerable].into_iter().flatten().filter_map(|id| thread.section_of(thread.at(&id)?, ui.intl(), now, None)).collect();
        for section in sections {
            self.replace_section(ui, section);
        }
    }

    /// Replaces what's shown with these items, in order. What's in view stays in view.
    pub(super) fn render_all<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, mut items: Vec<Item>) {
        let Some(thread) = &mut self.thread else { return };
        if items.len() > MOST_ENTRIES {
            items.drain(..items.len() - MOST_ENTRIES);
            thread.has_more = true;
        }
        let now = shared.now();
        let harness = thread.harness().map(str::to_string);
        for item in &items {
            ask_for_pictures(thread, shared, item);
            let gone = thread.streams.retire(item, harness.as_deref());
            for id in gone {
                thread.dirty.remove(&id);
            }
            if let Some(id) = item.replaces_stream() {
                thread.finished.insert(id.to_string());
            }
        }
        thread.answerable = None;
        thread.entries = items.into_iter().map(|item| {
            let age = age_of(&item, now);
            Entry { item, shown: false, ends_run: false, age }
        }).collect();
        thread.answerable = thread.find_answerable();
        let mut sections = Vec::with_capacity(thread.entries.len() + 2);
        if thread.has_more {
            sections.push(older_section(ui));
        }
        for at in 0..thread.entries.len() {
            thread.entries[at].ends_run = thread.in_run(at) && !thread.in_run(at + 1);
            let section = thread.section_of(at, ui.intl(), now, None);
            thread.entries[at].shown = section.is_some();
            sections.extend(section);
        }
        // Everything after the items goes back on after them.
        thread.tail.clear();
        ui.update(self.scroll, |scroll, cx| scroll.hold_position(cx));
        ui.update(self.document, |document, _| document.set_sections(sections));
        self.sync_tail(ui, shared);
        self.show_missing(ui);
    }

    /// Adds an item or changes the one it updates.
    fn upsert<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, item: Item) {
        let Some(thread) = &mut self.thread else { return };
        ask_for_pictures(thread, shared, &item);
        let now = shared.now();
        let harness = thread.harness().map(str::to_string);
        let gone = thread.streams.retire(&item, harness.as_deref());
        if let Some(id) = item.replaces_stream() {
            thread.finished.insert(id.to_string());
        }
        if let Some(at) = thread.at(&item.id) {
            let same = thread.entries[at].item.body == item.body && thread.entries[at].item.status == item.status;
            thread.entries[at].item = item;
            for id in &gone {
                thread.dirty.remove(id);
            }
            if same {
                return;
            }
            let section = thread.section_of(at, ui.intl(), now, self.find.query());
            let shown = core::mem::replace(&mut thread.entries[at].shown, section.is_some());
            let before = thread.key_after(at);
            match (shown, section) {
                (true, Some(section)) => self.replace_section(ui, section),
                (false, Some(section)) => {
                    ui.update(self.document, |document, _| document.insert_section(section, &before));
                }
                (true, None) => {
                    let key = thread.entries[at].item.id.clone();
                    ui.update(self.document, |document, _| document.remove_section(&key));
                }
                (false, None) => {}
            }
            return;
        }
        let at = thread.entries.partition_point(|e| e.item.ord <= item.ord);
        let at_end = at == thread.entries.len();
        let mut at = at;
        let following = ui.get(self.scroll).is_none_or(Scroll::at_end);
        if at_end && following && thread.entries.len() >= MAX_ENTRIES {
            // The oldest makes way. Scrolling up brings it back.
            let first = thread.entries.remove(0);
            at -= 1;
            let older = (!core::mem::replace(&mut thread.has_more, true)).then(|| older_section(ui));
            let next = thread.entries.iter().find(|e| e.shown).map_or(String::new(), |e| e.item.id.clone());
            ui.update(self.document, |document, _| {
                document.remove_section(&first.item.id);
                if let Some(older) = older {
                    document.insert_section(older, &next);
                }
            });
        }
        let age = age_of(&item, now);
        thread.entries.insert(at, Entry { item, shown: false, ends_run: false, age });
        // It becomes the end of its run, and the one before may not be any more.
        let runs = [at.checked_sub(1), Some(at)];
        let mut changed = Vec::new();
        for at in runs.into_iter().flatten() {
            let ends = thread.in_run(at) && !thread.in_run(at + 1);
            if thread.entries[at].ends_run != ends {
                thread.entries[at].ends_run = ends;
                changed.push(at);
            }
        }
        // Written text turns into its message where it is, keeping what's shaped and the place in view.
        let becomes = gone.iter().map(|id| transcript::stream_key(id)).find(|key| thread.tail.first() == Some(key));
        if let (true, Some(key)) = (at + 1 == thread.entries.len(), becomes) {
            let new_key = thread.entries[at].item.id.clone();
            thread.tail.retain(|k| *k != key);
            ui.update(self.document, |document, _| document.rename_section(&key, &new_key));
            let id = key.trim_start_matches("stream:").to_string();
            let rows: Vec<String> = thread.opened.iter().filter(|row| row.starts_with(&format!("{key}#"))).cloned().collect();
            for row in rows {
                thread.opened.remove(&row);
                let number = row.rsplit('#').next().unwrap_or("0");
                thread.opened.insert(format!("{new_key}#{number}"));
            }
            thread.dirty.remove(&id);
        }
        for id in &gone {
            thread.dirty.remove(id);
        }
        let section = thread.section_of(at, ui.intl(), now, self.find.query());
        thread.entries[at].shown = section.is_some();
        let before = thread.key_after(at);
        let previous = at.checked_sub(1).filter(|before| changed.contains(before)).and_then(|before| thread.section_of(before, ui.intl(), now, self.find.query()));
        if let Some(previous) = previous {
            self.replace_section(ui, previous);
        }
        if let Some(section) = section {
            ui.update(self.scroll, |scroll, cx| scroll.hold_position(cx));
            ui.update(self.document, |document, _| document.insert_section(section, &before));
        }
    }

    /// What says how old something is on show has moved on.
    fn refresh_ages<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let now = shared.now();
        let Some(thread) = &mut self.thread else { return };
        thread.age_at = None;
        let mut changed = Vec::new();
        for at in 0..thread.entries.len() {
            let age = age_of(&thread.entries[at].item, now);
            if age != thread.entries[at].age {
                thread.entries[at].age = age;
                // Most of a run of tools says no time, and it's a run of tools that makes a transcript long.
                if thread.entries[at].shown && (thread.entries[at].ends_run || !thread.in_run(at)) {
                    changed.push(at);
                }
            }
        }
        let query = self.find.query();
        let sections: Vec<Section> = changed.into_iter().filter_map(|at| thread.section_of(at, ui.intl(), now, query)).collect();
        for section in sections {
            self.replace_section(ui, section);
        }
        self.schedule_ages(ui, shared);
    }

    fn schedule_ages<B: Backend>(&mut self, ui: &Ui<B>, shared: &Shared) {
        if let Some(thread) = &mut self.thread
            && shared.now().is_some()
        {
            thread.age_at = Some(ui.backend().now() + AGE_TICK);
        }
    }

    /// Opens the find bar, or goes back to it.
    pub(super) fn show_find<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.find.show(ui);
    }

    /// What's in the find field has settled: looks through what's here, and then through what's earlier.
    fn find_query_changed<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let Some(thread) = &self.thread else { return };
        self.find.scan(ui, thread.entries.iter().rev().map(|e| &e.item), thread.has_more);
        self.find_step(ui, shared, 0);
        self.find_earlier(shared);
    }

    /// Asks for the next page of messages to look through, if there's call to.
    fn find_earlier(&mut self, shared: &mut Shared) {
        let Some(thread) = &self.thread else { return };
        let before = self.find.scanned_to().or(thread.entries.first().map(|e| e.item.ord));
        if let Some(before) = before.filter(|_| thread.has_more && self.find.wants_more()) {
            self.find.asked_for(before);
            let query = ItemsQuery { tail: Some(FIND_PAGE), before_ord: Some(before), kinds: FIND_KINDS.to_string(), history: true, ..ItemsQuery::default() };
            shared.ask(Request::Api(Api::Items { session: thread.id.clone(), query }));
        }
    }

    /// A page Find asked for.
    fn find_page<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, page: &Page) {
        self.find.scan_more(ui, page.items.iter().rev(), page.has_more, page.items.first().map(|i| i.ord));
        self.find_earlier(shared);
    }

    fn find_closed<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &Shared) {
        self.find_was_closed = true;
        let Some(thread) = &mut self.thread else { return };
        let was = thread.find_hit.take();
        let section = was.and_then(|id| thread.at(&id)).and_then(|at| thread.section_of(at, ui.intl(), shared.now(), None));
        if let Some(section) = section {
            self.replace_section(ui, section);
        }
    }

    /// Goes to the next hit, the one before, or with 0 the one it's on.
    fn find_step<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, step: i32) {
        let hit = self.find.step(ui, step);
        let Some(thread) = &mut self.thread else { return };
        let was = core::mem::replace(&mut thread.find_hit, hit.clone());
        let now = shared.now();
        let query = self.find.query();
        let sections: Vec<Section> = [was.as_ref(), hit.as_ref()].into_iter().flatten().filter_map(|id| thread.section_of(thread.at(id)?, ui.intl(), now, query)).collect();
        for section in sections {
            self.replace_section(ui, section);
        }
        if let Some(hit) = hit {
            self.jump(ui, shared, &hit);
        }
    }

    /// The whole of what's loaded as Markdown, for the clipboard.
    pub(super) fn conversation_text<B: Backend>(&self, ui: &Ui<B>) -> String {
        let Some(thread) = &self.thread else { return String::new() };
        let agent = thread.harness().map_or(String::from("Agent"), |harness| match harness {
            "claude" => String::from("Claude"),
            "codex" => String::from("Codex"),
            "pi" => String::from("Pi"),
            other => other.to_string(),
        });
        let items: Vec<Item> = thread.entries.iter().map(|e| e.item.clone()).collect();
        transcript::conversation_text(&items, &agent, ui.intl())
    }
}

/// The start of the id of a command that the server hasn't answered for yet.
const LOCAL: &str = "local:";
