//! The window's state. Tasks and the inbox on the left, whichever is open on the right. It asks
//! for things through `take_requests` and hears back through `news`; it never touches the network.
use alloc::{string::{String, ToString}, vec::Vec};
use crate::api::{InboxItem, Item, Lifecycle, Machine, Page, Permission, Question, Session};
use crate::http::uuid4;
use crate::net::{News, PAGE, Request};
use crate::text;
use crate::transcript::{self, Pictures};
use crate::m;
use oscar_text::Truncate;
use oscar_ui::{
    Backend, Event, Id, Key, Ui,
    widgets::{
        Activated, Align, Block, BlockRow, Button, Column, Document, Frame, Label, List, ListRow, Picture, Row, Scroll, Section,
        Stack, TextArea,
    },
};
use serde_json::{Map, Value, json};
use alloc::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub const WIDTH: u32 = 800;
pub const HEIGHT: u32 = 640;
/// The smallest size the user can make the window.
pub const MIN_WIDTH: u32 = 560;
pub const MIN_HEIGHT: u32 = 360;
const LEFT_MIN: u32 = 200;
const QUIET: u32 = 0x5f5f5f;
const MAX_INPUT: usize = 64 << 10;
/// How much of one block of text is laid out.
const MAX_BLOCK: usize = 16 << 10;
const MAX_ENTRIES: usize = 400;
const PAGE_BLANK: usize = 0;
const PAGE_TASK: usize = 1;
const PAGE_INBOX: usize = 2;
const PAGE_NEW: usize = 3;
/// The most memory an open task's pictures may keep. Past this, the rest show by name.
pub const MAX_PICTURES: usize = 64 << 20;
/// The row that asks for earlier messages. Items' own keys come from the server and have an id in them.
const OLDER: &str = "older";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum View {
    Tasks,
    Inbox,
}

#[derive(Clone, PartialEq, Eq, Debug)]
enum Target {
    Heading,
    Task(String),
    Item(String),
    /// A permission, which opens its task.
    Permission(String),
}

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

/// One button on the permission strip or an inbox question.
enum Choice {
    Allow { id: String, decision: &'static str },
    Answer { question: String, label: String, multiple: bool },
}

pub struct App {
    tasks_button: Id<Button>,
    inbox_button: Id<Button>,
    new_button: Id<Button>,
    list: Id<List>,
    pages: Id<Stack>,
    status: Id<Label>,

    heading: Id<Label>,
    transcript: Id<Document>,
    scroll: Id<Scroll>,
    asks: Id<Column>,
    input: Id<TextArea>,
    send: Id<Button>,
    stop: Id<Button>,

    item_from: Id<Label>,
    item_text: Id<Label>,
    item_body: Id<Column>,
    item_answer: Id<TextArea>,
    item_buttons: Id<Row>,
    item_actions: Vec<(Id<Button>, Value)>,
    item_complete: Option<Id<Button>>,
    item_choices: Vec<(Id<Button>, Choice)>,
    item_chosen: BTreeMap<String, (Id<Label>, Vec<String>)>,
    item_groups: Vec<Id<Column>>,

    machine_list: Id<List>,
    harness_list: Id<List>,
    folder_list: Id<List>,
    folder: Id<TextArea>,
    prompt: Id<TextArea>,
    start: Id<Button>,
    cancel: Id<Button>,
    machine_ids: Vec<String>,
    harnesses: Vec<String>,
    folders: Vec<String>,
    new_machine: Option<String>,
    new_harness: Option<String>,
    start_id: Option<(String, String)>,

