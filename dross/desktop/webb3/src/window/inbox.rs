//! The Inbox section: what needs the user, and what's been dealt with, in the list beside the page, and the page of
//! what's open. A question, a need, an approval and a permission each have their own way to answer. A row counts as
//! seen when it's on screen in the focused window, and what comes from the live stream leaves what's being typed alone.
use alloc::{collections::{BTreeMap, BTreeSet}, string::{String, ToString}, sync::Arc, vec::Vec};
use super::{
    MAX_INPUT, QUIET, Shared,
    list::Row as ListEntry,
    proposal::{Panel, Runners, Used, joined},
    questions::{Kept, QuestionForm},
    tasks::UNREAD,
    truncated,
};
use crate::{
    api::{Disclosure, InboxItem, Permission},
    endpoints::{Answer, Api, Answers},
    m, markdown,
    net::{News, Request},
    route::Route,
    rules::{self, age},
    text, words,
};
use oscar_text::{Span, clean};
use oscar_ui::{
    AnyId, Backend, Event, Id, Key, Ui,
    widgets::{
        Activated, Align, Block, BlockRow, Button, Column, Document, Frame, Label, List, ListRow, Mark, Picture, Row, Scroll, Section, Stack, TextArea,
    },
};
use serde_json::{Value, json};

/// How often to look at which rows are on screen, as nothing says when the user scrolls.
const LOOK_EVERY: u64 = 250_000_000;
/// How often the ages on the rows move on.
const AGES_EVERY: u64 = 30_000_000_000;
const HISTORY_PAGE: u32 = 30;
/// From this wide, going to the Inbox opens what's first. This client's scale is always 1.
const WIDE: u32 = 700;
/// Between one thing and the next on a page.
const QUESTION_GAP: u32 = 8;
/// The most of a draft that's kept between runs, which a `Store` holds whole. Past this it's kept only while this runs.
const MAX_KEPT: usize = 60_000;

const NEEDS: &str = "group:needs";
const NOTHING_WAITING: &str = "empty-needs";
const HISTORY: &str = "group:completed";
const NO_HISTORY: &str = "empty-completed";
const MORE_HISTORY: &str = "more-completed";

/// What a button on an item's page does.
enum Action {
    /// Sends this.
    Send(Value),
    /// Sends the answers to its questions.
    Answer,
    /// Marks a notification read, which is all it asks.
    Read,
    /// Decides a permission, with this kind of option.
    Permission(String),
}

/// What's been written and chosen for an item that hasn't gone. Never a secret.
#[derive(Clone, Default)]
struct Draft {
    kept: Kept,
    reply: String,
    /// The prompt of a proposal, if the user has changed it.
    prompt: Option<String>,
}
impl Draft {
    fn is_empty(&self) -> bool {
        self.kept.is_empty() && self.reply.is_empty() && self.prompt.is_none()
    }
    fn to_text(&self) -> String {
        json!({"answers": self.kept.to_json(), "reply": self.reply, "prompt": self.prompt}).to_string()
    }
    fn from_text(text: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(text).ok()?;
        Some(Self {
            kept: value.get("answers").map(Kept::from_json).unwrap_or_default(),
            reply: value.get("reply").and_then(Value::as_str).unwrap_or("").to_string(),
            prompt: value.get("prompt").and_then(Value::as_str).map(str::to_string),
        })
    }
}
fn draft_key(id: &str) -> String {
    format!("inbox:{id}")
}

/// A send of what was typed for an item to its task.
struct SentToTask {
    client_id: String,
    item: String,
    text: String,
}

/// What's on screen for answering a need.
struct Need {
    group: Id<Column>,
    field: Id<TextArea>,
    send: Id<Button>,
    complete: Id<Button>,
    replies: Vec<(Id<Button>, String)>,
}

/// What's open on the page. There's only ever the one, so boxing it would only make it harder to match on.
#[allow(clippy::large_enum_variant)]
enum Showing {
    Item(InboxItem),
    Permission(Permission),
}

#[derive(Default)]
struct History {
    open: bool,
    loaded: bool,
    items: Vec<InboxItem>,
    next: Option<String>,
    /// A closed item opened by a link or found by answering it, which may not be on any page of the list so far.
    linked: Option<InboxItem>,
}

pub(super) struct Inbox {
    list: Id<List>,
    tools: Id<Row>,
    todos_button: Id<Button>,
    link_place: Id<Row>,
    link: Option<(Id<Button>, String)>,
    when: Id<Label>,
    scroll: Id<Scroll>,
    body: Id<Column>,
    words: Id<Document>,
    form: QuestionForm,
    panel_place: Id<Column>,
    panel: Option<Panel>,
    need_place: Id<Column>,
    need: Option<Need>,
    notice: Id<Label>,
    notice_words: String,
    buttons: Id<Row>,
    actions: Vec<(Id<Button>, Action)>,

    open: Option<Showing>,
    /// An item being fetched to open.
    waiting: Option<String>,
    /// What's on its way, whichever page sent it. A page waits for its own.
    sending: BTreeSet<String>,
    /// An answer was refused, and what it's about is being asked after.
    asking_after: Option<String>,
    /// The rows on the page that aren't as they start.
    toggled: BTreeSet<String>,
    /// Items completed from their rows, on their way.
    completing: BTreeSet<String>,
    /// What's half written for items, as the store keeps it, and for as long as this runs if it's too long for that.
    drafts: BTreeMap<String, Draft>,
    runners: Runners,
    /// What's open was closed by something else, or was when it opened. It stays as it is, and what can't work now is disabled.
    closed_here: bool,
    /// A permission answered from this page, which then goes, as anything else that goes is closed under the user.
    answered_here: Option<String>,
    /// The button that sends what's typed to the task, once the item can't take it.
    to_task: Option<Id<Button>>,
    /// What was last sent to the task, so that one that may have gone goes again as the same send.
    sent_to_task: Option<SentToTask>,
    sending_to_task: bool,

    /// What was last open and has been dealt with, which going to the Inbox replaces with the newest need.
    addressed: Option<String>,
    /// The section was left at its list, on purpose.
    at_top: bool,
    showing: bool,
    list_shown: bool,
    history: History,
    /// What's been said to be seen, by revision: a new one is unseen again.
    marked: BTreeSet<(String, i64)>,
    look_at: Option<u64>,
    ages_at: Option<u64>,
}

fn plain(text: &str) -> Block {
    Block::plain(clean::block(text).into_owned())
}
fn quiet(text: &str) -> Block {
    Block { color: Some(QUIET), ..plain(text) }
}
fn strong(text: &str) -> Block {
    let mut block = plain(text);
    block.spans.push(Span { range: 0..block.text.len(), bold: true, ..Span::default() });
    block
}
/// Text that's data, as it is.
fn data(text: &str) -> Block {
    Block { mono: true, background: Some(markdown::CODE_BACKGROUND), ..plain(text) }
}
fn section(key: &str, blocks: Vec<Block>) -> Section {
    Section { key: key.to_string(), blocks }
}
fn opens(key: &str, text: &str, open: bool) -> Block {
    Block { row: Some(BlockRow { key: key.to_string(), open: Some(open) }), above: QUESTION_GAP, ..strong(text) }
}
fn text_of(item_text: &str) -> Vec<Block> {
    markdown::blocks(&truncated(&text::strip_ansi(item_text)))
}

