//! The window's state: which section is showing and what each keeps. Each section is a plain struct in its own file
//! with its page and what it remembers. It asks for things through `Shared::ask`, and the program carries them out and
//! brings the answers back through `news`; nothing here touches the network.
//!
//! To add a section, fill in its file (`webb.rs`, `files.rs`, `settings.rs`): `build` makes its page, `show` runs when a
//! route of it opens, `handle` takes its controls' events, `news` hears the server, and `rows` is the list beside the page.
//! `Shared::list` is that list, whose rows' other events reach `handle` too, and a section can put controls above it in the
//! list pane, as `Tasks::build` does.
mod board;
mod commands;
mod composer;
mod display;
mod files;
mod find;
mod inbox;
mod keys;
mod list;
mod new_task;
mod presence;
mod proposal;
mod notes;
mod questions;
mod saves;
mod scouts;
mod search;
mod settings;
mod sidebar;
mod strip;
mod task_view;
mod tasks;
mod todos;
mod transcript_view;
mod webb;

use alloc::{collections::{BTreeMap, BTreeSet}, string::{String, ToString}, vec::Vec};
use crate::api::{InboxItem, Machine, Permission, Session, WebbDisplay};
use crate::endpoints::Api;
use crate::http::uuid4;
use crate::m;
use crate::net::{News, Request};
use crate::route::{self, History, Route, Section};
use crate::endpoints::{Answer, LIST_LIMIT};
use crate::rules::{TaskFilter, badge_count, merge_fetched};
use crate::servers::ServerList;
use crate::store::Store;
use board::Board;
use commands::DetailCommands;
use composer::FilePicker;
use files::Files;
use inbox::Inbox;
use new_task::NewTask;
use oscar_text::Truncate;
use oscar_ui::{
    Backend, Event, Id, Key, Ui,
    widgets::{Align, Column, Document, Frame, Label, List, Row, Scroll, Select, Split, Stack},
};
use presence::Presence;
use search::Search;
use settings::Settings;
use sidebar::Sidebar;
use strip::Strip;
use task_view::TaskPage;
use tasks::Tasks;
use todos::Todos;
use webb::Webb;

pub use transcript_view::MAX_PICTURES;

pub const WIDTH: u32 = 1040;
pub const HEIGHT: u32 = 680;
/// The smallest size the user can make the window.
pub const MIN_WIDTH: u32 = 560;
pub const MIN_HEIGHT: u32 = 360;
/// The sidebar's and the list's widths, until the user moves them.
const SIDEBAR_WIDTH: u32 = 150;
const SIDEBAR_LEAST: u32 = 110;
const SIDEBAR_MOST: u32 = 260;
const LIST_WIDTH: u32 = 340;
const LIST_LEAST: u32 = 240;
const LIST_MOST: u32 = 480;
const PANE_MARGIN: u32 = 4;
/// Below this width the list has no more than this.
const COMPACT_BELOW: u32 = 900;
const LIST_COMPACT: u32 = 280;
/// Below this width the list and what's open in it take turns.
const STACK_BELOW: u32 = 700;
/// How often the list shows what the live stream says, in nanoseconds. When many tasks are busy, doing it for each row
/// costs a large part of a core: see `examples/list_cost.rs`.
const LIVE_EVERY: u64 = 100_000_000;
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
const PAGE_BOARD: usize = 8;