    view: View,
    sessions: Vec<Session>,
    inbox: Vec<InboxItem>,
    permissions: Vec<Permission>,
    machines: Vec<Machine>,
    targets: Vec<Target>,
    open: Option<OpenTask>,
    open_item: Option<String>,
    ask_choices: Vec<(Id<Button>, Choice)>,
    ask_rows: Vec<Id<Column>>,
    /// What's being sent and its id, reused if the same text is sent again after a failure: the
    /// server treats the two as one message.
    sending: Option<(String, String)>,
    refreshing: bool,
    refresh_again: bool,
    requests: Vec<Request>,
    random: fn() -> [u8; 16],
    pub closed: bool,
}

fn truncated(text: &str) -> String {
    if text.len() <= MAX_BLOCK {
        return text.to_string();
    }
    let mut end = MAX_BLOCK;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

fn first_line(text: &str) -> &str {
    text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim()
}

/// Asks for the pictures of an item that haven't been asked for yet, unless they wouldn't fit.
fn ask_for_pictures(open: &mut OpenTask, requests: &mut Vec<Request>, item: &Item) {
    for blob in item.pictures() {
        if !open.pictures.contains_key(blob) {
            open.pictures.insert(blob.to_string(), None);
            if open.picture_bytes < MAX_PICTURES {
                requests.push(Request::Image(blob.to_string()));
            }
        }
    }
}

impl App {
    pub fn build<B: Backend>(ui: &mut Ui<B>, random: fn() -> [u8; 16]) -> Self {
        let root = ui.root();
        let body = ui.add(root, Column::new().padding(8).gap(6));
        ui.set_flex(body, 1);
        let main = ui.add(body, Row::new().gap(8).align(Align::Stretch));
        ui.set_flex(main, 1);

        let left = ui.add(main, Column::new().gap(6));
        ui.set_flex(left, 1);
        // Enough for its buttons, however narrow the window.
        ui.set_min_size(left, LEFT_MIN, 0);
        let nav = ui.add(left, Row::new().gap(4));
        let tasks_button = ui.add(nav, Button::new(m::tasks()));
        let inbox_button = ui.add(nav, Button::new(m::inbox_count(0)));
        let new_button = ui.add(nav, Button::new(m::new_task()));
        let frame = ui.add(left, Frame::sunken());
        ui.set_flex(frame, 1);
        let scroll = ui.add(frame, Scroll::new());
        let list = ui.add(scroll, List::new());

        let pages = ui.add(main, Stack::new());
        ui.set_flex(pages, 2);
        // Nothing open.
        ui.add(pages, Column::new());

        let task = ui.add(pages, Column::new().gap(6));
        let heading = ui.add(task, Label::plain("").truncate(Truncate::End));
        let frame = ui.add(task, Frame::sunken());
        ui.set_flex(frame, 1);
        let transcript_scroll = ui.add(frame, Scroll::new().follow_end());
        let transcript = ui.add(transcript_scroll, Document::new());
        let asks = ui.add(task, Column::new().gap(4));
        let compose = ui.add(task, Row::new().gap(4).align(Align::Stretch));
        let input = ui.add(compose, TextArea::lines(2, 6).label(m::message()).submit_on_enter().max_bytes(MAX_INPUT));
        ui.set_flex(input, 1);
        let send = ui.add(compose, Button::new(m::send()));
        let stop = ui.add(compose, Button::new(m::stop()));

        let item = ui.add(pages, Column::new().gap(6));
        let item_from = ui.add(item, Label::plain("").truncate(Truncate::End).color(QUIET));
        let frame = ui.add(item, Frame::sunken());
        ui.set_flex(frame, 1);
        let scroll = ui.add(frame, Scroll::new());
        let item_body = ui.add(scroll, Column::new().padding(6).gap(8));
        let item_text = ui.add(item_body, Label::plain(""));
        let item_answer = ui.add(item, TextArea::lines(2, 4).label(m::answer_label()).max_bytes(MAX_INPUT));
        let item_buttons = ui.add(item, Row::new().gap(4));

        let form = ui.add(pages, Column::new().gap(6));
        ui.add(form, Label::new(m::machine()));
        let frame = ui.add(form, Frame::sunken());
        ui.set_flex(frame, 1);
        let scroll = ui.add(frame, Scroll::new());
        let machine_list = ui.add(scroll, List::new());
        ui.add(form, Label::new(m::harness()));
        let frame = ui.add(form, Frame::sunken());
        ui.set_min_size(frame, 0, 72);
        let scroll = ui.add(frame, Scroll::new());
        let harness_list = ui.add(scroll, List::new());
        ui.add(form, Label::new(m::folder()));
        let frame = ui.add(form, Frame::sunken());
        ui.set_flex(frame, 1);
        let scroll = ui.add(frame, Scroll::new());
        let folder_list = ui.add(scroll, List::new());
        let folder = ui.add(form, TextArea::field().label(m::folder()).max_bytes(4096));
        ui.add(form, Label::new(m::prompt()));
        let prompt = ui.add(form, TextArea::lines(3, 6).label(m::prompt()).max_bytes(MAX_INPUT));
        let buttons = ui.add(form, Row::new().gap(4).at_end());
        let cancel = ui.add(buttons, Button::new(m::cancel()));
        let start = ui.add(buttons, Button::new(m::start()));

        let status = ui.add(body, Label::plain("").truncate(Truncate::End).color(QUIET));
        ui.set_enabled(start, false);

        Self {
            tasks_button,
            inbox_button,
            new_button,
            list,
            pages,
            status,
            heading,
            transcript,
            scroll: transcript_scroll,
            asks,
            input,
            send,
            stop,
            item_from,
            item_text,
            item_body,
            item_answer,
            item_buttons,
            item_actions: Vec::new(),
            item_complete: None,
            item_choices: Vec::new(),
            item_chosen: BTreeMap::new(),
            item_groups: Vec::new(),
            machine_list,
            harness_list,
            folder_list,
            folder,
            prompt,
            start,
            cancel,
            machine_ids: Vec::new(),
            harnesses: Vec::new(),
            folders: Vec::new(),
            new_machine: None,
            new_harness: None,
            start_id: None,
            view: View::Tasks,
            sessions: Vec::new(),
            inbox: Vec::new(),
            permissions: Vec::new(),
            machines: Vec::new(),
            targets: Vec::new(),
            open: None,
            open_item: None,
            ask_choices: Vec::new(),
            ask_rows: Vec::new(),
            sending: None,
            refreshing: false,
            refresh_again: false,
            requests: Vec::new(),
            random,
            closed: false,
        }
    }

    /// The open task's text.
    pub fn transcript(&self) -> Id<Document> {
        self.transcript
    }

    pub fn take_requests(&mut self) -> Vec<Request> {
        core::mem::take(&mut self.requests)
    }

    /// Replaces the status line. Empty hides what was there.
    pub fn say<B: Backend>(&mut self, ui: &mut Ui<B>, message: oscar_ui::Msg) {
        ui.update(self.status, |status, _| status.set_message(message));
    }
    fn say_plain<B: Backend>(&mut self, ui: &mut Ui<B>, text: &str) {
        ui.update(self.status, |status, _| status.set_plain(text));
    }

    fn new_id(&self) -> String {
        uuid4((self.random)())
    }

    fn refresh(&mut self) {
        if self.refreshing {
            self.refresh_again = true;
        } else {
            self.refreshing = true;
            self.requests.push(Request::Refresh);
        }
    }

    pub fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, event: Event) {
        match event {
            Event::CloseRequested => self.closed = true,
            Event::Activated(id) if id == self.tasks_button => self.show_view(ui, View::Tasks),
            Event::Activated(id) if id == self.inbox_button => self.show_view(ui, View::Inbox),
            Event::Activated(id) if id == self.new_button => self.open_form(ui),
            Event::Activated(id) if id == self.send => self.send_message(ui),
            Event::Submitted(id) if id == self.input => self.send_message(ui),
            Event::Activated(id) if id == self.stop => self.interrupt(),
            Event::Activated(id) if id == self.start => self.start_task(ui),
            Event::Activated(id) if id == self.cancel => self.close_page(ui),
            Event::Changed(id) if id == self.folder || id == self.prompt => self.update_start(ui),
            Event::RowChosen(id, row) if id == self.list => self.choose(ui, row),
            Event::RowChosen(id, row) if id == self.machine_list => self.choose_machine(ui, row),
            Event::RowChosen(id, row) if id == self.harness_list => {
                self.new_harness = self.harnesses.get(row).cloned();
                self.update_start(ui);
            }
            Event::RowChosen(id, row) if id == self.folder_list => {
                if let Some(path) = self.folders.get(row).cloned() {
                    ui.update(self.folder, |folder, cx| folder.set_text(cx, &path));
                    self.update_start(ui);
                }
            }
            Event::UnhandledKey { key: Key::PageUp, .. } => {
                ui.update(self.scroll, |scroll, cx| scroll.page(cx, -1));
            }
            Event::UnhandledKey { key: Key::PageDown, .. } => {
                ui.update(self.scroll, |scroll, cx| scroll.page(cx, 1));
            }
            Event::Activated(id) => self.activated(ui, id),
            _ => {}
        }
    }

    fn activated<B: Backend>(&mut self, ui: &mut Ui<B>, id: oscar_ui::AnyId) {
        if id == self.transcript {
            match ui.update(self.transcript, |document, _| document.take_activated()).flatten() {
                Some(Activated::Row(key)) => self.use_row(ui, key),
                Some(Activated::Link(url)) => self.follow(ui, &url),
                Some(Activated::Image(_)) | None => {}
            }
            return;
        }
        if let Some((_, choice)) = self.ask_choices.iter().find(|(b, _)| id == *b) {
            if let Choice::Allow { id, decision } = choice {
                self.requests.push(Request::Permission { id: id.clone(), decision, client_id: uuid4((self.random)()) });
            }
            return;
        }
        if let Some((_, body)) = self.item_actions.iter().find(|(b, _)| id == *b) {
            let mut body = body.clone();
            if body["action"] == "reply" {
                let typed = ui.get(self.item_answer).map_or(String::new(), |a| a.text().trim().to_string());
                if typed.is_empty() {
                    return;
                }
                body["text"] = Value::String(typed);
            }
            self.reply(body);
            return;
        }
        if self.item_complete.is_some_and(|b| id == b) {
            self.complete_answers(ui);
            return;
        }
        let picked = self.item_choices.iter().find(|(b, _)| id == *b).and_then(|(_, choice)| match choice {
            Choice::Answer { question, label, multiple } => Some((question.clone(), label.clone(), *multiple)),
            Choice::Allow { .. } => None,
        });
        if let Some((question, label, multiple)) = picked {
            self.pick(ui, &question, label, multiple);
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

    fn use_row<B: Backend>(&mut self, ui: &mut Ui<B>, key: String) {
        let Some(open) = &mut self.open else { return };
        if key == OLDER {
            if let Some(first) = open.entries.first() {
                self.requests.push(Request::Older(open.id.clone(), first.item.ord));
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

    /// Follows a link. There's no browser here, so one leading elsewhere is copied.
    fn follow<B: Backend>(&mut self, ui: &mut Ui<B>, url: &str) {
        if let Some(task) = transcript::task_of_route(url) {
            return self.open_task(ui, &task);
        }
        ui.update(self.transcript, |_, cx| cx.set_clipboard(url));
        self.say(ui, m::link_copied());
    }

    pub fn news<B: Backend>(&mut self, ui: &mut Ui<B>, news: News) {
        match news {
            News::Image { blob, picture } => self.picture_arrived(ui, blob, picture),
            News::Stale | News::Changed => self.refresh(),
            News::Lists { sessions, inbox, permissions, machines } => {
                self.refreshing = false;
                if core::mem::take(&mut self.refresh_again) {
                    self.refresh();
                }
                self.sessions = sessions;
                self.inbox = inbox;
                self.permissions = permissions;
                self.machines = machines;
                self.say_plain(ui, "");
                self.show_lists(ui);
                self.update_open_task(ui);
                self.update_asks(ui);
                if self.ui_on_form(ui) {
                    self.show_machines(ui);
                }
                if let Some(id) = self.open_item.clone()
                    && !self.inbox.iter().any(|i| i.id == id)
                {
                    self.close_page(ui);
                }
            }
            News::Session(session) => {
                match self.sessions.iter_mut().find(|s| s.id == session.id) {
                    Some(row) => *row = session,
                    None => self.sessions.push(session),
                }
                self.sessions.retain(|s| !s.archived);
                self.show_lists(ui);
                self.update_open_task(ui);
            }
            News::Item(session, item) => {
                if self.open.as_ref().is_some_and(|o| o.id == session && o.loaded) {
                    if let Some(open) = &mut self.open {
                        open.cursor = open.cursor.max(item.seq);
                    }
                    self.upsert(ui, item);
                    self.mark_reviewed();
                }
            }
            News::TaskStale(session) => self.catch_up(&session),
            News::TaskReset(session) => {
                if self.open.as_ref().is_some_and(|o| o.id == session) {
                    self.requests.push(Request::Open(session));
                }
            }
            News::Page { session, page, older } => self.page(ui, &session, page, older),
            News::CaughtUp { session, page, count } => self.caught_up(ui, &session, page, count),
            News::Sent => self.sending = None,
            News::SendFailed(why) => {
                if let Some((text, _)) = &self.sending {
                    let text = text.clone();
                    let empty = ui.get(self.input).is_some_and(|i| i.text().is_empty());
                    if empty {
                        ui.update(self.input, |input, cx| input.set_text(cx, &text));
                    }
                }
                self.say_plain(ui, &why);
            }
            News::Replied => self.close_page(ui),
            News::Folders(machine, folders) => {
                if self.new_machine.as_deref() == Some(&machine) {
                    let rows = folders.iter().map(|f| ListRow::item(f.clone(), f.clone())).collect();
                    self.folders = folders;
                    ui.update(self.folder_list, |list, cx| list.set_rows(cx, rows));
                }
            }
            News::Started(session) => {
                self.start_id = None;
                ui.update(self.prompt, |prompt, cx| prompt.set_text(cx, ""));
                self.view = View::Tasks;
                self.open_task(ui, &session);
                self.refresh();
            }
            News::StartFailed(why) => self.say_plain(ui, &why),
            News::Failed(why) => {
                self.refreshing = false;
                self.say_plain(ui, &why);
            }
            News::Offline(why) => {
                self.refreshing = false;
                self.say(ui, m::offline(why.as_str()));
            }
            News::SignedOut => self.say(ui, m::signed_out()),
        }
    }

    fn ui_on_form<B: Backend>(&self, ui: &Ui<B>) -> bool {
        ui.get(self.pages).is_some_and(|p| p.showing() == PAGE_NEW)
    }

    fn show_view<B: Backend>(&mut self, ui: &mut Ui<B>, view: View) {
        self.view = view;
        self.show_lists(ui);
    }

    /// Redraws the left list and the Inbox count.
    fn show_lists<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let count = self.inbox.len() + self.permissions.len();
        ui.update(self.inbox_button, |button, _| button.set_message(m::inbox_count(count as i64)));
        let (mut rows, mut targets) = (Vec::new(), Vec::new());
        match self.view {
            View::Tasks => {
                let mut sessions: Vec<&Session> = self.sessions.iter().collect();
                sessions.sort_by(|a, b| a.lifecycle.cmp(&b.lifecycle).then(b.order.cmp(&a.order)));
                let mut group = None;
                for session in sessions {
                    if group != Some(session.lifecycle) {
                        group = Some(session.lifecycle);
                        let name = match session.lifecycle {
                            Lifecycle::Waiting => m::waiting(),
                            Lifecycle::Working => m::working(),
                            Lifecycle::Stopped => m::stopped(),
                            Lifecycle::Done => m::done(),
                        };
                        rows.push(ListRow::heading(format!("group {:?}", session.lifecycle), ui.intl().format(&name)));
                        targets.push(Target::Heading);
                    }
                    let detail = match (session.machine.as_str(), session.project.as_str()) {
                        (machine, "") => machine.to_string(),
                        (machine, project) => format!("{machine} · {project}"),
                    };
                    let unread = if session.reviewed { "" } else { "• " };
                    rows.push(ListRow::item(session.id.clone(), format!("{unread}{}", session.label())).detail(detail));
                    targets.push(Target::Task(session.id.clone()));
                }
            }
            View::Inbox => {
                for permission in &self.permissions {
                    let title = ui.intl().format(&m::permission(permission.tool.as_str()));
                    rows.push(ListRow::item(format!("permission {}", permission.session), title).detail(permission.detail.clone()));
                    targets.push(Target::Permission(permission.session.clone()));
                }
                for item in &self.inbox {
                    let unread = if item.seen { "" } else { "• " };
                    rows.push(ListRow::item(format!("item {}", item.id), format!("{unread}{}", first_line(&item.text))).detail(item.from.clone()));
                    targets.push(Target::Item(item.id.clone()));
                }
            }
        }
        let open = match (&self.open, &self.open_item) {
            (Some(task), _) => Some(Target::Task(task.id.clone())),
            (_, Some(item)) => Some(Target::Item(item.clone())),
            _ => None,
        };
        let selected = open.and_then(|o| targets.iter().position(|t| *t == o)).map(|at| rows[at].key.clone());
        self.targets = targets;
        ui.update(self.list, |list, cx| {
            list.set_rows(cx, rows);
            match &selected {
                Some(key) => list.select_key(key),
                None => list.clear_selection(),
            }
        });
    }

    fn choose<B: Backend>(&mut self, ui: &mut Ui<B>, row: usize) {
        match self.targets.get(row).cloned() {
            Some(Target::Task(id) | Target::Permission(id)) => self.open_task(ui, &id),
            Some(Target::Item(id)) => self.open_inbox_item(ui, &id),
            _ => {}
        }
    }

    fn close_page<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.leave_task(ui);
        self.open_item = None;
        ui.update(self.pages, |pages, _| pages.show(PAGE_BLANK));
        ui.focus(self.list);
        self.show_lists(ui);
    }

    fn leave_task<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if self.open.take().is_some() {
            ui.update(self.transcript, |document, _| document.clear());
            self.requests.push(Request::ForgetImages);
            self.requests.push(Request::Watch(None));
        }
    }

    pub fn open_task<B: Backend>(&mut self, ui: &mut Ui<B>, id: &str) {
        if self.open.as_ref().is_some_and(|o| o.id == id) {
            ui.update(self.pages, |pages, _| pages.show(PAGE_TASK));
            self.open_item = None;
            return;
        }
        self.leave_task(ui);
        self.open_item = None;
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
        self.requests.push(Request::Open(id.to_string()));
        self.requests.push(Request::Watch(Some(id.to_string())));
        ui.update(self.pages, |pages, _| pages.show(PAGE_TASK));
        self.update_open_task(ui);
        self.update_asks(ui);
        self.show_lists(ui);
        ui.focus(self.input);
    }

    /// The open task's heading and what can be done to it.
    fn update_open_task<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let Some(open) = &self.open else { return };
        let session = self.sessions.iter().find(|s| s.id == open.id);
        let label = session.map_or(String::new(), Session::label);
        let (can_send, can_interrupt) = session.map_or((false, false), |s| (s.can_send, s.can_interrupt));
        ui.update(self.heading, |heading, _| heading.set_plain(label));
        ui.set_enabled(self.send, can_send);
        ui.set_enabled(self.input, can_send);
        ui.set_enabled(self.stop, can_interrupt);
        if let Some(session) = session
            && open.epoch != 0
            && session.epoch != 0
            && session.epoch != open.epoch
        {
            self.requests.push(Request::Open(session.id.clone()));
            if let Some(open) = &mut self.open {
                open.epoch = session.epoch;
            }
        }
        self.mark_reviewed();
    }

    /// The task's final answer has now been shown.
    fn mark_reviewed(&mut self) {
        let Some(open) = &mut self.open else { return };
        let Some(session) = self.sessions.iter().find(|s| s.id == open.id) else { return };
        if !open.loaded || session.reviewed {
            return;
        }
        if let Some(item) = &session.final_item
            && open.reviewed.as_ref() != Some(item)
            && open.entries.iter().any(|e| e.item.id == *item)
        {
            open.reviewed = Some(item.clone());
            self.requests.push(Request::Reviewed { session: session.id.clone(), item: item.clone() });
        }
    }

    /// Permissions the open task is waiting on, above its message box.
    fn update_asks<B: Backend>(&mut self, ui: &mut Ui<B>) {
        for row in self.ask_rows.drain(..) {
            ui.remove(row);
        }
        self.ask_choices.clear();
        let Some(open) = &self.open else { return };
        let pending: Vec<Permission> = self.permissions.iter().filter(|p| p.session == open.id).cloned().collect();
        for permission in pending {
            let row = ui.add(self.asks, Column::new().gap(2));
            ui.add(row, Label::new(m::permission(permission.tool.as_str())));
            if !permission.detail.is_empty() {
                ui.add(row, Label::plain(truncated(&permission.detail)).color(QUIET));
            }
            let buttons = ui.add(row, Row::new().gap(4));
            for (message, decision) in [(m::allow_once(), "allowOnce"), (m::allow_always(), "allowAlways"), (m::deny(), "deny")] {
                let button = ui.add(buttons, Button::new(message));
                self.ask_choices.push((button, Choice::Allow { id: permission.id.clone(), decision }));
            }
            self.ask_rows.push(row);
        }
    }

    fn catch_up(&mut self, session: &str) {
        let Some(open) = &mut self.open else { return };
        if open.id != session || !open.loaded {
            return;
        }
        if open.catching_up {
            open.again = true;
        } else {
            open.catching_up = true;
            self.requests.push(Request::CatchUp(session.to_string(), open.cursor));
        }
    }

    fn page<B: Backend>(&mut self, ui: &mut Ui<B>, session: &str, page: Page, older: bool) {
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
        self.render_all(ui, items);
        self.update_open_task(ui);
    }

    fn caught_up<B: Backend>(&mut self, ui: &mut Ui<B>, session: &str, page: Page, count: usize) {
        let Some(open) = &mut self.open else { return };
        if open.id != session {
            return;
        }
        open.catching_up = false;
        if page.epoch != open.epoch {
            open.epoch = page.epoch;
            self.requests.push(Request::Open(session.to_string()));
            return;
        }
        let high = page.items.iter().map(|i| i.seq).max().unwrap_or(open.cursor);
        open.cursor = if count < PAGE { page.head_seq.max(high) } else { high };
        let again = core::mem::take(&mut open.again) || count >= PAGE;
        for item in page.items {
            self.upsert(ui, item);
        }
        if again {
            self.catch_up(session);
        }
        self.mark_reviewed();
    }

    /// Replaces what's shown with these items, in order. What's in view stays in view.
    fn render_all<B: Backend>(&mut self, ui: &mut Ui<B>, mut items: Vec<Item>) {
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
            ask_for_pictures(open, &mut self.requests, &item);
            let section = transcript::section(&item, &open.opened, &open.pictures, ui.intl());
            entries.push(Entry { item, shown: section.is_some() });
            sections.extend(section);
        }
        open.entries = entries;
        ui.update(self.scroll, |scroll, cx| scroll.hold_position(cx));
        ui.update(self.transcript, |document, _| document.set_sections(sections));
    }

    /// Adds an item or changes the one it updates.
    fn upsert<B: Backend>(&mut self, ui: &mut Ui<B>, item: Item) {
        let Some(open) = &mut self.open else { return };
        ask_for_pictures(open, &mut self.requests, &item);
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
                self.render_all(ui, items);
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
        self.render_all(ui, items);
    }

    fn send_message<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let Some(open) = &self.open else { return };
        let id = open.id.clone();
        if !self.sessions.iter().any(|s| s.id == id && s.can_send) {
            return;
        }
        let Some(text) = ui.get(self.input).map(|i| i.text().to_string()) else { return };
        if text.trim().is_empty() {
            return;
        }
        let client_id = match &self.sending {
            Some((sent, client_id)) if *sent == text => client_id.clone(),
            _ => self.new_id(),
        };
        self.sending = Some((text.clone(), client_id.clone()));
        ui.update(self.input, |input, cx| input.set_text(cx, ""));
        self.say_plain(ui, "");
        self.requests.push(Request::Send { session: id, text, client_id });
    }