/// Whether an open item is one a page shows as it would another: what the server may change without anything to redraw.
fn same_page(a: &InboxItem, b: &InboxItem) -> bool {
    let bare = |item: &InboxItem| {
        let mut item = item.clone();
        item.revision = 0;
        item.run = None;
        item.urgency.clear();
        if item.state == "open" {
            item.seen_at = None;
        }
        item
    };
    bare(a) == bare(b)
}

fn is_listed(item: &InboxItem) -> bool {
    item.state == "open" || (item.state == "notified" && item.seen_at.is_none())
}

impl Inbox {
    pub(super) fn build<B: Backend>(ui: &mut Ui<B>, pages: Id<Stack>, list: Id<List>, tools: Id<Row>) -> Self {
        let todos_button = ui.add(tools, Button::new(m::todos()));
        ui.set_visible(tools, false);
        let item = ui.add(pages, Column::new().gap(6));
        let head = ui.add(item, Row::new().gap(6));
        // A long name is cut, in the room it's offered.
        let link_place = ui.add(head, Row::new().wrap());
        ui.set_flex(link_place, 1);
        let when = ui.add(head, Label::plain("").color(QUIET));
        let frame = ui.add(item, Frame::sunken());
        ui.set_flex(frame, 1);
        let scroll = ui.add(frame, Scroll::new());
        let body = ui.add(scroll, Column::new().padding(6).gap(8));
        let words = ui.add(body, Document::new().padding(0));
        let panel_place = ui.add(body, Column::new());
        ui.set_visible(panel_place, false);
        let need_place = ui.add(item, Column::new());
        let notice = ui.add(item, Label::plain(""));
        ui.set_visible(notice, false);
        let buttons = ui.add(item, Row::new().gap(4).wrap());
        Self {
            list,
            tools,
            todos_button,
            link_place,
            link: None,
            when,
            scroll,
            body,
            words,
            form: QuestionForm::default(),
            panel_place,
            panel: None,
            need_place,
            need: None,
            notice,
            notice_words: String::new(),
            buttons,
            actions: Vec::new(),
            open: None,
            waiting: None,
            sending: BTreeSet::new(),
            completing: BTreeSet::new(),
            asking_after: None,
            toggled: BTreeSet::new(),
            drafts: BTreeMap::new(),
            runners: Runners::default(),
            closed_here: false,
            answered_here: None,
            to_task: None,
            sent_to_task: None,
            sending_to_task: false,
            addressed: None,
            at_top: false,
            showing: false,
            list_shown: true,
            history: History::default(),
            marked: BTreeSet::new(),
            look_at: None,
            ages_at: None,
        }
    }

    /// Where the window is now: whether in this section, and in its To-dos, which have the list beside the page.
    pub(super) fn set_place<B: Backend>(&mut self, ui: &mut Ui<B>, here: bool, todos: bool) {
        ui.set_visible(self.tools, here);
        ui.set_visible(self.todos_button, !todos);
        let showing = here && !todos;
        if showing && !self.showing {
            self.look_soon(ui);
            self.ages_at = Some(ui.backend().now() + AGES_EVERY);
        }
        if !showing {
            self.ages_at = None;
        }
        self.showing = showing;
    }

    pub(super) fn focus_changed<B: Backend>(&mut self, ui: &Ui<B>) {
        self.look_soon(ui);
    }

    /// Whether the list is on show at all, as in a narrow window it takes turns with the page.
    pub(super) fn set_list_shown<B: Backend>(&mut self, ui: &Ui<B>, shown: bool) {
        if shown && !self.list_shown {
            self.look_soon(ui);
        }
        self.list_shown = shown;
    }

    fn look_soon<B: Backend>(&mut self, ui: &Ui<B>) {
        self.look_at = Some(ui.backend().now());
    }

    /// Where going to the Inbox leads, from the place it was left at: only an explicit visit moves on from what's closed.
    pub(super) fn entry<B: Backend>(&self, ui: &Ui<B>, shared: &Shared, place: Route) -> Route {
        if matches!(place, Route::Todos { .. }) {
            return place;
        }
        let chosen = match &place {
            Route::Inbox(Some(id)) => {
                let closed = !shared.inbox.iter().any(|item| item.id == *id);
                Some(format!("{}{id}", if closed { "c:" } else { "i:" }))
            }
            Route::Permission(id) => Some(format!("p:{id}")),
            _ => self.addressed.clone(),
        };
        let chosen = rules::entry_selection(chosen.as_deref(), &shared.inbox, &shared.permissions);
        match chosen {
            Some(key) => route_of(&key),
            None if !self.at_top && ui.canvas().width() >= WIDE => {
                let first_item = shared.inbox.first().map(|item| Route::Inbox(Some(item.id.clone())));
                first_item.or_else(|| shared.permissions.first().map(|permission| Route::Permission(permission.id.clone()))).unwrap_or(place)
            }
            None => place,
        }
    }

    /// The closed item with this id, if it's known.
    fn history_item(&self, id: &str) -> Option<&InboxItem> {
        self.history.items.iter().find(|item| item.id == id).or(self.history.linked.as_ref().filter(|item| item.id == id))
    }

    fn known_item<'a>(&'a self, shared: &'a Shared, id: &str) -> Option<&'a InboxItem> {
        shared.inbox.iter().find(|item| item.id == id).or_else(|| self.history_item(id))
    }

    fn item_row<B: Backend>(&self, ui: &Ui<B>, shared: &Shared, item: &InboxItem) -> ListEntry {
        let content = rules::inbox_content(item);
        let kind = ui.intl().format(&words::item_kind(rules::inbox_kind(item)));
        let heading = content.heading.unwrap_or_else(|| kind.clone());
        let from = item.from_name().unwrap_or_else(|| ui.intl().format(&if item.from.is_some() { m::inbox_a_task() } else { m::inbox_webb3() }));
        let at = if item.state == "open" { Some(item.created_at) } else { item.closed_at.or(Some(item.created_at)) };
        let mut row = ListRow::item(rules::inbox_key(item), heading).title_lines(2).detail(joined(&[&from, &kind])).detail_lines(3);
        if !content.preview.is_empty() {
            row = row.detail(content.preview);
        }
        row = if rules::shows_unread_dot(item) { row.mark(Mark::Dot(UNREAD)).bold() } else { row.mark(Mark::NoDot) };
        if let Some(age) = age(at, shared.now()) {
            row = row.trailing(ui.intl().format(&words::age(age)));
        }
        ListEntry::of(row, Some(Route::Inbox(Some(item.id.clone()))))
    }

    fn permission_row<B: Backend>(&self, ui: &Ui<B>, shared: &Shared, permission: &Permission) -> ListEntry {
        let content = rules::permission_content(permission);
        let kind = if permission.questions.is_empty() { m::inbox_kind_approval() } else { m::inbox_kind_question() };
        let kind = ui.intl().format(&kind);
        let heading = content.heading.unwrap_or_else(|| kind.clone());
        let task = shared.session(&permission.session).map_or_else(|| ui.intl().format(&m::inbox_a_task()), crate::api::Session::label);
        let mut row = ListRow::item(format!("p:{}", permission.id), heading)
            .title_lines(2)
            .detail(joined(&[&task, &kind]))
            .detail_lines(3)
            .mark(Mark::Dot(UNREAD))
            .bold();
        if !content.preview.is_empty() {
            row = row.detail(content.preview);
        }
        if let Some(age) = age(Some(permission.created_at), shared.now()) {
            row = row.trailing(ui.intl().format(&words::age(age)));
        }
        ListEntry::of(row, Some(Route::Permission(permission.id.clone())))
    }

