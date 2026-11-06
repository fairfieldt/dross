//! The window's state: which section is showing and what each keeps. Each section is a plain struct in its own file
//! with its page and what it remembers. It asks for things through `Shared::ask`, and the program carries them out and
//! brings the answers back through `news`; nothing here touches the network.
//!
//! To add a section, fill in its file (`webb.rs`, `files.rs`, `settings.rs`): `build` makes its page, `show` runs when a
//! route of it opens, `handle` takes its controls' events, `news` hears the server, and `rows` is the list beside the page.
mod display;
mod files;
mod find;
mod inbox;
mod list;
mod new_task;
mod proposal;
mod questions;
mod settings;
mod task_view;
mod tasks;
mod todos;
mod transcript_view;
mod webb;

use alloc::{collections::BTreeMap, string::{String, ToString}, vec::Vec};
use crate::api::{InboxItem, Machine, Permission, Session, WebbDisplay};
use crate::endpoints::Api;
use crate::http::uuid4;
use crate::m;
use crate::net::{News, Request};
use crate::route::{History, Route, Section};
use crate::endpoints::Answer;
use crate::rules::{TaskFilter, badge_count, merge_fetched};
use crate::servers::ServerList;
use crate::store::Store;
use files::Files;
use inbox::Inbox;
use list::Row as ListEntry;
use new_task::NewTask;
use oscar_text::Truncate;
use oscar_ui::{
    Backend, Event, Id, Key, Mods, Ui,
    widgets::{Align, Button, Column, Document, Frame, Label, List, Row, Scroll, Stack},
};
use settings::Settings;
use task_view::TaskPage;
use tasks::Tasks;
use todos::Todos;
use webb::Webb;

pub use transcript_view::MAX_PICTURES;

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

// The pages, in the order they're added to the stack.
const PAGE_BLANK: usize = 0;
const PAGE_TASK: usize = 1;
const PAGE_INBOX: usize = 2;
const PAGE_NEW: usize = 3;
const PAGE_WEBB: usize = 4;
const PAGE_FILES: usize = 5;
const PAGE_SETTINGS: usize = 6;
const PAGE_TODOS: usize = 7;

/// The preference that says which section the window was last in, by the route of its top.
const SECTION_PREF: &str = "section";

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

/// What every section uses: what the server has said, and how to ask it for more.
struct Shared {
    /// What's been heard of tasks, from lists and the live stream. What this holds isn't what shows: `rules` decides that.
    sessions: Vec<Session>,
    /// What the live stream said while a refresh was on its way, which is newer than what comes.
    changed: Vec<Session>,
    /// What the Tasks list is narrowed to.
    filter: TaskFilter,
    inbox: Vec<InboxItem>,
    permissions: Vec<Permission>,
    machines: Vec<Machine>,
    requests: Vec<Request>,
    random: fn() -> [u8; 16],
    /// Milliseconds since 1970, if this machine knows. Nothing that matters needs it: without it, nothing counts as old.
    clock: Option<fn() -> i64>,
    /// Where this server is, `https://HOST:PORT`, to make a link for elsewhere, and as Settings says it. Empty if there's none.
    origin: String,
    /// The session whose event stream is open.
    watching: Option<String>,
    /// Drafts, preferences and what's been seen.
    store: Store,
    /// Whether the window has the focus. Nothing counts as seen without it.
    focused: bool,
    status: Id<Label>,
    refreshing: bool,
    refresh_again: bool,
    /// The Inbox alone is being fetched, and whether it should be again, and the first half of what's on its way.
    refreshing_inbox: bool,
    refresh_inbox_again: bool,
    new_inbox: Option<Vec<InboxItem>>,
    /// A section's rows have changed.
    relist: bool,
    /// Where a section has asked to go, once it has finished what it's doing.
    going: Option<Route>,
    /// A detail that's finished with, and the place left in its section.
    closing: Option<Route>,
    /// What Webb's thread shows. See `display`.
    webb_display: display::Keeper,
    /// The origin of the server the program was started with, if it was.
    boot_origin: Option<String>,
    /// Whether this machine has certificates to check an HTTPS server with.
    can_use_https: bool,
    /// The servers there are pasted keys for.
    servers: ServerList,
    /// Whether the user chose another server to use, which the program sees to.
    switching: bool,
}