    fn interrupt(&mut self) {
        if let Some(open) = &self.open {
            let session = open.id.clone();
            self.requests.push(Request::Interrupt { session, client_id: self.new_id() });
        }
    }

    pub fn open_inbox_item<B: Backend>(&mut self, ui: &mut Ui<B>, id: &str) {
        self.leave_task(ui);
        let Some(item) = self.inbox.iter().find(|i| i.id == id).cloned() else { return };
        self.open_item = Some(item.id.clone());
        for (button, _) in self.item_actions.drain(..) {
            ui.remove(button);
        }
        if let Some(button) = self.item_complete.take() {
            ui.remove(button);
        }
        for group in self.item_groups.drain(..) {
            ui.remove(group);
        }
        self.item_choices.clear();
        self.item_chosen.clear();

        ui.update(self.item_from, |from, _| from.set_plain(item.from.clone()));
        ui.update(self.item_text, |body, _| body.set_plain(truncated(&text::strip_ansi(&item.text))));
        ui.update(self.item_answer, |answer, cx| answer.set_text(cx, ""));
        let mut wants_text = false;
        for question in &item.questions {
            wants_text |= self.add_question(ui, question);
        }
        let buttons = self.item_buttons;
        let action = |ui: &mut Ui<B>, this: &mut Self, message, body: Value| {
            let button = ui.add(buttons, Button::new(message));
            this.item_actions.push((button, body));
        };
        match item.kind.as_str() {
            "question" => {
                if !item.questions.is_empty() {
                    self.item_complete = Some(ui.add(buttons, Button::new(m::complete())));
                }
                action(ui, self, m::skip(), json!({"action": "skip"}));
            }
            "approval" => {
                action(ui, self, m::approve(), json!({"action": "approve"}));
                action(ui, self, m::deny(), json!({"action": "deny"}));
            }
            _ if item.needs => {
                wants_text = true;
                action(ui, self, m::reply(), json!({"action": "reply"}));
                action(ui, self, m::complete(), json!({"action": "dismiss"}));
            }
            _ => action(ui, self, m::mark_read(), json!({"action": "dismiss"})),
        }
        ui.set_enabled(self.item_answer, wants_text);
        if wants_text {
            ui.focus(self.item_answer);
        } else {
            ui.focus(self.list);
        }
        if !item.seen {
            self.requests.push(Request::Seen { id: item.id.clone(), revision: item.revision });
        }
        ui.update(self.pages, |pages, _| pages.show(PAGE_INBOX));
        self.show_lists(ui);
    }