    /// What's closed, as far as it's known. What's open again isn't in it, and what's been linked to is, while it's open.
    fn closed_items<'a>(&'a self, shared: &Shared, open: Option<&str>) -> Vec<&'a InboxItem> {
        let mut closed: Vec<&InboxItem> = self.history.items.iter().filter(|item| !is_listed(item) && !shared.inbox.iter().any(|open| open.id == item.id)).collect();
        if let Some(linked) = self.history.linked.as_ref().filter(|linked| Some(linked.id.as_str()) == open && !closed.iter().any(|item| item.id == linked.id)) {
            closed.insert(0, linked);
        }
        closed
    }

    pub(super) fn rows<B: Backend>(&self, ui: &Ui<B>, shared: &Shared) -> Vec<ListEntry> {
        let word = |message| ui.intl().format(&message);
        let mut rows = Vec::new();
        let waiting = shared.inbox.len() + shared.permissions.len();
        if waiting == 0 {
            rows.push(ListEntry::of(ListRow::message(NOTHING_WAITING, word(m::inbox_none_waiting())), None));
        } else {
            let count = ui.intl().number(waiting as i64);
            rows.push(ListEntry::of(ListRow::heading(NEEDS, word(m::needs_you())).trailing(count), None));
        }
        rows.extend(shared.inbox.iter().map(|item| self.item_row(ui, shared, item)));
        rows.extend(shared.permissions.iter().map(|permission| self.permission_row(ui, shared, permission)));
        let open_id = match &self.open {
            Some(Showing::Item(item)) => Some(item.id.as_str()),
            _ => None,
        };
        let closed = self.closed_items(shared, open_id);
        let mut history = ListRow::disclosure(HISTORY, word(m::inbox_history()), self.history.open);
        if self.history.loaded {
            history = history.trailing(ui.intl().number(closed.len() as i64));
        }
        rows.push(ListEntry::of(history, None));
        if self.history.open {
            rows.extend(closed.iter().map(|item| self.item_row(ui, shared, item)));
            if self.history.loaded && closed.is_empty() {
                rows.push(ListEntry::of(ListRow::message(NO_HISTORY, word(m::inbox_history_none())), None));
            }
            if self.history.next.is_some() {
                rows.push(ListEntry::of(ListRow::action(MORE_HISTORY, word(m::inbox_show_more())), None));
            }
        }
        rows
    }

    pub(super) fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        let used = self.use_event(ui, shared, event);
        if used && matches!(event, Event::Changed(_)) {
            self.keep_draft(ui, shared);
            self.offer_to_task(ui, shared);
        }
        used
    }

    fn use_event<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        if self.form.handle(ui, shared, event) {
            return true;
        }
        if let Some(panel) = &mut self.panel {
            match panel.handle(ui, shared, &mut self.runners, event) {
                Used::No => {}
                Used::Yes => return true,
                Used::Send(prompt) => {
                    let Some(Showing::Item(item)) = &self.open else { return true };
                    let id = item.id.clone();
                    self.runners.press(&id, shared, &prompt, |prompt, client_id| Api::RunProposal { item: id.clone(), prompt, client_id });
                    panel.update(ui, &self.runners);
                    return true;
                }
            }
        }
        match event {
            Event::Activated(id) if id == self.todos_button => {
                shared.go_to(Route::Todos { id: None, create: false });
                true
            }
            Event::Activated(id) => self.activated(ui, shared, id),
            Event::RowToggled(id, row) if id == self.list => self.row_toggled(ui, shared, row),
            Event::RowActivated(id, row) if id == self.list => self.row_activated(ui, shared, row),
            Event::Changed(id) if self.need.as_ref().is_some_and(|need| id == need.field) => {
                self.need_changed(ui);
                true
            }
            Event::Submitted(id) if self.need.as_ref().is_some_and(|need| id == need.field) => {
                self.send_own_reply(ui, shared);
                true
            }
            // It's a shortcut for the link.
            Event::UnhandledKey { key: Key::Character('o' | 'O'), mods } if mods.shortcut() && self.showing => {
                if let Some((_, task)) = &self.link {
                    shared.go_to(Route::task(task));
                }
                self.link.is_some()
            }
            _ => false,
        }
    }

    fn row_toggled<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, row: usize) -> bool {
        if ui.get(self.list).and_then(|list| list.key_of(row)) != Some(HISTORY) {
            return false;
        }
        self.history.open = !self.history.open;
        if self.history.open {
            self.load_history(shared);
        } else if matches!(&self.open, Some(Showing::Item(item)) if !is_listed(item)) {
            self.close(ui, shared);
        }
        shared.list_stale = true;
        true
    }

    fn row_activated<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, row: usize) -> bool {
        let Some(key) = ui.get(self.list).and_then(|list| list.key_of(row)).map(String::from) else { return false };
        if key == MORE_HISTORY {
            if let Some(next) = self.history.next.clone() {
                shared.ask(Request::Api(Api::ClosedInbox { before: Some(next), limit: HISTORY_PAGE }));
            }
            return true;
        }
        // Enter on an item goes on to what answers it.
        if key.starts_with("i:") || key.starts_with("c:") || key.starts_with("p:") {
            if let Some(control) = self.first_control() {
                ui.focus(control);
            }
            return true;
        }
        false
    }

    /// What's on the page, as the server knows it: what the user has in front of them. What's been dealt with isn't.
    pub(super) fn shown_key(&self) -> Option<String> {
        match self.open.as_ref().filter(|_| !self.closed_here) {
            Some(Showing::Item(item)) if item.state == "open" => Some(format!("inbox:{}", item.id)),
            Some(Showing::Permission(permission)) => Some(format!("perm:{}", permission.id)),
            _ => None,
        }
    }

    /// Whether a row's menu can complete this: a message, which asks nothing else of the user.
    pub(super) fn can_complete(&self, shared: &Shared, id: &str) -> bool {
        shared.inbox.iter().any(|item| item.id == id && item.state == "open" && item.kind == "message")
    }

    /// Completes an item from its row, whether or not it's the one on the page.
    pub(super) fn complete<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, id: &str) {
        let body = json!({"action": "dismiss"});
        if self.open_id() == Some(id) {
            self.send(ui, shared, body);
        } else {
            self.completing.insert(id.to_string());
            shared.ask(Request::Api(Api::AnswerInbox { id: id.to_string(), body }));
        }
    }

    fn first_control(&self) -> Option<AnyId> {
        let need = self.need.as_ref().map(|need| AnyId::from(need.field));
        need.or(self.form.first_control()).or(self.actions.first().map(|(button, _)| AnyId::from(*button)))
    }

    fn load_history(&mut self, shared: &mut Shared) {
        shared.ask(Request::Api(Api::ClosedInbox { before: None, limit: HISTORY_PAGE }));
    }

    fn activated<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, id: AnyId) -> bool {
        if id == self.words {
            match ui.update(self.words, |document, _| document.take_activated()).flatten() {
                Some(Activated::Link(url)) => shared.follow(ui, self.words, &url),
                Some(Activated::Row(key)) => {
                    if !self.toggled.remove(&key) {
                        self.toggled.insert(key);
                    }
                    ui.update(self.scroll, |scroll, cx| scroll.hold_position(cx));
                    self.show_words(ui, shared);
                }
                _ => {}
            }
            return true;
        }
        if let Some((_, task)) = self.link.as_ref().filter(|(link, _)| id == *link) {
            shared.go_to(Route::task(task));
            return true;
        }
        if self.to_task.is_some_and(|button| id == button) {
            self.send_to_task(ui, shared);
            return true;
        }
        if let Some(need) = &self.need {
            if id == need.send {
                self.send_own_reply(ui, shared);
                return true;
            }
            if id == need.complete {
                let typed = ui.get(need.field).map_or(String::new(), TextArea::text);
                // Words that have been written are the user's answer, whichever button they used.
                if typed.trim().is_empty() {
                    self.send(ui, shared, json!({"action": "dismiss"}));
                } else {
                    self.send_own_reply(ui, shared);
                }
                return true;
            }
            if let Some((_, reply)) = need.replies.iter().find(|(button, _)| id == *button) {
                let body = json!({"action": "reply", "text": reply});
                self.send(ui, shared, body);
                return true;
            }
        }
        let Some(at) = self.actions.iter().position(|(button, _)| id == *button) else { return false };
        match &self.actions[at].1 {
            Action::Send(body) => {
                let body = body.clone();
                self.send(ui, shared, body);
            }
            Action::Answer => self.send_answers(ui, shared),
            Action::Read => {
                if let Some(Showing::Item(item)) = &self.open {
                    let request = Request::Seen { id: item.id.clone(), revision: item.revision };
                    self.begin_sending(ui, shared, request);
                }
            }
            Action::Permission(kind) => {
                let kind = kind.clone();
                self.send_decision(ui, shared, kind);
            }
        }
        true
    }

    fn need_changed<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let Some(need) = &self.need else { return };
        let typed = ui.get(need.field).is_some_and(|field| !field.text().trim().is_empty());
        let (send, complete) = (need.send, need.complete);
        ui.set_enabled(send, typed && !self.closed_here);
        let word = if typed { m::inbox_send_reply() } else { m::complete() };
        ui.update(complete, |button, _| button.set_message(word));
    }

    fn send_own_reply<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let Some(need) = &self.need else { return };
        let typed = ui.get(need.field).map_or(String::new(), TextArea::text);
        if !typed.trim().is_empty() {
            self.send(ui, shared, json!({"action": "reply", "text": typed}));
        }
    }

    /// Sends the answers. Nothing goes until every question has one. Secrets are gone from the page once they have.
    fn send_answers<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let Some(answers) = self.complete_answers(ui) else { return };
        self.form.clear_secrets(ui);
        self.send(ui, shared, json!({"action": "answer", "answers": answers}));
    }

    /// The answers, or says what's missing.
    fn complete_answers<B: Backend>(&mut self, ui: &mut Ui<B>) -> Option<Answers> {
        let answers = self.form.answers(ui);
        if answers.is_none() {
            self.say(ui, &ui.intl().format(&m::inbox_answer_all()));
            if let Some(missing) = self.form.first_missing(ui) {
                ui.focus(missing);
            }
        }
        answers
    }

    /// Decides a permission. Allowing needs its questions answered, and denying doesn't.
    fn send_decision<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, kind: String) {
        let Some(Showing::Permission(permission)) = &self.open else { return };
        let id = permission.id.clone();
        let answers = if kind.starts_with("allow") {
            let Some(answers) = self.complete_answers(ui) else { return };
            answers
        } else {
            Answers::new()
        };
        self.form.clear_secrets(ui);
        let client_id = shared.new_id();
        self.begin_sending(ui, shared, Request::Permission { id, decision: kind, answers, client_id });
    }

    fn send<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, body: Value) {
        let Some(Showing::Item(item)) = &self.open else { return };
        let id = item.id.clone();
        self.begin_sending(ui, shared, Request::Reply { id, body });
    }

    fn begin_sending<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, request: Request) {
        if self.closed_here {
            return;
        }
        let Some(id) = self.open_id().map(String::from) else { return };
        if !self.sending.insert(id) {
            return;
        }
        self.say(ui, "");
        self.enable_answering(ui);
        shared.ask(request);
    }

    fn open_id(&self) -> Option<&str> {
        match &self.open {
            Some(Showing::Item(item)) => Some(&item.id),
            Some(Showing::Permission(permission)) => Some(&permission.id),
            None => None,
        }
    }

    /// While an answer's on its way, nothing else can go.
    fn enable_answering<B: Backend>(&self, ui: &mut Ui<B>) {
        let free = self.open_id().is_none_or(|id| !self.sending.contains(id));
        ui.set_enabled(self.buttons, free);
        ui.set_enabled(self.need_place, free);
    }

    /// Says something on the page, about what's on it.
    fn say<B: Backend>(&mut self, ui: &mut Ui<B>, words: &str) {
        self.notice_words = words.to_string();
        ui.set_visible(self.notice, !words.is_empty());
        ui.update(self.notice, |notice, _| notice.set_plain(words));
    }

    fn draft_of(&self, shared: &Shared, id: &str) -> Draft {
        self.drafts.get(id).cloned().or_else(|| shared.store.draft(&draft_key(id)).and_then(Draft::from_text)).unwrap_or_default()
    }

    /// Keeps what's on the page for when it comes back, however long that takes. A secret isn't kept.
    fn keep_draft<B: Backend>(&mut self, ui: &Ui<B>, shared: &mut Shared) {
        let Some(id) = self.open_id().map(String::from) else { return };
        let draft = Draft {
            kept: self.form.kept(ui, false),
            reply: self.need.as_ref().and_then(|need| ui.get(need.field)).map_or(String::new(), TextArea::text),
            prompt: self.panel.as_ref().and_then(|panel| panel.edited_prompt(ui)),
        };
        if draft.is_empty() {
            return self.forget_draft(shared, &id);
        }
        let text = Some(draft.to_text()).filter(|text| text.len() <= MAX_KEPT).unwrap_or_default();
        shared.store.set_draft(&draft_key(&id), &text);
        self.drafts.insert(id, draft);
    }

    fn forget_draft(&mut self, shared: &mut Shared, id: &str) {
        self.drafts.remove(id);
        shared.store.set_draft(&draft_key(id), "");
    }

    /// What's open has closed, or was when it opened. Everything stays as it is, and the user is told.
    fn closed_under_page<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        self.closed_here = true;
        for (button, _) in &self.actions {
            ui.set_enabled(*button, false);
        }
        if let Some(need) = &self.need {
            ui.set_enabled(need.send, false);
            ui.set_enabled(need.complete, false);
            for (button, _) in &need.replies {
                ui.set_enabled(*button, false);
            }
        }
        self.form.disable_choices(ui);
        if let Some(panel) = &mut self.panel {
            panel.close(ui, &self.runners);
        }
        if self.notice_words.is_empty() {
            let can_answer = !self.form.is_empty() || self.need.is_some() || match &self.open {
                Some(Showing::Item(item)) => item.kind == "approval" || item.proposal.is_some(),
                _ => true,
            };
            let words = ui.intl().format(&if can_answer { m::inbox_closed_now() } else { m::inbox_closed() });
            self.say(ui, &words);
        }
        self.offer_to_task(ui, shared);
        shared.list_stale = true;
    }

    /// It's open after all, with what was written for it.
    fn opened_again<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, current: InboxItem) {
        self.say(ui, "");
        self.fill_again(ui, shared, current);
    }

    /// The task that can take what's typed, now the item can't, and what's typed.
    fn to_task_words<B: Backend>(&self, ui: &Ui<B>, shared: &Shared) -> Option<(String, String)> {
        let Some(Showing::Item(item)) = self.open.as_ref().filter(|_| self.closed_here) else { return None };
        let session = item.session_id.as_deref().and_then(|id| shared.session(id))?;
        if !rules::composer(session, false).can_send {
            return None;
        }
        let typed = match &self.need {
            Some(need) => ui.get(need.field).map_or(String::new(), TextArea::text),
            None => self.form.typed(ui),
        };
        (!typed.trim().is_empty()).then(|| (session.id.clone(), typed))
    }

    /// Offers to send what's typed to the task, if that can be done.
    fn offer_to_task<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &Shared) {
        let can = self.to_task_words(ui, shared).is_some();
        match self.to_task {
            Some(button) if !can => {
                ui.remove(button);
                self.to_task = None;
            }
            None if can => self.to_task = Some(ui.add(self.buttons, Button::new(m::inbox_send_to_task()))),
            _ => {}
        }
        if let Some(button) = self.to_task {
            ui.set_enabled(button, !self.sending_to_task);
        }
    }

    fn send_to_task<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let Some((session, text)) = self.to_task_words(ui, shared).filter(|_| !self.sending_to_task) else { return };
        let Some(item) = self.open_id().map(String::from) else { return };
        // One that may have gone goes again as the same one, which can't arrive twice.
        let sent = self.sent_to_task.as_ref().filter(|sent| sent.item == item && sent.text == text);
        let client_id = sent.map_or_else(|| shared.new_id(), |sent| sent.client_id.clone());
        self.sent_to_task = Some(SentToTask { client_id: client_id.clone(), item, text: text.clone() });
        self.sending_to_task = true;
        self.say(ui, "");
        shared.ask(Request::Send { session, text, client_id });
        self.offer_to_task(ui, shared);
    }

    /// Finished with what's open: the section is left at its list. If the page had something to say, the window says it.
    fn close<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        if !self.notice_words.is_empty() {
            shared.say_plain(ui, &self.notice_words.clone());
        }
        self.leave(ui);
        self.at_top = true;
        shared.close_detail(Route::Inbox(None));
    }

    fn key_of_open(&self) -> Option<String> {
        match &self.open {
            Some(Showing::Item(item)) => Some(rules::inbox_key(item)),
            Some(Showing::Permission(permission)) => Some(format!("p:{}", permission.id)),
            None => None,
        }
    }

    /// Leaves what's open. What's half typed is kept already, for when it comes back.
    pub(super) fn leave<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.clear_page(ui);
        self.say(ui, "");
        self.toggled.clear();
        self.open = None;
        self.waiting = None;
        self.asking_after = None;
    }

    /// Takes everything off the page.
    fn clear_page<B: Backend>(&mut self, ui: &mut Ui<B>) {
        for (button, _) in self.actions.drain(..) {
            ui.remove(button);
        }
        if let Some((link, _)) = self.link.take() {
            ui.remove(link);
        }
        if let Some(need) = self.need.take() {
            ui.remove(need.group);
            ui.remove(need.complete);
        }
        if let Some(panel) = self.panel.take() {
            panel.remove(ui);
        }
        if let Some(button) = self.to_task.take() {
            ui.remove(button);
        }
        self.closed_here = false;
        self.answered_here = None;
        self.form.clear(ui);
        ui.update(self.words, |document, _| document.clear());
        ui.update(self.when, |when, _| when.set_plain(""));
        ui.set_visible(self.panel_place, false);
    }

    /// Opens the item, if it's known. Otherwise it asks the server about it.
    pub(super) fn show_item<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, id: &str) {
        self.at_top = false;
        if self.open_id() == Some(id) && matches!(self.open, Some(Showing::Item(_))) {
            return;
        }
        self.leave(ui);
        match self.known_item(shared, id).cloned() {
            Some(item) => {
                ui.update(self.scroll, |scroll, cx| scroll.scroll_to(cx, 0));
                self.fill_item(ui, shared, item, None);
            }
            None => {
                self.waiting = Some(id.to_string());
                shared.ask(Request::Api(Api::InboxItem(id.to_string())));
            }
        }
    }

    /// Opens the permission, if it's still waiting. One that isn't has gone.
    pub(super) fn show_permission<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, id: &str) {
        self.at_top = false;
        if self.open_id() == Some(id) && matches!(self.open, Some(Showing::Permission(_))) {
            return;
        }
        self.leave(ui);
        match shared.permissions.iter().find(|permission| permission.id == id).cloned() {
            Some(permission) => {
                ui.update(self.scroll, |scroll, cx| scroll.scroll_to(cx, 0));
                self.fill_permission(ui, shared, permission, None);
            }
            None => {
                shared.say(ui, m::inbox_gone());
                self.close(ui, shared);
            }
        }
    }

    fn fill_head<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &Shared, task: Option<(String, String)>, at: Option<i64>) {
        if let Some((name, id)) = task {
            self.link = Some((ui.add(self.link_place, Button::plain(name).link()), id));
        }
        let age = age(at, shared.now()).map(|age| ui.intl().format(&words::age(age)));
        ui.update(self.when, |when, _| when.set_plain(age.unwrap_or_default()));
    }

    fn fill_item<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, item: InboxItem, restore: Option<Kept>) {
        self.clear_page(ui);
        let from = item.from.as_ref().filter(|from| !from.id.trim().is_empty());
        let task = from.map(|from| {
            let name = item.from_name().unwrap_or_else(|| ui.intl().format(&m::inbox_a_task()));
            (name, from.id.clone())
        });
        let at = if item.state == "open" { Some(item.created_at) } else { item.closed_at.or(Some(item.created_at)) };
        self.fill_head(ui, shared, task, at);
        let answerable = item.state == "open";
        let draft = self.draft_of(shared, &item.id);
        // What was being written for it comes back with it, however it has ended.
        let held = !answerable && !draft.is_empty();
        if (answerable || held) && item.kind == "question" {
            self.form.add(ui, self.body, &item.questions);
            self.form.ask_for_pictures(shared);
            self.form.restore(ui, restore.as_ref().unwrap_or(&draft.kept));
        }
        if held {
            self.fill_proposal(ui, &item, draft.prompt.as_deref());
            if !draft.reply.is_empty() {
                self.fill_need(ui, &item, &draft.reply);
            }
        } else if item.state == "notified" && !item.seen() {
            self.action(ui, m::mark_read(), Action::Read);
        } else if answerable {
            self.fill_proposal(ui, &item, draft.prompt.as_deref());
            match item.kind.as_str() {
                "approval" => {
                    self.action(ui, m::allow(), Action::Send(json!({"action": "approve"})));
                    self.action(ui, m::deny(), Action::Send(json!({"action": "deny"})));
                }
                "question" => {
                    if !item.questions.is_empty() {
                        self.action(ui, m::answer(), Action::Answer);
                    }
                    self.action(ui, m::skip(), Action::Send(json!({"action": "skip"})));
                }
                _ if item.takes_reply() => self.fill_need(ui, &item, &draft.reply),
                _ => self.action(ui, m::complete(), Action::Send(json!({"action": "dismiss"}))),
            }
        }
        self.open = Some(Showing::Item(item));
        self.show_words(ui, shared);
        self.enable_answering(ui);
        if held && (!self.form.is_empty() || self.need.is_some() || self.panel.is_some()) {
            self.closed_under_page(ui, shared);
        }
    }

    fn fill_need<B: Backend>(&mut self, ui: &mut Ui<B>, item: &InboxItem, typed: &str) {
        let group = ui.add(self.need_place, Column::new().gap(4));
        let mut replies = Vec::new();
        if !item.replies.is_empty() {
            let row = ui.add(group, Row::new().gap(4).wrap());
            for reply in &item.replies {
                replies.push((ui.add(row, Button::plain(reply.clone())), reply.clone()));
            }
        }
        let own = ui.add(group, Row::new().gap(4).align(Align::End));
        let field = ui.add(own, TextArea::lines(1, 6).label(m::inbox_reply_label()).placeholder(m::reply()).submit_on_enter().max_bytes(MAX_INPUT));
        ui.set_flex(field, 1);
        let send = ui.add(own, Button::new(m::send()));
        let complete = ui.add(self.buttons, Button::new(m::complete()));
        self.need = Some(Need { group, field, send, complete, replies });
        if !typed.is_empty() {
            ui.update(field, |field, cx| field.set_text(cx, typed));
        }
        self.need_changed(ui);
    }

    fn fill_proposal<B: Backend>(&mut self, ui: &mut Ui<B>, item: &InboxItem, edited: Option<&str>) {
        let Some(proposal) = &item.proposal else { return };
        let now = ui.backend().now();
        self.runners.observe(&item.id, item.run.as_ref(), now);
        let target = match &proposal.start {
            Some(start) => {
                let machine = start.machine_name.as_deref().unwrap_or(&start.machine_id);
                let place = joined(&[machine, &start.harness, start.model.as_deref().unwrap_or(""), start.effort.as_deref().unwrap_or(""), &start.cwd]);
                m::proposal_new_task_on(place.as_str())
            }
            None => {
                let name = item.from_name().unwrap_or_else(|| ui.intl().format(&m::inbox_webb3()));
                m::proposal_sends_to(name.as_str())
            }
        };
        let mut panel = Panel::add(ui, self.panel_place, &item.id, Some(target), &proposal.prompt, &proposal.label, item.run.clone());
        if let Some(prompt) = edited {
            panel.restore_edit(ui, prompt);
        }
        panel.update(ui, &self.runners);
        ui.set_visible(self.panel_place, true);
        self.panel = Some(panel);
    }

    fn fill_permission<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, permission: Permission, restore: Option<Kept>) {
        self.clear_page(ui);
        let name = shared.session(&permission.session).map_or_else(|| ui.intl().format(&m::inbox_a_task()), crate::api::Session::label);
        let task = (!permission.session.is_empty()).then(|| (name, permission.session.clone()));
        self.fill_head(ui, shared, task, Some(permission.created_at));
        self.form.add(ui, self.body, &permission.questions);
        self.form.ask_for_pictures(shared);
        let draft = self.draft_of(shared, &permission.id);
        self.form.restore(ui, restore.as_ref().unwrap_or(&draft.kept));
        for option in &permission.options {
            let button = ui.add(self.buttons, Button::plain(option.label.clone()));
            self.actions.push((button, Action::Permission(option.kind.clone())));
        }
        self.open = Some(Showing::Permission(permission));
        self.show_words(ui, shared);
        self.enable_answering(ui);
    }

    /// The text of what's open, as it should be with what's opened and closed of it.
    fn show_words<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &Shared) {
        let sections = match &self.open {
            Some(Showing::Item(item)) => self.item_sections(ui, shared, item),
            Some(Showing::Permission(permission)) => self.permission_sections(ui, permission),
            None => Vec::new(),
        };
        ui.set_visible(self.words, !sections.is_empty());
        ui.update(self.words, |document, _| document.set_sections(sections));
    }

    fn permission_sections<B: Backend>(&self, ui: &Ui<B>, permission: &Permission) -> Vec<Section> {
        let mut blocks = vec![strong(&permission.tool)];
        blocks.extend(text_of(&permission.summary));
        // With no options, only the Claude app can answer it, as the server would say.
        if permission.options.is_empty() {
            blocks.push(quiet(&ui.intl().format(&m::answer_in_claude())));
        }
        vec![section("permission", blocks)]
    }

    fn item_sections<B: Backend>(&self, ui: &Ui<B>, shared: &Shared, item: &InboxItem) -> Vec<Section> {
        let word = |message| ui.intl().format(&message);
        let mut sections = Vec::new();
        if item.kind == "approval" {
            sections.push(section("approval", self.approval_blocks(ui, item)));
        } else if !(self.asks_itself(item) && !item.questions.is_empty()) {
            // A question with its form shows its questions only: the item's text repeats them.
            sections.push(section("body", text_of(&item.text)));
        }
        if let Some(call) = call_history(ui, item, self.toggled.contains("call")) {
            sections.push(section("call", call));
        }
        if item.state != "open" && !(item.state == "notified" && !item.seen()) {
            let (outcome, told) = words::outcome(rules::outcome(item));
            let mut line = word(outcome);
            if let Some(told) = told {
                line = joined(&[&line, &word(told)]);
            }
            if let Some(age) = age(item.closed_at, shared.now()) {
                line = joined(&[&line, &word(words::age(age))]);
            }
            let mut blocks = vec![quiet(&line)];
            let answers = item.answer.get("answers");
            let questions = if self.asks_itself(item) { &[][..] } else { &item.questions[..] };
            for question in questions {
                // Each question, quieter than what was said to it.
                for (at, block) in text_of(&question.text).into_iter().enumerate() {
                    blocks.push(Block { color: Some(QUIET), above: if at == 0 { QUESTION_GAP } else { block.above }, ..block });
                }
                let given = answers.map_or(Vec::new(), |answers| crate::api::texts(answers, &question.id));
                // A secret isn't said again, whatever's been kept of it.
                if !given.is_empty() && !question.secret {
                    blocks.extend(text_of(&given.join(", ")));
                }
            }
            if let Some(note) = item.answer.get("note").and_then(Value::as_str) {
                blocks.extend(text_of(note));
            }
            if let Some(reply) = item.reply_text() {
                blocks.extend(text_of(reply));
            }
            sections.push(section("closed", blocks));
        }
        sections
    }

    /// Whether its questions are on the page in a form.
    fn asks_itself(&self, item: &InboxItem) -> bool {
        item.kind == "question" && (item.state == "open" || !self.form.is_empty())
    }

    /// An approval as data, never Markdown or actions: what the tool would do, and what it's changed, field by field.
    fn approval_blocks<B: Backend>(&self, ui: &Ui<B>, item: &InboxItem) -> Vec<Block> {
        let word = |message| ui.intl().format(&message);
        let mut blocks = vec![strong(&word(m::inbox_tool_approval())), plain(&item.text)];
        let Some(held) = &item.held else { return blocks };
        let place = joined(&[held.tool.as_deref().unwrap_or(""), held.machine.as_deref().unwrap_or("")]);
        if !place.is_empty() {
            blocks.push(quiet(&place));
        }
        if let Some(disclosure) = &held.disclosure {
            self.disclosure_blocks(ui, disclosure, &mut blocks);
        }
        blocks
    }

    fn disclosure_blocks<B: Backend>(&self, ui: &Ui<B>, disclosure: &Disclosure, blocks: &mut Vec<Block>) {
        let word = |message| ui.intl().format(&message);
        blocks.push(plain(&disclosure.title));
        for (at, field) in disclosure.fields.iter().enumerate() {
            let key = format!("field:{at}");
            let open = (field.label != "Instructions") != self.toggled.contains(&key);
            let label = field.label.as_str();
            let title = word(if field.changed { m::inbox_field_changed(label) } else { m::inbox_field_unchanged(label) });
            blocks.push(opens(&key, &title, open));
            if !open {
                continue;
            }
            if field.changed {
                blocks.push(quiet(&word(m::inbox_before())));
            }
            blocks.push(data(&field.before));
            if field.changed {
                blocks.push(quiet(&word(m::inbox_after())));
                blocks.push(data(&field.after));
            }
        }
    }

    /// Hears the server.
    pub(super) fn news<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, news: &News) {
        let now = ui.backend().now();
        if self.runners.news(news, now)
            && let Some(panel) = &self.panel
        {
            panel.update(ui, &self.runners);
        }
        match news {
            News::Lists { .. } | News::Answer(Answer::Permissions(_)) | News::ApiFailed { call: Api::Permissions, .. } => {
                self.observe_runs(ui, shared);
                self.refresh_open(ui, shared);
                self.look_soon(ui);
                if self.history.open {
                    self.load_history(shared);
                }
                shared.list_stale = true;
            }
            News::Replied(id) => {
                self.sending.remove(id);
                if self.open_id() == Some(id) {
                    self.addressed = self.key_of_open();
                    self.say(ui, "");
                    self.close(ui, shared);
                }
                // What was typed went with the answer, and isn't kept to come back.
                self.forget_draft(shared, id);
            }
            News::PermissionAnswered(id) => {
                self.sending.remove(id);
                self.forget_draft(shared, id);
                self.enable_answering(ui);
                if self.open_id() == Some(id) {
                    self.addressed = Some(format!("p:{id}"));
                    self.answered_here = Some(id.clone());
                    // Live news of it can beat this.
                    if !shared.permissions.iter().any(|permission| permission.id == *id) {
                        self.close(ui, shared);
                    }
                }
            }
            News::Sent { client_id, .. } if self.sent_to_task.as_ref().is_some_and(|sent| sent.client_id == *client_id) => {
                self.sending_to_task = false;
                let item = self.sent_to_task.take().map_or(String::new(), |sent| sent.item);
                self.forget_draft(shared, &item);
                if self.open_id() == Some(item.as_str()) {
                    self.form.clear_typed(ui);
                    if let Some(need) = &self.need {
                        ui.update(need.field, |field, cx| field.set_text(cx, ""));
                    }
                    self.offer_to_task(ui, shared);
                    let words = ui.intl().format(&m::inbox_sent_to_task());
                    self.say(ui, &words);
                }
            }
            News::SendFailed { client_id, why, .. } | News::SendRefused { client_id, why, .. } if self.sent_to_task.as_ref().is_some_and(|sent| sent.client_id == *client_id) => {
                self.sending_to_task = false;
                if self.sent_to_task.as_ref().is_some_and(|sent| self.open_id() == Some(sent.item.as_str())) {
                    self.offer_to_task(ui, shared);
                    self.say(ui, why);
                } else {
                    shared.say_plain(ui, why);
                }
            }
            News::AnswerFailed { id, status, why } => self.answer_failed(ui, shared, id, *status, why),
            News::Answer(Answer::InboxItem(item)) => self.item_answered(ui, shared, item),
            News::ApiFailed { call: Api::InboxItem(id), .. } => self.item_failed(ui, shared, id),
            News::Answer(Answer::ClosedInbox { page, first }) => {
                if *first {
                    self.history.items.clear();
                }
                for item in &page.items {
                    if !self.history.items.iter().any(|known| known.id == item.id) {
                        self.history.items.push(item.clone());
                    }
                }
                self.history.next = page.next.clone();
                self.history.loaded = true;
                shared.list_stale = true;
            }
            News::ApiFailed { call: Api::ClosedInbox { .. }, why, .. } => shared.say_failed(ui, m::inbox_history_failed(), why),
            News::Answer(Answer::Done(Api::AnswerInbox { id, .. })) => {
                self.completing.remove(id);
            }
            News::ApiFailed { call: Api::AnswerInbox { id, .. }, why, .. } if self.completing.remove(id) => shared.say_failed(ui, m::inbox_complete_failed(), why),
            News::ApiFailed { call: Api::MarkSeen(ids), why, .. } => {
                self.marked.retain(|(id, _)| !ids.contains(id));
                shared.say_plain(ui, why);
            }
            _ => {}
        }
    }

    fn observe_runs<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &Shared) {
        let now = ui.backend().now();
        for item in &shared.inbox {
            self.runners.observe(&item.id, item.run.as_ref(), now);
        }
    }

    /// Something in the Inbox changed. A page is only redrawn if what it shows has changed, and what's typed stays.
    fn refresh_open<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        match &self.open {
            Some(Showing::Item(shown)) => {
                let id = shown.id.clone();
                let was_listed = is_listed(shown);
                let listed = shared.inbox.iter().find(|item| item.id == id).cloned();
                if self.closed_here {
                    // It stays as it is, as what's typed is being typed, unless it can be answered after all.
                    match listed {
                        Some(current) => self.opened_again(ui, shared, current),
                        None => self.offer_to_task(ui, shared),
                    }
                    return;
                }
                let current = listed.or_else(|| if was_listed { None } else { self.history_item(&id).cloned() });
                match current {
                    Some(current) => self.item_changed(ui, shared, current),
                    // Live news of an answer can beat the answer's own reply, which says how it went.
                    None if was_listed && self.asking_after.is_none() && !self.sending.contains(&id) => {
                        self.keep_draft(ui, shared);
                        self.closed_under_page(ui, shared);
                        // How it ended, and its place in History.
                        self.asking_after = Some(id.clone());
                        shared.ask(Request::Api(Api::InboxItem(id)));
                    }
                    None => {}
                }
            }
            Some(Showing::Permission(shown)) => {
                let id = shown.id.clone();
                match shared.permissions.iter().find(|permission| permission.id == id).cloned() {
                    Some(current) if self.closed_here || current != *shown => {
                        if self.closed_here {
                            self.say(ui, "");
                        }
                        let kept = self.form.kept(ui, true);
                        let typing = self.form.typing_in(ui);
                        self.fill_permission(ui, shared, current, Some(kept));
                        if let Some(question) = typing {
                            self.form.type_in(ui, &question);
                        }
                    }
                    Some(_) => {}
                    None if self.answered_here.as_ref() == Some(&id) => self.close(ui, shared),
                    None if self.closed_here || self.sending.contains(&id) => {}
                    None => {
                        self.keep_draft(ui, shared);
                        self.closed_under_page(ui, shared);
                    }
                }
            }
            None => {}
        }
        if let (Some(id), None) = (&self.waiting, &self.open)
            && let Some(item) = shared.inbox.iter().find(|item| item.id == *id).cloned()
        {
            self.waiting = None;
            self.fill_item(ui, shared, item, None);
        }
    }

    /// The page's item as it is now.
    fn item_changed<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, current: InboxItem) {
        let Some(Showing::Item(shown)) = &mut self.open else { return };
        if same_page(shown, &current) {
            let run = current.run.clone();
            *shown = current;
            if let Some(panel) = &mut self.panel {
                panel.set_server_run(run);
                panel.update(ui, &self.runners);
            }
            return;
        }
        self.fill_again(ui, shared, current);
    }

    /// Shows the page's item anew. It's all put back, and whoever was typing goes on.
    fn fill_again<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, current: InboxItem) {
        let kept = self.form.kept(ui, true);
        let typing = self.form.typing_in(ui);
        let typing_reply = self.need.as_ref().is_some_and(|need| ui.describe().into_iter().any(|info| info.focused && info.id == need.field));
        self.keep_draft(ui, shared);
        self.fill_item(ui, shared, current, Some(kept));
        if let Some(question) = typing {
            self.form.type_in(ui, &question);
        }
        if let Some(need) = self.need.as_ref().filter(|_| typing_reply) {
            ui.focus(need.field);
        }
    }

    /// An answer didn't go. What was typed stays, but for a secret. If the server said no, the page shows what's so now.
    fn answer_failed<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, id: &str, status: Option<u16>, why: &str) {
        self.sending.remove(id);
        if self.open_id() != Some(id) {
            shared.say_plain(ui, why);
            return;
        }
        self.say(ui, why);
        self.enable_answering(ui);
        if status.is_some_and(|status| (400..500).contains(&status)) {
            match &self.open {
                Some(Showing::Item(_)) => {
                    self.asking_after = Some(id.to_string());
                    shared.ask(Request::Api(Api::InboxItem(id.to_string())));
                }
                _ => shared.refresh_inbox(),
            }
        }
    }

    /// What the server says of one item.
    fn item_answered<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, item: &InboxItem) {
        if is_listed(item) {
            match shared.inbox.iter_mut().find(|known| known.id == item.id) {
                Some(known) => *known = item.clone(),
                None => shared.inbox.insert(0, item.clone()),
            }
        } else {
            shared.inbox.retain(|known| known.id != item.id);
        }
        let wanted = self.waiting.as_deref() == Some(item.id.as_str());
        let asked_after = self.asking_after.as_deref() == Some(item.id.as_str());
        if !wanted && !asked_after {
            return;
        }
        if !is_listed(item) {
            self.history.linked = Some(item.clone());
            if !self.history.open {
                self.history.open = true;
                self.load_history(shared);
            }
        }
        self.asking_after = None;
        self.waiting = None;
        if wanted {
            self.fill_item(ui, shared, item.clone(), None);
        } else if self.closed_here && !is_listed(item) {
            // Nothing on the page changes with hearing how it ended, as what's typed is being typed.
            if let Some(Showing::Item(shown)) = &mut self.open {
                *shown = item.clone();
            }
        } else if self.closed_here {
            self.opened_again(ui, shared, item.clone());
        } else {
            self.item_changed(ui, shared, item.clone());
        }
        shared.list_stale = true;
    }

    fn item_failed<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, id: &str) {
        if self.waiting.as_deref() == Some(id) {
            self.waiting = None;
            shared.say(ui, m::inbox_gone());
            self.at_top = true;
            shared.close_detail(Route::Inbox(None));
        }
        if self.asking_after.as_deref() == Some(id) {
            self.asking_after = None;
        }
    }

    /// A picture came, or won't.
    pub(super) fn picture_arrived<B: Backend>(&mut self, ui: &mut Ui<B>, blob: &str, picture: &Option<Arc<Picture>>) {
        self.form.picture_arrived(ui, blob, picture);
    }

    pub(super) fn wake_at(&self) -> Option<u64> {
        [self.look_at, self.ages_at, self.runners.wake_at()].into_iter().flatten().min()
    }

    pub(super) fn tick<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, now: u64) {
        self.runners.tick(shared, now);
        if self.look_at.is_some_and(|at| at <= now) {
            self.look(ui, shared, now);
        }
        if self.ages_at.is_some_and(|at| at <= now) {
            self.ages_at = Some(now + AGES_EVERY);
            shared.list_stale = true;
        }
    }

    /// What's on screen with the window in front counts as seen, and a notification is read only when the user says so.
    /// While anything unseen is off screen, this goes on looking.
    fn look<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, now: u64) {
        self.look_at = None;
        if !self.showing || !self.list_shown || !shared.focused {
            return;
        }
        let keys: Vec<String> = ui.get(self.list).map_or(Vec::new(), |list| list.visible_keys().into_iter().map(String::from).collect());
        let can_mark = |item: &&InboxItem| item.notification.is_null() && !self.marked.contains(&(item.id.clone(), item.revision));
        let shown: Vec<InboxItem> = shared
            .inbox
            .iter()
            .filter(can_mark)
            .filter(|item| keys.iter().any(|key| key.strip_prefix("i:") == Some(item.id.as_str())))
            .cloned()
            .collect();
        let ids = rules::unseen_shown_ids(&shown, true, true);
        if !ids.is_empty() {
            for item in shown.iter().filter(|item| ids.contains(&item.id)) {
                self.marked.insert((item.id.clone(), item.revision));
            }
            shared.ask(Request::Api(Api::MarkSeen(ids)));
        }
        // What's gone from the list has no more to say.
        self.marked.retain(|(id, _)| shared.inbox.iter().any(|item| item.id == *id));
        let more = shared.inbox.iter().filter(can_mark_now(&self.marked)).any(|item| item.state == "open" && item.seen_at.is_none());
        if more {
            self.look_at = Some(now + LOOK_EVERY);
        }
    }

    fn action<B: Backend>(&mut self, ui: &mut Ui<B>, message: oscar_ui::Msg, action: Action) {
        let button = ui.add(self.buttons, Button::new(message));
        self.actions.push((button, action));
    }
}