impl Shared {
    fn ask(&mut self, request: Request) {
        self.requests.push(request);
    }
    /// Has the event stream be this session's. There's one, for what's on show.
    fn watch(&mut self, session: Option<&str>) {
        if self.watching.as_deref() != session {
            self.watching = session.map(str::to_string);
            self.requests.push(Request::Watch(self.watching.clone()));
        }
    }
    fn new_id(&self) -> String {
        uuid4((self.random)())
    }
    fn refresh(&mut self) {
        if self.refreshing {
            self.refresh_again = true;
        } else {
            self.refreshing = true;
            self.changed.clear();
            self.requests.push(Request::Refresh(self.filter.clone()));
        }
    }
    /// What's open and what's waiting for permission, together, when only they have changed. One at a time.
    fn refresh_inbox(&mut self) {
        if self.refreshing_inbox {
            self.refresh_inbox_again = true;
        } else {
            self.refreshing_inbox = true;
            self.requests.push(Request::Api(Api::Inbox));
            self.requests.push(Request::Api(Api::Permissions));
        }
    }
    /// The Inbox came, as far as it did: what didn't is as it was.
    fn inbox_refreshed(&mut self) {
        if let Some(inbox) = self.new_inbox.take() {
            self.inbox = inbox;
        }
        self.refreshing_inbox = false;
        if core::mem::take(&mut self.refresh_inbox_again) {
            self.refresh_inbox();
        }
    }
    fn now(&self) -> Option<i64> {
        self.clock.map(|clock| clock())
    }
    /// Starts keeping `webb_display` up to date. A section that uses it calls this when it opens.
    fn want_webb_display(&mut self) {
        self.webb_display.want(&mut self.requests);
    }
    /// What Webb's thread shows, as far as is known. See `display`.
    fn webb_display(&self) -> &WebbDisplay {
        self.webb_display.value()
    }
    fn session(&self, id: &str) -> Option<&Session> {
        self.sessions.iter().find(|s| s.id == id)
    }
    /// A newer row for a task.
    fn keep_session(&mut self, session: &Session) {
        match self.sessions.iter_mut().find(|s| s.id == session.id) {
            Some(row) => *row = session.clone(),
            None => self.sessions.push(session.clone()),
        }
        if self.refreshing {
            self.changed.retain(|s| s.id != session.id);
            self.changed.push(session.clone());
        }
    }
    fn go_to(&mut self, route: Route) {
        self.going = Some(route);
    }
    /// What was open in this route's section has gone. The section is left at the route.
    fn close_detail(&mut self, route: Route) {
        self.closing = Some(route);
    }
    fn say<B: Backend>(&self, ui: &mut Ui<B>, message: oscar_ui::Msg) {
        ui.update(self.status, |status, _| status.set_message(message));
    }
    fn say_plain<B: Backend>(&self, ui: &mut Ui<B>, text: &str) {
        ui.update(self.status, |status, _| status.set_plain(text));
    }
    /// Follows a link. There's no browser here, so one leading elsewhere is copied.
    fn follow<B: Backend>(&mut self, ui: &mut Ui<B>, from: Id<Document>, url: &str) {
        if url.starts_with("#/") {
            let route = Route::parse(url);
            if section_ready(route.section()) {
                return self.go_to(route);
            }
        }
        ui.update(from, |_, cx| cx.set_clipboard(url));
        self.say(ui, m::link_copied());
    }
}

/// Whether the section has been built, so that links can lead to it.
fn section_ready(section: Section) -> bool {
    match section {
        Section::Inbox | Section::Tasks => true,
        Section::Webb | Section::Notes | Section::Scouts => Webb::READY,
        Section::Files => Files::READY,
        Section::Settings => Settings::READY,
        Section::Board => false,
    }
}