    /// Whether the question can be answered in the text box.
    fn add_question<B: Backend>(&mut self, ui: &mut Ui<B>, question: &Question) -> bool {
        let group = ui.add(self.item_body, Column::new().gap(4));
        self.item_groups.push(group);
        ui.add(group, Label::plain(question.text.clone()));
        let row = ui.add(group, Column::new().gap(2));
        for option in &question.options {
            let button = ui.add(row, Button::plain(option.clone()));
            self.item_choices.push((
                button,
                Choice::Answer { question: question.id.clone(), label: option.clone(), multiple: question.multi },
            ));
        }
        let chosen = ui.add(group, Label::plain("").color(QUIET));
        self.item_chosen.insert(question.id.clone(), (chosen, Vec::new()));
        !question.secret && (question.other || question.options.is_empty())
    }

    fn pick<B: Backend>(&mut self, ui: &mut Ui<B>, question: &str, label: String, multiple: bool) {
        let Some((chosen, picked)) = self.item_chosen.get_mut(question) else { return };
        if multiple {
            match picked.iter().position(|p| *p == label) {
                Some(at) => {
                    picked.remove(at);
                }
                None => picked.push(label),
            }
        } else {
            *picked = vec![label];
        }
        let shown = picked.join(", ");
        let chosen = *chosen;
        ui.update(chosen, |chosen, _| chosen.set_plain(shown));
    }