/// The preference that says which section the window was last in, by the route of its top.
const SECTION_PREF: &str = "section";
const SIDEBAR_PREF: &str = "sidebar-width";
const LIST_PREF: &str = "list-width";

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
    /// The filter of the refresh on its way, and of the last to come.
    asked: Option<TaskFilter>,
    listed: Option<TaskFilter>,
    /// The last refresh failed.
    list_failed: bool,
    /// Tasks that came with "Show more", which a refresh doesn't bring.
    paged: BTreeSet<String>,
    /// The order of the oldest task listed, if the server may have more.
    older_than: Option<i64>,
    /// The list beside the page, which each section fills with its `rows`.
    list: Id<List>,
    list_scroll: Id<Scroll>,
    /// Something has changed what the list shows, or how the panes share the window. What the live stream has changed
    /// is apart, as it can wait.
    list_stale: bool,
    live_stale: bool,
    layout_stale: bool,
    /// The keyboard is to leave the filter, for the list or what's taken its place.
    leaving_filter: bool,
    /// The search field has been emptied.
    leave_search: bool,
    /// What's unread in Webb, for the sidebar.
    webb_unread: usize,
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
    /// Where a section has asked to go, once it has finished what it's doing.
    going: Option<Route>,
    /// A detail that's finished with, and the place left in its section.
    closing: Option<Route>,
    /// The draft that wants a file chosen, and the files chosen and being looked at, by draft and path.
    file_for: Option<String>,
    /// A file to save, once the program has opened the window that chooses where.
    save_wanted: Option<saves::SaveWanted>,
    attaching: Vec<(String, String)>,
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
            self.list_failed = false;
            self.changed.clear();
            self.asked = Some(self.filter.clone());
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
    /// A refresh has come: keeps what it doesn't bring and still matters, which is the open task and what "Show more" added.
    fn take_list(&mut self, fetched: Vec<Session>, open: Option<&str>) {
        self.refreshing = false;
        self.listed = Some(self.asked.take().unwrap_or_else(|| self.filter.clone()));
        // Once "Show more" has been used, what it reached stands.
        if self.paged.is_empty() {
            self.older_than = if fetched.len() < LIST_LIMIT { None } else { fetched.iter().map(Session::order).min() };
        }
        let mut merged = merge_fetched(fetched, core::mem::take(&mut self.changed));
        let known: BTreeSet<&str> = merged.iter().map(|session| session.id.as_str()).collect();
        let kept: Vec<Session> = self
            .sessions
            .drain(..)
            .filter(|session| !known.contains(session.id.as_str()) && (Some(session.id.as_str()) == open || self.paged.contains(&session.id)))
            .collect();
        merged.extend(kept);
        self.sessions = merged;
        if core::mem::take(&mut self.refresh_again) {
            self.refresh();
        }
    }
    /// A refresh failed. One wanted since then is still wanted.
    fn list_not_taken(&mut self) {
        if core::mem::take(&mut self.refreshing) {
            self.list_failed = true;
        }
        self.asked = None;
        if core::mem::take(&mut self.refresh_again) {
            self.refresh();
        }
    }
    /// The list is of something else now: what "Show more" added isn't part of it.
    fn scope_changed(&mut self) {
        self.paged.clear();
        self.older_than = None;
        self.list_stale = true;
    }
    /// What "Show more" brought. What the live stream said of a task since is newer.
    fn add_page(&mut self, page: &[Session]) {
        self.older_than = if page.len() < LIST_LIMIT { None } else { page.iter().map(Session::order).min() };
        for session in page {
            self.paged.insert(session.id.clone());
            if self.session(&session.id).is_none() {
                self.sessions.push(session.clone());
            }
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
    /// Asks for a file to be saved, wherever the user chooses.
    fn save(&mut self, wanted: saves::SaveWanted) {
        self.save_wanted = Some(wanted);
    }
    fn say<B: Backend>(&self, ui: &mut Ui<B>, message: oscar_ui::Msg) {
        ui.update(self.status, |status, _| status.set_message(message));
    }
    fn say_plain<B: Backend>(&self, ui: &mut Ui<B>, text: &str) {
        ui.update(self.status, |status, _| status.set_plain(text));
    }
    /// Says something failed, and why.
    fn say_failed<B: Backend>(&self, ui: &mut Ui<B>, failed: oscar_ui::Msg, why: &str) {
        let words = failed_words(ui, failed, why);
        self.say_plain(ui, &words);
    }
    /// Follows a link. There's no browser here, so one leading elsewhere is copied.
    fn follow<B: Backend>(&mut self, ui: &mut Ui<B>, from: Id<Document>, url: &str) {
        if let Some(route) = route::local_route(url, &self.origin).filter(|route| section_ready(route.section())) {
            return self.go_to(route);
        }
        ui.update(from, |_, cx| cx.set_clipboard(url));
        self.say(ui, m::link_copied());
    }
}

/// That something failed, and why, if that's known.
fn failed_words<B: Backend>(ui: &Ui<B>, failed: oscar_ui::Msg, why: &str) -> String {
    let failed = ui.intl().format(&failed);
    if why.is_empty() { failed } else { format!("{failed} {why}") }
}

/// A failure with no words has a reason here, for each section to say. One refused in front of the server hasn't reached it, so
/// its status isn't the server's, and says nothing of whether what was asked for exists.
fn with_reason<B: Backend>(ui: &Ui<B>, news: News) -> News {
    match news {
        News::ApiFailed { call, status: Some(status), why } if why.is_empty() => {
            let why = ui.intl().format(&crate::words::no_reason(status));
            // Auth keys say a 404 is that there are none on this server, as is so.
            let keeps = matches!(call, Api::AuthKeys | Api::SaveAuthKey { .. } | Api::RemoveAuthKey { .. });
            News::ApiFailed { call, status: Some(status).filter(|status| keeps || !crate::words::refused_in_front(*status)), why }
        }
        News::AnswerFailed { id, status: Some(status), why } if why.is_empty() => {
            let why = ui.intl().format(&crate::words::no_reason(status));
            News::AnswerFailed { id, status: Some(status).filter(|status| !crate::words::refused_in_front(*status)), why }
        }
        news => news,
    }
}

/// Whether the section has been built, so that links can lead to it.
fn section_ready(section: Section) -> bool {
    match section {
        Section::Inbox | Section::Tasks => true,
        Section::Webb | Section::Notes | Section::Scouts => Webb::READY,
        Section::Files => Files::READY,
        Section::Settings => Settings::READY,
        Section::Board => true,
    }
}

pub struct App {
    body: Id<Column>,
    sidebar: Sidebar,
    /// What holds the sidebar's lists.
    sections: Id<Column>,
    /// The sidebar beside everything else, and the list beside what's open in it.
    sidebar_split: Id<Split>,
    list_split: Id<Split>,
    list_pane: Id<Column>,
    detail_pane: Id<Row>,
    commands: DetailCommands,
    list: Id<List>,
    list_scroll: Id<Scroll>,
    pages: Id<Stack>,
    /// What each row of the list opens.
    rows: Vec<Option<Route>>,
    /// What the row whose menu is open leads to.
    menu_row: Option<Route>,
    /// How wide the window is, and the widths the user chose.
    width: u32,
    sidebar_width: u32,
    list_width: u32,
    list_showing: bool,
    detail_showing: bool,
    back_showing: bool,
    title: String,
    /// When the list can next show what the live stream has said.
    live_at: u64,

    route: Route,
    history: History,
    /// The route last open in each section.
    places: BTreeMap<Section, Route>,
    /// How far down each section's list was.
    list_offsets: BTreeMap<Section, u32>,

    shared: Shared,
    strip: Strip,
    search: Search,
    presence: Presence,
    /// It has said it's closing, and that's on its way.
    said_closing: bool,
    tasks: Tasks,
    task: TaskPage,
    inbox: Inbox,
    new_task: NewTask,
    webb: Webb,
    files: Files,
    settings: Settings,
    files_window: FilePicker,
    todos: Todos,
    board: Board,
    pub closed: bool,
}

impl App {
    pub fn build<B: Backend>(ui: &mut Ui<B>, random: fn() -> [u8; 16]) -> Self {
        let width = ui.canvas().width();
        let root = ui.root();
        let body = ui.add(root, Column::new().padding(8).gap(6));
        ui.set_flex(body, 1);
        let strip = Strip::build(ui, body);
        let sidebar_split = ui.add(body, Split::side_by_side(SIDEBAR_WIDTH).limits(SIDEBAR_LEAST, SIDEBAR_MOST).label(m::window_sidebar_bar()));
        ui.set_flex(sidebar_split, 1);
        let side = ui.add(sidebar_split, Column::new().gap(4));
        let search = Search::build(ui, side);
        let sections = ui.add(side, Column::new());
        ui.set_flex(sections, 1);
        let sidebar = Sidebar::build(ui, sections);
        let list_split = ui.add(sidebar_split, Split::side_by_side(LIST_WIDTH).limits(LIST_LEAST, LIST_MOST).label(m::window_list_bar()));

        let list_pane = ui.add(list_split, Column::new().gap(6));
        let tasks = Tasks::build(ui, list_pane);
        let inbox_tools = ui.add(list_pane, Row::new().gap(4));
        let board_tools = ui.add(list_pane, Row::new().gap(4));
        let above_list = ui.add(list_pane, Column::new().gap(4));
        let files_tools = ui.add(list_pane, Row::new().gap(4).align(Align::Center));
        let frame = ui.add(list_pane, Frame::sunken());
        ui.set_flex(frame, 1);
        let list_scroll = ui.add(frame, Scroll::new().report_scrolling());
        // J and K belong to the window, not to finding a row by its first letter.
        let list = ui.add(list_scroll, List::new().label(m::window_list()).without_type_ahead());

        // Words on the page keep off the bar.
        let detail_pane = ui.add(list_split, Row::new().align(Align::Stretch));
        let margin = ui.add(detail_pane, Column::new());
        ui.set_min_size(margin, PANE_MARGIN, 0);
        let detail = ui.add(detail_pane, Column::new().gap(6));
        ui.set_flex(detail, 1);
        let commands = DetailCommands::build(ui, detail);
        let pages = ui.add(detail, Stack::new());
        ui.set_flex(pages, 1);
        // Nothing open.
        ui.add(pages, Column::new());
        let task = TaskPage::build(ui, pages);
        let inbox = Inbox::build(ui, pages, list, inbox_tools);
        let new_task = NewTask::build(ui, pages);
        let webb = Webb::build(ui, pages, above_list);
        let files = Files::build(ui, pages, files_tools, body);
        let settings = Settings::build(ui, pages);
        let todos = Todos::build(ui, pages, inbox_tools);
        let board = Board::build(ui, pages, board_tools);

        let status = ui.add(body, Label::plain("").truncate(Truncate::End).color(QUIET));

        let mut app = Self {
            body,
            sidebar,
            sections,
            sidebar_split,
            list_split,
            list_pane,
            detail_pane,
            commands,
            list,
            list_scroll,
            pages,
            rows: Vec::new(),
            menu_row: None,
            width,
            sidebar_width: SIDEBAR_WIDTH,
            list_width: LIST_WIDTH,
            list_showing: true,
            detail_showing: true,
            back_showing: false,
            title: String::new(),
            live_at: 0,
            route: Route::Tasks,
            history: History::default(),
            places: BTreeMap::new(),
            list_offsets: BTreeMap::new(),
            shared: Shared {
                sessions: Vec::new(),
                changed: Vec::new(),
                filter: TaskFilter::default(),
                asked: None,
                listed: None,
                list_failed: false,
                paged: BTreeSet::new(),
                older_than: None,
                list,
                list_scroll,
                list_stale: false,
                live_stale: false,
                layout_stale: false,
                leaving_filter: false,
                leave_search: false,
                webb_unread: 0,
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
                going: None,
                closing: None,
                file_for: None,
                save_wanted: None,
                attaching: Vec::new(),
                webb_display: display::Keeper::default(),
                boot_origin: None,
                can_use_https: false,
                servers: ServerList::in_memory(),
                switching: false,
            },
            strip,
            search,
            presence: Presence::new(uuid4(random())),
            said_closing: false,
            tasks,
            task,
            inbox,
            new_task,
            webb,
            files,
            settings,
            files_window: FilePicker::default(),
            todos,
            board,
            closed: false,
        };
        app.place_list(ui);
        app.lay_out(ui);
        app.show_list(ui);
        app
    }

    /// The open task's text.
    pub fn transcript(&self) -> Id<Document> {
        self.task.view.document
    }

    /// The view it scrolls in.
    pub fn transcript_scroll(&self) -> Id<Scroll> {
        self.task.view.scroll
    }

    /// The controls that narrow the task list: its mode, machine and harness.
    pub fn task_filters(&self) -> [Id<Select>; 3] {
        self.tasks.selects()
    }

    /// The list of sections.
    pub fn sidebar(&self) -> Id<List> {
        self.sidebar.list()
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
        let width = |key: &str| store.pref(key).and_then(|width| width.as_u64()).map(|width| width.min(u32::MAX as u64) as u32);
        self.sidebar_width = width(SIDEBAR_PREF).unwrap_or(self.sidebar_width).clamp(SIDEBAR_LEAST, SIDEBAR_MOST);
        self.list_width = width(LIST_PREF).unwrap_or(self.list_width).clamp(LIST_LEAST, LIST_MOST);
        self.sidebar.attach(&store);
        self.shared.store = store;
        let sidebar_width = self.sidebar_width;
        ui.update(self.sidebar_split, |split, _| split.set_position(sidebar_width));
        self.place_list(ui);
        self.shared.list_stale = true;
        // Its place isn't kept: what was open may be gone, and restoring has no effects.
        if let Some(section) = section.filter(|section| section_ready(*section)) {
            self.go(ui, section.top());
        }
        self.settle(ui);
    }

    /// Whether a page has asked for a file to be chosen, so that the program should call `open_file_window`.
    pub fn file_window_wanted(&self) -> bool {
        self.shared.file_for.is_some() || self.shared.save_wanted.is_some()
    }

    /// A window that chooses a file to attach, or where to save one. The program holds it, keeps it up to date with
    /// `sync_file_window` before waiting, waits on it along with this one using `AnyWindow`, and gives its events to
    /// `file_window_event`.
    pub fn open_file_window<B: Backend>(&mut self, ui: &mut Ui<B>) -> Option<Ui<B>> {
        let window = if self.shared.save_wanted.is_some() { self.files.open_save_window(ui, &mut self.shared) } else { self.files_window.open(ui, &mut self.shared) };
        self.settle(ui);
        window
    }

    pub fn sync_file_window<B: Backend>(&mut self, window: &mut Ui<B>) {
        self.files_window.sync(window);
        self.files.sync_save_window(window);
    }

    /// `false` once the file window should close.
    pub fn file_window_event<B: Backend>(&mut self, ui: &mut Ui<B>, window: &mut Ui<B>, event: Event) -> bool {
        let open = if self.files.save_window_open() {
            self.files.save_window_event(ui, window, &mut self.shared, &event)
        } else {
            self.files_window.handle(window, &mut self.shared, &event)
        };
        self.settle(ui);
        open
    }

    /// The program is ending: saves what's unsaved.
    pub fn finish(&mut self) {
        self.shared.store.finish();
        self.shared.servers.finish();
    }

    /// Closing: the server hears of it, as what it last heard would stand for over a minute.
    fn close(&mut self) {
        self.closed = true;
        self.said_closing = self.presence.closing(&mut self.shared);
    }

    /// Whether the window said it's closing, whose answer is worth a moment's wait.
    pub fn said_closing(&self) -> bool {
        self.said_closing
    }

    pub fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, event: Event) {
        if !matches!(event, Event::Timeout) {
            self.presence.touch(ui.backend().now());
        }
        if let Event::UnhandledKey { key, mods } = event
            && self.window_key(ui, key, mods)
        {
            self.settle(ui);
            return;
        }
        match event {
            Event::CloseRequested => self.close(),
            Event::Timeout => self.tick(ui),
            Event::WindowFocus(focused) => {
                self.shared.focused = focused;
                self.task.focus_changed(ui, &self.shared);
                self.inbox.focus_changed(ui);
            }
            Event::Resized { width, .. } => {
                self.width = width;
                self.place_list(ui);
                self.lay_out(ui);
            }
            Event::Activated(id) if id == self.strip.retry_id() => self.refresh_all(ui),
            Event::Activated(id) if self.strip.dismissed(ui, id) => {}
            event if self.command_event(ui, event) => {}
            Event::RowChosen(id, row) if self.sidebar.owns(id) => {
                let by_key = self.sidebar.chosen_by_key(ui, id);
                if let Some(section) = self.sidebar.section_at(id, row) {
                    self.open_section(ui, section);
                    if by_key {
                        ui.focus(id);
                    }
                }
            }
            Event::RowToggled(id, _) if self.sidebar.owns(id) => {
                let folded = !self.sidebar.folded();
                self.sidebar.set_folded(&mut self.shared.store, folded);
                self.shared.list_stale = true;
            }
            Event::RowChosen(id, row) if id == self.list => {
                // The keyboard stays in a list it's moving through.
                let by_key = ui.get(self.list).is_some_and(List::chosen_by_key);
                if let Some(route) = self.rows.get(row).cloned().flatten() {
                    self.go(ui, route);
                    if by_key {
                        ui.focus(self.list);
                    }
                }
            }
            // Enter on a task's row goes on to its message box.
            Event::RowActivated(id, row) if id == self.list && matches!(self.rows.get(row), Some(Some(Route::Task { .. }))) => {
                self.task.take_keyboard(ui);
            }
            Event::Changed(id) if id == self.sidebar_split => {
                self.sidebar_width = ui.get(self.sidebar_split).map_or(self.sidebar_width, Split::position);
                self.shared.store.set_pref(SIDEBAR_PREF, self.sidebar_width.into());
            }
            Event::Changed(id) if id == self.list_split => {
                self.list_width = ui.get(self.list_split).map_or(self.list_width, Split::position);
                self.shared.store.set_pref(LIST_PREF, self.list_width.into());
            }
            event => {
                self.route_event(ui, event);
            }
        }
        self.settle(ui);
    }

    /// Whether the keyboard is in what's open beside the list.
    fn keyboard_in_page<B: Backend>(&self, ui: &mut Ui<B>) -> bool {
        let shown = ui.describe();
        let page = shown.iter().find(|info| info.id == self.detail_pane).map(|info| info.rect);
        let focused = shown.iter().find(|info| info.focused).map(|info| info.rect);
        matches!((page, focused), (Some(page), Some(at)) if page.contains(at.x, at.y))
    }

    fn back_to_list<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let top = match self.route {
            Route::Todos { .. } => Route::Todos { id: None, create: false },
            Route::Task { .. } if self.search.listing() => self.search.place(),
            _ => self.route.section().top(),
        };
        self.go(ui, top);
        ui.focus(self.list);
    }

    /// Goes to the next row that opens something, or the one before. At either end it stays.
    fn step<B: Backend>(&mut self, ui: &mut Ui<B>, forward: bool) {
        let Some(route) = self.next_row(forward).and_then(|at| self.rows[at].clone()) else { return };
        self.go(ui, route);
        ui.focus(self.list);
        ui.update(self.list, |list, cx| {
            if let Some(key) = list.selected_key().map(String::from) {
                list.ensure_visible(cx, &key);
            }
        });
    }

    /// The next row that opens something, or the one before.
    fn next_row(&self, forward: bool) -> Option<usize> {
        let place = Some(self.open_place());
        let opens = |at: &usize| self.rows[*at].is_some();
        match self.rows.iter().position(|route| *route == place) {
            Some(at) if forward => (at + 1..self.rows.len()).find(opens),
            Some(at) => (0..at).rfind(opens),
            None => (0..self.rows.len()).find(opens),
        }
    }

    /// What the list's rows are compared with. What a search found opens at one place in a task, and there can be several of
    /// those for a task.
    fn open_place(&self) -> Route {
        if self.search.listing() { self.route.clone() } else { self.route.place() }
    }

    /// Stops listing what a search found. If that's all that was open, the window goes back to where the search began.
    fn leave_search<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.search.stop(ui, &mut self.shared);
        if matches!(self.route, Route::Search(_)) {
            self.places.remove(&Section::Tasks);
            if self.history.previous().is_some_and(|place| !matches!(place, Route::Search(_))) {
                self.back(ui);
            } else {
                self.go(ui, Route::Tasks);
            }
        }
    }

    /// Gives an event to the section it's for. Whether one wanted it.
    fn route_event<B: Backend>(&mut self, ui: &mut Ui<B>, event: Event) -> bool {
        // The conversation has the keyboard's find. Outside it, only Tasks keeps its filter.
        let finding = matches!(event, Event::UnhandledKey { key: Key::Character('f' | 'F'), mods } if mods.shortcut());
        let listed_first = finding && self.route.section() == Section::Tasks && !self.task.has_keyboard(ui);
        let shared = &mut self.shared;
        self.search.handle(ui, shared, event)
            || (listed_first && self.tasks.handle(ui, shared, event))
            || self.task.handle(ui, shared, event)
            || self.inbox.handle(ui, shared, event)
            || self.todos.handle(ui, shared, event)
            || self.new_task.handle(ui, shared, event)
            || self.tasks.handle(ui, shared, event)
            || self.webb.handle(ui, shared, event)
            || self.files.handle(ui, shared, event)
            || self.settings.handle(ui, shared, event)
            || self.board.handle(ui, shared, event)
    }

    /// Goes where a section asked to, now that it has finished, and shows what's changed.
    fn settle<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.settle_places(ui);
        self.settle_webb(ui);
        if core::mem::take(&mut self.shared.layout_stale) {
            self.lay_out(ui);
            self.tasks.laid_out(ui);
        }
        if core::mem::take(&mut self.shared.leaving_filter) {
            match self.list_showing {
                true => ui.focus(self.list),
                false => self.task.take_keyboard(ui),
            }
        }
        if self.shared.list_stale {
            self.show_list(ui);
        }
        self.shared.store.schedule(ui.backend().now());
    }

    fn settle_places<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if core::mem::take(&mut self.shared.leave_search) {
            self.leave_search(ui);
        }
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
    }

    /// Webb's session may have turned out to be the task on show, and its chat may have come to the front or left it.
    fn settle_webb<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if let Some(chat) = self.webb.redirect(&self.route) {
            self.places.remove(&Section::Tasks);
            self.history.replace(chat.clone());
            self.show_route(ui, chat);
        }
        let chat = self.webb.task_of(&Route::Webb(None)).filter(|_| matches!(self.route, Route::Webb(_)));
        let reading = chat.filter(|chat| self.shared.focused && self.task.ready_id() == Some(chat)).map(str::to_string);
        self.webb.reading(ui, &mut self.shared, reading.as_deref());
        let count = self.webb.unread_count();
        if count != self.shared.webb_unread {
            self.shared.webb_unread = count;
            self.shared.list_stale = true;
        }
    }

    /// How many of Webb's replies haven't been read.
    pub fn webb_unread(&self) -> usize {
        self.webb.unread_count()
    }

    /// What the server said, shown at once.
    pub fn news<B: Backend>(&mut self, ui: &mut Ui<B>, news: News) {
        self.hear(ui, news);
        self.shared.list_stale |= core::mem::take(&mut self.shared.live_stale);
        self.settle(ui);
    }

    /// Takes in what the server said, and leaves showing it in the list to `heard`, so that what arrives together is
    /// shown together.
    pub fn hear<B: Backend>(&mut self, ui: &mut Ui<B>, news: News) {
        let news = with_reason(ui, news);
        let relist = matches!(
            news,
            News::Lists { .. } | News::Answer(Answer::Session(_) | Answer::Children { .. } | Answer::Permissions(_)) | News::ApiFailed { call: Api::Permissions, .. }
        );
        self.shared.live_stale |= matches!(news, News::Session(_));
        self.absorb(ui, &news);
        if let News::Image { blob, picture } = &news {
            self.inbox.picture_arrived(ui, blob, picture);
            self.files.picture_arrived(ui, blob, picture);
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
            | News::Command(_)) => self.task.take_news(ui, &mut self.shared, news),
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
                self.search.news(shared, &news);
                self.board.news(ui, shared, &news);
                self.presence.news(&news, ui.backend().now());
            }
        }
        self.shared.list_stale |= relist;
        self.settle_places(ui);
    }

    /// That's all that has arrived for now. The first change from the live stream after a quiet spell shows at once, and
    /// those after it wait for the next turn.
    pub fn heard<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.live_due(ui.backend().now());
        self.settle(ui);
    }

    fn live_due(&mut self, now: u64) {
        if self.shared.live_stale && now >= self.live_at {
            self.shared.live_stale = false;
            self.shared.list_stale = true;
        }
    }

    /// Keeps what the server has said, before the sections hear of it.
    fn absorb<B: Backend>(&mut self, ui: &mut Ui<B>, news: &News) {
        let open = self.task.open_id().map(str::to_string);
        let shared = &mut self.shared;
        shared.webb_display.hear(news, &mut shared.requests, &mut shared.store);
        match news {
            News::Stale | News::Changed => shared.refresh(),
            News::Lists { sessions, inbox, permissions, machines } => {
                shared.take_list(sessions.clone(), open.as_deref());
                shared.inbox = inbox.clone();
                shared.permissions = permissions.clone();
                shared.machines = machines.clone();
                shared.say_plain(ui, "");
                self.strip.clear(ui);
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
                shared.list_not_taken();
                shared.list_stale = true;
                self.strip.show(ui, m::strip_failed(), why, shared.listed.is_some());
            }
            News::Offline(why) => {
                shared.list_not_taken();
                shared.list_stale = true;
                self.strip.show(ui, m::strip_offline(), why, shared.listed.is_some());
            }
            News::Refused(why) => {
                shared.list_not_taken();
                shared.list_stale = true;
                self.strip.show(ui, m::refused(), why, shared.listed.is_some());
            }
            News::SignedOut => self.strip.show(ui, m::signed_out(), "", shared.listed.is_some()),
            News::FilesListed { folder, entries } => {
                self.files_window.listed(folder.clone(), entries.clone());
                self.files.listed(folder, entries);
            }
            News::Attached(crate::Attached { owner, path, .. }) | News::AttachFailed { owner, path, .. } => {
                shared.attaching.retain(|(for_draft, file)| !(for_draft == owner && file == path));
            }
            _ => {}
        }
    }

    /// When the window next has something to do by itself, on the backend's clock: for `Ui::wait`.
    pub fn wake_at(&self) -> u64 {
        let live = self.shared.live_stale.then_some(self.live_at);
        [live, self.tasks.wake_at(), self.task.wake_at(), self.new_task.wake_at(), self.inbox.wake_at(), self.todos.wake_at(), self.webb.wake_at(), self.files.wake_at(), self.settings.wake_at(), self.search.wake_at(), self.presence.wake_at(), self.shared.store.wake_at()]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or(u64::MAX)
    }

    fn tick<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let now = ui.backend().now();
        self.live_due(now);
        let shared = &mut self.shared;
        self.tasks.tick(ui, shared, now);
        self.task.tick(ui, shared, now);
        self.new_task.tick(shared, now);
        self.inbox.tick(ui, shared, now);
        self.todos.tick(shared, now);
        self.webb.tick(ui, shared, now);
        self.files.tick(ui, shared, now);
        self.settings.tick(ui, shared, now);
        self.search.tick(ui, shared, now);
        shared.store.tick(now);
        if self.presence.due(now) {
            let front = self.shared.focused;
            let items = if front { self.shown_items(ui) } else { Vec::new() };
            let idle = (now.saturating_sub(ui.last_input()) / 1_000_000_000).min(u32::MAX as u64) as u32;
            self.presence.report(&mut self.shared, now, front, items, idle);
        }
    }

    /// What in the Inbox the user has in front of them, as the server knows it: see `presence`.
    fn shown_items<B: Backend>(&self, ui: &mut Ui<B>) -> Vec<String> {
        let mut keys = Vec::new();
        if self.route.section() == Section::Inbox && self.list_showing {
            let rows = ui.get(self.list).map_or(Vec::new(), |list| list.visible_keys().into_iter().map(String::from).collect());
            for row in rows {
                match row.split_once(':') {
                    Some(("i", id)) => keys.push(format!("inbox:{id}")),
                    Some(("p", id)) => keys.push(format!("perm:{id}")),
                    _ => {}
                }
            }
        }
        if self.detail_showing {
            match self.page_of(&self.route) {
                PAGE_INBOX => keys.extend(self.inbox.shown_key()),
                PAGE_TASK => keys.extend(self.task.shown_keys(ui)),
                _ => {}
            }
        }
        presence::tidied(keys.into_iter())
    }

    /// Opens a section at its place. A section already showing stays as it is.
    fn open_section<B: Backend>(&mut self, ui: &mut Ui<B>, section: Section) {
        // To-dos are a place within the Inbox, and it's a way back from them, as Tasks is from what a search found.
        let here = self.route.section() == section;
        if here && section == Section::Tasks && self.search.listing() {
            return self.leave_search_for_list(ui);
        }
        if here && !matches!(self.route, Route::Todos { .. }) {
            return;
        }
        let place = if here { section.top() } else { self.places.get(&section).cloned().unwrap_or_else(|| section.top()) };
        let route = if section == Section::Inbox { self.inbox.entry(ui, &self.shared, place) } else { place };
        self.go(ui, route);
    }

    fn leave_search_for_list<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.search.stop(ui, &mut self.shared);
        if matches!(self.route, Route::Search(_)) {
            self.go(ui, Route::Tasks);
        }
    }

    /// Goes to a place, which then belongs to Back and Forward. What's being searched for is one place however it changes.
    pub fn go<B: Backend>(&mut self, ui: &mut Ui<B>, route: Route) {
        let route = self.webbs_if_so(route);
        if matches!((&self.route, &route), (Route::Search(_), Route::Search(_))) {
            self.history.replace(route.clone());
        } else {
            self.history.visit(route.clone());
        }
        self.show_route(ui, route);
    }

    /// The Webb tab if this place is Webb's own session.
    fn webbs_if_so(&mut self, route: Route) -> Route {
        match self.webb.redirect(&route) {
            Some(chat) => {
                if self.places.get(&Section::Tasks) == Some(&route) {
                    self.places.remove(&Section::Tasks);
                }
                chat
            }
            None => route,
        }
    }

    fn back<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if let Some(route) = self.history.back() {
            let route = self.webbs_if_so(route);
            self.show_route(ui, route);
        }
    }

    fn forward<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if let Some(route) = self.history.forward() {
            let route = self.webbs_if_so(route);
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
        self.search.arrive(ui, &mut self.shared, &route);
        self.inbox.set_place(ui, section == Section::Inbox, matches!(route, Route::Todos { .. }));
        self.todos.set_showing(ui, matches!(route, Route::Todos { .. }));
        if !matches!(route, Route::NewTask) {
            self.new_task.hide(ui);
        }
        self.webb.show(ui, &mut self.shared, &route);
        self.board.show(ui, &mut self.shared, &route);
        // Going to something under Webb shows it.
        if matches!(section, Section::Notes | Section::Scouts) && self.sidebar.folded() {
            self.sidebar.set_folded(&mut self.shared.store, false);
        }
        if section != Section::Settings {
            self.settings.hide(ui);
        }
        self.files.set_showing(ui, &mut self.shared, section == Section::Files);
        // First, as a control can only take focus once its page is showing.
        let page = self.page_of(&route);
        ui.update(self.pages, |pages, _| pages.show(page));
        self.tasks.stop_finding();
        self.lay_out(ui);
        // First, as closing a task forgets the pictures waiting, and what's opening may ask for some.
        self.drop_unused_task(ui);
        let shared = &mut self.shared;
        self.task.set_showing(ui, shared, page == PAGE_TASK);
        match &route {
            Route::Task { id, item } => {
                self.task.open(ui, shared, id, item.as_deref());
                self.tasks.reveal(shared, id);
            }
            Route::Permission(id) => self.inbox.show_permission(ui, shared, id),
            Route::Inbox(Some(id)) => self.inbox.show_item(ui, shared, id),
            Route::Inbox(None) => self.inbox.leave(ui),
            Route::Todos { .. } => self.todos.show(ui, shared, &route),
            Route::NewTask => self.new_task.show(ui, shared),
            Route::Webb(item) => {
                if let Some(chat) = self.webb.task_of(&route).map(str::to_string) {
                    self.task.open_webb(ui, shared, &chat, item.as_deref());
                }
            }
            Route::Scouts(_) => {
                if let Some(task) = self.webb.task_of(&route).map(str::to_string) {
                    self.task.open(ui, shared, &task, None);
                }
            }
            Route::Notes(_) => {}
            Route::Files(_) => self.files.show(ui, shared, &route),
            Route::Settings(_) | Route::Machines | Route::AddMachine(_) | Route::Phone | Route::Connect | Route::WebbDisplay => {
                self.settings.show(ui, shared, &route);
            }
            Route::Tasks | Route::Search(_) | Route::Board(_) => {}
        }
        self.show_list(ui);
        self.presence.touch(ui.backend().now());
        if leaving != section {
            let offset = self.list_offsets.get(&section).copied().unwrap_or(0);
            ui.update(self.list_scroll, |scroll, cx| scroll.scroll_to_when_placed(cx, offset));
        }
        self.shared.store.schedule(ui.backend().now());
    }

    /// Shares the window between the panes, for its width and what's on show. Webb's page has no list; in a narrow window,
    /// the list and what's open in it take turns.
    fn lay_out<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let section = self.route.section();
        let stacked = self.width < STACK_BELOW;
        // A section's top has nothing in particular open.
        let open = self.page_of(&self.route) != PAGE_BLANK && self.route != section.top();
        let over = stacked && open && self.tasks.finding();
        let single = section == Section::Webb;
        let list_shown = !single && (!stacked || !open || over);
        let detail_shown = single || !stacked || (open && !over);
        self.list_showing = list_shown;
        self.detail_showing = detail_shown;
        self.inbox.set_list_shown(ui, list_shown);
        self.tasks.set_showing(ui, section == Section::Tasks && !self.search.listing());
        ui.set_visible(self.list_pane, list_shown);
        ui.set_visible(self.detail_pane, detail_shown);
        self.back_showing = stacked && open && !over && !single;
        self.show_commands(ui, open, over, single);
    }

    /// A window with little room gives the list less, whatever the user gave it in a larger one.
    fn place_list<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let width = if self.width < COMPACT_BELOW { self.list_width.min(LIST_COMPACT) } else { self.list_width };
        ui.update(self.list_split, |split, _| split.set_position(width));
    }

    /// The page that shows a place. One that has gone shows nothing.
    fn page_of(&self, route: &Route) -> usize {
        match route {
            Route::Task { .. } => PAGE_TASK,
            Route::Permission(_) | Route::Inbox(Some(_)) => PAGE_INBOX,
            Route::Todos { id: Some(_), .. } => PAGE_TODOS,
            Route::Board(Some(_)) => PAGE_BOARD,
            Route::NewTask => PAGE_NEW,
            Route::Webb(_) | Route::Scouts(_) if self.webb.task_of(route).is_some() => PAGE_TASK,
            Route::Webb(_) | Route::Notes(_) | Route::Scouts(_) => PAGE_WEBB,
            Route::Files(Some(_)) => PAGE_FILES,
            Route::Settings(_) | Route::Machines | Route::AddMachine(_) | Route::Phone | Route::Connect | Route::WebbDisplay => PAGE_SETTINGS,
            _ => PAGE_BLANK,
        }
    }

    /// Closes the open task once no section's place is its page. A hidden one stays open, so it comes back as it was.
    fn drop_unused_task<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let Some(open) = self.task.open_id() else { return };
        let used = self.places.values().any(|place| match place {
            Route::Task { id, .. } => id == open,
            place => self.webb.task_of(place) == Some(open),
        });
        if !used {
            self.task.leave(ui, &mut self.shared);
        }
    }

    /// Redraws the list beside the page, the sidebar and the window's title.
    fn show_list<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.shared.list_stale = false;
        self.shared.live_stale = false;
        self.live_at = ui.backend().now().saturating_add(LIVE_EVERY);
        let count = badge_count(&self.shared.inbox, &self.shared.permissions);
        self.sidebar.show(ui, self.route.section(), count, self.shared.webb_unread);
        self.show_title(ui);
        let shared = &mut self.shared;
        let selected = match &self.route {
            Route::Task { id, .. } => Some(id.as_str()),
            _ => None,
        };
        let rows = match self.route.section() {
            Section::Tasks if self.search.listing() => self.search.rows(ui, shared),
            Section::Tasks => self.tasks.rows(ui, shared, selected),
            Section::Inbox if matches!(self.route, Route::Todos { .. }) => self.todos.rows(ui),
            Section::Inbox => self.inbox.rows(ui, shared),
            Section::Webb | Section::Notes | Section::Scouts => self.webb.rows(ui, shared, &self.route),
            Section::Files => self.files.rows(ui, shared),
            Section::Settings => self.settings.rows(ui, shared, &self.route),
            Section::Board => self.board.rows(ui, shared),
        };
        let open = self.open_place();
        self.rows = list::show_rows(ui, self.list, rows, &open);
        if self.route.section() == Section::Tasks && !self.search.listing() {
            self.tasks.rows_shown(ui, &self.shared);
        }
        self.commands.set_ends(ui, self.next_row(false).is_some(), self.next_row(true).is_some());
        self.presence.touch(ui.backend().now());
    }

    /// The open task's name goes in the title.
    fn show_title<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let task = match &self.route {
            Route::Task { id, .. } => self.shared.session(id).map(Session::label),
            Route::Webb(_) => Some(ui.intl().format(&m::sidebar_webb())),
            Route::Notes(Some(path)) => Some(path.clone()),
            Route::Files(Some(_)) => self.files.title_words(),
            Route::Scouts(Some(_)) => self.webb.task_of(&self.route).and_then(|id| self.task.open_id().filter(|open| *open == id)).and_then(|id| self.shared.session(id)).map(Session::label),
            _ => None,
        };
        let title = match task {
            Some(task) => ui.intl().format(&m::window_title_task(task.as_str())),
            None => ui.intl().format(&m::title()),
        };
        if title != self.title {
            let _ = ui.set_title(&title);
            self.title = title;
        }
    }
}