pub struct App {
    body: Id<Column>,
    tasks_button: Id<Button>,
    inbox_button: Id<Button>,
    new_button: Id<Button>,
    settings_button: Id<Button>,
    list: Id<List>,
    list_scroll: Id<Scroll>,
    pages: Id<Stack>,
    /// The rows of the list now, to find what one opens.
    rows: Vec<ListEntry>,

    route: Route,
    history: History,
    /// The route last open in each section.
    places: BTreeMap<Section, Route>,
    /// How far down each section's list was.
    list_offsets: BTreeMap<Section, u32>,

    shared: Shared,
    tasks: Tasks,
    task: TaskPage,
    inbox: Inbox,
    new_task: NewTask,
    webb: Webb,
    files: Files,
    settings: Settings,
    todos: Todos,
    pub closed: bool,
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
        let inbox_tools = ui.add(left, Row::new().gap(4));
        let frame = ui.add(left, Frame::sunken());
        ui.set_flex(frame, 1);
        let list_scroll = ui.add(frame, Scroll::new());
        // Letters are shortcuts, not a search of the rows.
        let list = ui.add(list_scroll, List::new().without_type_ahead());
        // Last, as on the other clients.
        let foot = ui.add(left, Row::new());
        let settings_button = ui.add(foot, Button::new(m::settings()));

        let pages = ui.add(main, Stack::new());
        ui.set_flex(pages, 2);
        // Nothing open.
        ui.add(pages, Column::new());
        let task = TaskPage::build(ui, pages);
        let inbox = Inbox::build(ui, pages, list, inbox_tools);
        let new_task = NewTask::build(ui, pages);
        let webb = Webb::build(ui, pages);
        let files = Files::build(ui, pages);
        let settings = Settings::build(ui, pages);
        let todos = Todos::build(ui, pages, inbox_tools);

        let status = ui.add(body, Label::plain("").truncate(Truncate::End).color(QUIET));