    /// Sends what's chosen. The text box answers the one question that has nothing chosen.
    fn complete_answers<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let Some(id) = &self.open_item else { return };
        let Some(item) = self.inbox.iter().find(|i| i.id == *id) else { return };
        let typed = ui.get(self.item_answer).map_or(String::new(), |a| a.text().trim().to_string());
        let mut answers = Map::new();
        for question in &item.questions {
            let mut picked = self.item_chosen.get(&question.id).map_or(Vec::new(), |(_, p)| p.clone());
            if picked.is_empty() && !typed.is_empty() && !question.secret && (question.other || question.options.is_empty()) {
                picked.push(typed.clone());
            }
            if picked.is_empty() {
                return;
            }
            answers.insert(question.id.clone(), json!(picked));
        }
        self.reply(json!({"action": "answer", "answers": answers}));
    }

    fn reply(&mut self, body: Value) {
        let Some(id) = self.open_item.clone() else { return };
        self.requests.push(Request::Reply { id, body });
    }

    fn open_form<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.leave_task(ui);
        self.open_item = None;
        ui.update(self.pages, |pages, _| pages.show(PAGE_NEW));
        self.show_machines(ui);
        self.show_lists(ui);
        ui.focus(self.prompt);
    }

    fn show_machines<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let online: Vec<&Machine> = self.machines.iter().filter(|m| m.online).collect();
        let rows = online.iter().map(|m| ListRow::item(m.id.clone(), m.name.clone())).collect();
        self.machine_ids = online.iter().map(|m| m.id.clone()).collect();
        let selected = self.new_machine.clone();
        ui.update(self.machine_list, |list, cx| {
            list.set_rows(cx, rows);
            match &selected {
                Some(key) => list.select_key(key),
                None => list.clear_selection(),
            }
        });
    }

    fn choose_machine<B: Backend>(&mut self, ui: &mut Ui<B>, row: usize) {
        let Some(id) = self.machine_ids.get(row).cloned() else { return };
        let harnesses = self.machines.iter().find(|m| m.id == id).map_or(Vec::new(), |m| m.harnesses.clone());
        let rows = harnesses.iter().map(|h| ListRow::item(h.clone(), h.clone())).collect();
        let first = harnesses.first().cloned();
        self.new_harness = first.clone();
        self.harnesses = harnesses;
        ui.update(self.harness_list, |list, cx| {
            list.set_rows(cx, rows);
            if let Some(first) = &first {
                list.select_key(first);
            }
        });
        self.folders.clear();
        ui.update(self.folder_list, |list, cx| list.set_rows(cx, Vec::new()));
        self.requests.push(Request::Folders(id.clone()));
        self.new_machine = Some(id);
        self.update_start(ui);
    }

    fn update_start<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let filled = |ui: &Ui<B>, id: Id<TextArea>| ui.get(id).is_some_and(|t| !t.text().trim().is_empty());
        let ready = self.new_machine.is_some() && self.new_harness.is_some() && filled(ui, self.folder) && filled(ui, self.prompt);
        ui.set_enabled(self.start, ready);
    }

    fn start_task<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let (Some(machine), Some(harness)) = (self.new_machine.clone(), self.new_harness.clone()) else { return };
        let text = |id: Id<TextArea>| ui.get(id).map_or(String::new(), |t| t.text().trim().to_string());
        let (folder, prompt) = (text(self.folder), text(self.prompt));
        if folder.is_empty() || prompt.is_empty() {
            return;
        }
        let client_id = match &self.start_id {
            Some((sent, client_id)) if *sent == prompt => client_id.clone(),
            _ => self.new_id(),
        };
        self.start_id = Some((prompt.clone(), client_id.clone()));
        self.requests.push(Request::Start { machine, harness, folder, prompt, client_id });
    }
}