fn can_mark_now(marked: &BTreeSet<(String, i64)>) -> impl Fn(&&InboxItem) -> bool + '_ {
    move |item| item.notification.is_null() && !marked.contains(&(item.id.clone(), item.revision))
}

/// The route of a row's key.
fn route_of(key: &str) -> Route {
    match key.split_once(':') {
        Some(("p", id)) => Route::Permission(id.to_string()),
        Some((_, id)) => Route::Inbox(Some(id.to_string())),
        None => Route::Inbox(None),
    }
}

/// A call an item came with, closed unless it's been opened.
fn call_history<B: Backend>(ui: &Ui<B>, item: &InboxItem, open: bool) -> Option<Vec<Block>> {
    let call = item.call_history.as_object()?;
    let word = |message| ui.intl().format(&message);
    let mut blocks = vec![opens("call", &word(m::inbox_call_history()), open)];
    if open {
        let state = match call.get("state").and_then(Value::as_str) {
            Some("ringing") => m::inbox_call_ringing(),
            Some("connecting") => m::inbox_call_connecting(),
            Some("live") => m::inbox_call_live(),
            Some("missed") => m::inbox_call_missed(),
            Some("declined") => m::inbox_call_declined(),
            Some("failed") => m::inbox_call_failed(),
            _ => m::inbox_call_ended(),
        };
        blocks.push(quiet(&word(state)));
        for line in call.get("transcript").and_then(Value::as_array).map_or(&[][..], Vec::as_slice) {
            let said = line.get("text").and_then(Value::as_str).unwrap_or("");
            let words = if line.get("who").and_then(Value::as_str) == Some("user") { m::inbox_call_you(said) } else { m::inbox_call_assistant(said) };
            blocks.push(plain(&word(words)));
        }
    }
    Some(blocks)
}