        Self {
            body,
            tasks_button,
            inbox_button,
            new_button,
            settings_button,
            list,
            list_scroll,
            pages,
            rows: Vec::new(),
            route: Route::Tasks,
            history: History::default(),
            places: BTreeMap::new(),
            list_offsets: BTreeMap::new(),
            shared: Shared {
                sessions: Vec::new(),
                changed: Vec::new(),
                filter: TaskFilter::default(),
                inbox: Vec::new(),
                permissions: Vec::new(),
                machines: Vec::new(),
                requests: Vec::new(),
                random,
                clock: None,
                origin: String::new(),
                watching: None,
                store: Store::in_memory(),
                focused: true,
                status,
                refreshing: false,
                refresh_again: false,
                refreshing_inbox: false,
                refresh_inbox_again: false,
                new_inbox: None,
                relist: false,
                going: None,
                closing: None,
                webb_display: display::Keeper::default(),
                boot_origin: None,
                can_use_https: false,
                servers: ServerList::in_memory(),
                switching: false,
            },
            tasks: Tasks::default(),
            task,
            inbox,
            new_task,
            webb,
            files,
            settings,
            todos,
            closed: false,
        }
    }

    /// The open task's text.
    pub fn transcript(&self) -> Id<Document> {
        self.task.view.document
    }

    /// The view it scrolls in.
    pub fn transcript_scroll(&self) -> Id<Scroll> {
        self.task.view.scroll
    }

    /// Says where this server is, `https://HOST:PORT`, for links to copy and for Settings to show and build commands from.
    pub fn set_origin(&mut self, origin: String) {
        self.shared.origin = origin;
    }

    /// The list beside the page.
    pub fn list(&self) -> Id<List> {
        self.list
    }

    pub fn take_requests(&mut self) -> Vec<Request> {
        core::mem::take(&mut self.shared.requests)
    }

    /// Replaces the status line. Empty hides what was there.
    pub fn say<B: Backend>(&mut self, ui: &mut Ui<B>, message: oscar_ui::Msg) {
        self.shared.say(ui, message);
    }

    /// The place on show.
    pub fn route(&self) -> &Route {
        &self.route
    }

    /// Tells it the time, as milliseconds since 1970, on a machine that knows. If this is the first it has heard, tracking
    /// what's unread starts now.
    pub fn set_clock(&mut self, clock: fn() -> i64) {
        self.shared.clock = Some(clock);
        self.shared.store.begin_seen(clock());
    }

    /// Says what Settings > Servers has to work with: the pasted keys, the server the program was started with, if it was,
    /// and whether this machine can check an HTTPS server.
    pub fn set_servers(&mut self, servers: ServerList, boot_origin: Option<&str>, can_use_https: bool) {
        self.shared.servers = servers;
        self.shared.boot_origin = boot_origin.map(str::to_string);
        self.shared.can_use_https = can_use_https;
    }

    /// Whether the user chose to use another server, which is then `ServerList::current`. The program stops the network,
    /// takes the servers back with `take_servers`, takes this window apart with `dismantle`, and builds it anew: nothing
    /// carries over but the disk.
    pub fn take_switch(&mut self) -> bool {
        core::mem::take(&mut self.shared.switching)
    }

    pub fn take_servers(&mut self) -> ServerList {
        core::mem::replace(&mut self.shared.servers, ServerList::in_memory())
    }

    /// Removes everything this added to the window, so that another can be built there.
    pub fn dismantle<B: Backend>(&mut self, ui: &mut Ui<B>) {
        ui.remove(self.body);
    }

    /// Gives it somewhere to keep drafts and the like, and goes back to the section it was in. Without this it keeps them
    /// for as long as it runs.
    pub fn attach_store<B: Backend>(&mut self, ui: &mut Ui<B>, mut store: Store) {
        if let Some(now) = self.shared.now() {
            store.begin_seen(now);
        }
        let section = store.pref(SECTION_PREF).and_then(|hash| hash.as_str()).map(|hash| Route::parse(hash).section());
        self.shared.webb_display.restore(&store);
        self.shared.store = store;
        // Its place isn't kept: what was open may be gone, and restoring has no effects.
        if let Some(section) = section.filter(|section| section_ready(*section)) {
            self.go(ui, section.top());
        }
        self.settle(ui);
    }

    /// The program is ending: saves what's unsaved.
    pub fn finish(&mut self) {
        self.shared.store.finish();
        self.shared.servers.finish();
    }

    pub fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, event: Event) {
        match event {
            Event::CloseRequested => self.closed = true,
            Event::Timeout => self.tick(ui),
            Event::WindowFocus(focused) => {
                self.shared.focused = focused;
                self.task.focus_changed(ui, &self.shared);
                self.inbox.focus_changed(ui);
            }
            Event::Activated(id) if id == self.tasks_button => self.open_section(ui, Section::Tasks),
            Event::Activated(id) if id == self.inbox_button => self.open_section(ui, Section::Inbox),
            Event::Activated(id) if id == self.new_button => self.go(ui, Route::NewTask),
            Event::Activated(id) if id == self.settings_button => self.open_section(ui, Section::Settings),
            Event::RowChosen(id, row) if id == self.list => {
                if let Some(route) = self.rows.get(row).and_then(|row| row.route.clone()) {
                    self.go(ui, route);
                }
            }
            Event::UnhandledKey { key: Key::Left, mods } if mods.0 & Mods::ALT != 0 => self.back(ui),
            Event::UnhandledKey { key: Key::Right, mods } if mods.0 & Mods::ALT != 0 => self.forward(ui),
            Event::UnhandledKey { key: Key::Back, .. } => self.back(ui),
            Event::UnhandledKey { key: Key::Forward, .. } => self.forward(ui),
            Event::UnhandledKey { key: Key::Character(c @ ('j' | 'J' | 'k' | 'K')), mods } if !mods.shortcut() && !mods.has(Mods::ALT) => {
                self.step_row(ui, matches!(c, 'j' | 'J'));
            }
            event => self.route_event(ui, event),
        }
        self.settle(ui);
    }

    /// Gives an event to the section it's for.
    fn route_event<B: Backend>(&mut self, ui: &mut Ui<B>, event: Event) {
        let shared = &mut self.shared;
        let _ = self.task.handle(ui, shared, event)
            || self.inbox.handle(ui, shared, event)
            || self.todos.handle(ui, shared, event)
            || self.new_task.handle(ui, shared, event)
            || self.tasks.handle(ui, shared, event)
            || self.webb.handle(ui, shared, event)
            || self.files.handle(ui, shared, event)
            || self.settings.handle(ui, shared, event);
    }

    /// Goes where a section asked to, now that it has finished.
    fn settle<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if let Some(route) = self.shared.closing.take() {
            let section = route.section();
            if self.route.section() == section {
                self.show_route(ui, route);
                ui.focus(self.list);
            } else {
                self.places.insert(section, route);
                self.drop_unused_task(ui);
            }
        }
        if let Some(route) = self.shared.going.take() {
            self.go(ui, route);
        }
        if core::mem::take(&mut self.shared.relist) {
            self.show_list(ui);
        }
        self.shared.store.schedule(ui.backend().now());
    }

    pub fn news<B: Backend>(&mut self, ui: &mut Ui<B>, news: News) {
        let relist = matches!(news, News::Lists { .. } | News::Session(_) | News::Answer(Answer::Session(_) | Answer::Children { .. }));
        self.absorb(ui, &news);
        if let News::Image { blob, picture } = &news {
            self.inbox.picture_arrived(ui, blob, picture);
        }
        match news {
            news @ (News::Image { .. }
            | News::Item(..)
            | News::TaskStale(_)
            | News::TaskReset(_)
            | News::Page { .. }
            | News::CaughtUp { .. }
            | News::Delta(_)
            | News::Streams { .. }
            | News::StreamsEnded { .. }
            | News::Command(_)
            | News::Sent { .. }
            | News::SendFailed { .. }) => self.task.take_news(ui, &mut self.shared, news),
            news => {
                let shared = &mut self.shared;
                self.task.news(ui, shared, &news);
                self.inbox.news(ui, shared, &news);
                self.todos.news(ui, shared, &news);
                self.new_task.news(ui, shared, &news);
                self.tasks.news(ui, shared, &news);
                self.webb.news(ui, shared, &news);
                self.files.news(ui, shared, &news);
                self.settings.news(ui, shared, &news);
            }
        }
        self.shared.relist |= relist;
        self.settle(ui);
    }

    /// Keeps what the server has said, before the sections hear of it.
    fn absorb<B: Backend>(&mut self, ui: &mut Ui<B>, news: &News) {
        let shared = &mut self.shared;
        shared.webb_display.hear(news, &mut shared.requests, &mut shared.store);
        match news {
            News::Stale | News::Changed => shared.refresh(),
            News::Lists { sessions, inbox, permissions, machines } => {
                shared.refreshing = false;
                shared.sessions = merge_fetched(sessions.clone(), core::mem::take(&mut shared.changed));
                if core::mem::take(&mut shared.refresh_again) {
                    shared.refresh();
                }
                shared.inbox = inbox.clone();
                shared.permissions = permissions.clone();
                shared.machines = machines.clone();
                shared.say_plain(ui, "");
            }
            News::InboxChanged => shared.refresh_inbox(),
            News::Answer(Answer::Inbox(inbox)) => shared.new_inbox = Some(inbox.clone()),
            News::Answer(Answer::Permissions(permissions)) => {
                shared.permissions = permissions.clone();
                shared.inbox_refreshed();
            }
            // What was there is still the best there is.
            News::ApiFailed { call: Api::Inbox, .. } => shared.say(ui, m::inbox_refresh_failed()),
            News::ApiFailed { call: Api::Permissions, .. } => {
                shared.inbox_refreshed();
                shared.say(ui, m::inbox_refresh_failed());
            }
            News::Session(session) | News::Answer(Answer::Session(session)) => shared.keep_session(session),
            News::Failed(why) => {
                shared.refreshing = false;
                shared.say_plain(ui, why);
            }
            News::Offline(why) => {
                shared.refreshing = false;
                shared.say(ui, m::offline(why.as_str()));
            }
            News::Refused(_) => {
                shared.refreshing = false;
                shared.say(ui, m::refused());
            }
            News::SignedOut => shared.say(ui, m::signed_out()),
            _ => {}
        }
    }

    /// When the window next has something to do by itself, on the backend's clock: for `Ui::wait`.
    pub fn wake_at(&self) -> u64 {
        [self.tasks.wake_at(), self.task.wake_at(), self.inbox.wake_at(), self.todos.wake_at(), self.webb.wake_at(), self.files.wake_at(), self.settings.wake_at(), self.shared.store.wake_at()]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or(u64::MAX)
    }

    fn tick<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let now = ui.backend().now();
        let shared = &mut self.shared;
        self.tasks.tick(ui, shared, now);
        self.task.tick(ui, shared, now);
        self.inbox.tick(ui, shared, now);
        self.todos.tick(shared, now);
        self.webb.tick(ui, shared, now);
        self.files.tick(ui, shared, now);
        self.settings.tick(ui, shared, now);
        shared.store.tick(now);
    }

    /// Opens a section at its place. A section already showing stays as it is.
    fn open_section<B: Backend>(&mut self, ui: &mut Ui<B>, section: Section) {
        // To-dos are a place within the Inbox, and it's a way back from them.
        let here = self.route.section() == section;
        if here && !matches!(self.route, Route::Todos { .. }) {
            return;
        }
        let place = if here { section.top() } else { self.places.get(&section).cloned().unwrap_or_else(|| section.top()) };
        let route = if section == Section::Inbox { self.inbox.entry(ui, &self.shared, place) } else { place };
        self.go(ui, route);
    }

    /// Goes to the row beside the open one, leaving the keyboard on the list, as J and K are for walking along it.
    fn step_row<B: Backend>(&mut self, ui: &mut Ui<B>, forward: bool) {
        if matches!(self.route.section(), Section::Webb) {
            return;
        }
        let Some(next) = list::beside(&self.rows, &self.route.place(), forward).cloned() else { return };
        if next != self.route.place() {
            self.go(ui, next.clone());
            list::reveal(ui, self.list, &self.rows, &next);
        }
        ui.focus(self.list);
    }

    /// Goes to a place, which then belongs to Back and Forward.
    pub fn go<B: Backend>(&mut self, ui: &mut Ui<B>, route: Route) {
        self.history.visit(route.clone());
        self.show_route(ui, route);
    }

    fn back<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if let Some(route) = self.history.back() {
            self.show_route(ui, route);
        }
    }

    fn forward<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if let Some(route) = self.history.forward() {
            self.show_route(ui, route);
        }
    }

    pub fn open_task<B: Backend>(&mut self, ui: &mut Ui<B>, id: &str) {
        self.go(ui, Route::task(id));
    }

    pub fn open_inbox_item<B: Backend>(&mut self, ui: &mut Ui<B>, id: &str) {
        self.go(ui, Route::Inbox(Some(id.to_string())));
    }

    /// Makes a place the one on show, with its page and list.
    fn show_route<B: Backend>(&mut self, ui: &mut Ui<B>, route: Route) {
        let (leaving, section) = (self.route.section(), route.section());
        if leaving != section {
            let offset = ui.get(self.list_scroll).map_or(0, Scroll::offset);
            self.list_offsets.insert(leaving, offset);
            self.shared.store.set_pref(SECTION_PREF, section.top().to_hash().into());
        }
        self.route = route.clone();
        self.places.insert(section, route.clone());
        self.inbox.set_place(ui, section == Section::Inbox, matches!(route, Route::Todos { .. }));
        self.todos.set_showing(ui, matches!(route, Route::Todos { .. }));
        if !matches!(route, Route::NewTask) {
            self.new_task.hide();
        }
        if section != Section::Settings {
            self.settings.hide(ui);
        }
        // First, as a control can only take focus once its page is showing.
        let page = self.page_of(&route);
        ui.update(self.pages, |pages, _| pages.show(page));
        // First, as closing a task forgets the pictures waiting, and what's opening may ask for some.
        self.drop_unused_task(ui);
        let shared = &mut self.shared;
        self.task.set_showing(ui, shared, page == PAGE_TASK);
        match &route {
            Route::Task { id, item } => self.task.open(ui, shared, id, item.as_deref()),
            Route::Permission(id) => self.inbox.show_permission(ui, shared, id),
            Route::Inbox(Some(id)) => self.inbox.show_item(ui, shared, id),
            Route::Inbox(None) => self.inbox.leave(ui),
            Route::Todos { .. } => self.todos.show(ui, shared, &route),
            Route::NewTask => self.new_task.show(ui, shared),
            Route::Webb(_) | Route::Notes(_) | Route::Scouts(_) => self.webb.show(ui, shared, &route),
            Route::Files(_) => self.files.show(ui, shared, &route),
            Route::Settings(_) | Route::Machines | Route::AddMachine(_) | Route::Phone | Route::Connect | Route::WebbDisplay => {
                self.settings.show(ui, shared, &route);
            }
            Route::Tasks | Route::Search(_) | Route::Board(_) => {}
        }
        self.show_list(ui);
        if leaving != section {
            let offset = self.list_offsets.get(&section).copied().unwrap_or(0);
            ui.update(self.list_scroll, |scroll, cx| scroll.scroll_to(cx, offset));
        }
        self.shared.store.schedule(ui.backend().now());
    }

    /// The page that shows a place. One that has gone shows nothing.
    fn page_of(&self, route: &Route) -> usize {
        match route {
            Route::Task { .. } => PAGE_TASK,
            Route::Permission(_) | Route::Inbox(Some(_)) => PAGE_INBOX,
            Route::Todos { id: Some(_), .. } => PAGE_TODOS,
            Route::NewTask => PAGE_NEW,
            Route::Webb(_) | Route::Notes(_) | Route::Scouts(_) => PAGE_WEBB,
            Route::Files(_) => PAGE_FILES,
            Route::Settings(_) | Route::Machines | Route::AddMachine(_) | Route::Phone | Route::Connect | Route::WebbDisplay => PAGE_SETTINGS,
            _ => PAGE_BLANK,
        }
    }

    /// Closes the open task once no section's place is its page. A hidden one stays open, so it comes back as it was.
    fn drop_unused_task<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let Some(open) = self.task.open_id() else { return };
        let used = self.places.values().any(|place| matches!(place, Route::Task { id, .. } if id == open));
        if !used {
            self.task.leave(ui, &mut self.shared);
        }
    }

    /// Redraws the list beside the page, and the Inbox count.
    fn show_list<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let count = badge_count(&self.shared.inbox, &self.shared.permissions);
        ui.update(self.inbox_button, |button, _| button.set_message(m::inbox_count(count as i64)));
        let shared = &mut self.shared;
        let selected = match &self.route {
            Route::Task { id, .. } => Some(id.as_str()),
            _ => None,
        };
        self.rows = match self.route.section() {
            Section::Tasks => self.tasks.rows(ui, shared, selected),
            Section::Inbox if matches!(self.route, Route::Todos { .. }) => self.todos.rows(ui),
            Section::Inbox => self.inbox.rows(ui, shared),
            Section::Webb | Section::Notes | Section::Scouts => self.webb.rows(ui, shared, &self.route),
            Section::Files => self.files.rows(ui, shared, &self.route),
            Section::Settings => self.settings.rows(ui, shared, &self.route),
            Section::Board => Vec::new(),
        };
        list::show_rows(ui, self.list, &self.rows, &self.route.place());
    }
}
