//! The window: the groups pane, the post list, the reading pane, and what is said about
//! them (1.3).
//!
//! Nothing here holds a socket or a clock of its own. An event becomes a call on
//! [`model`], and an answer becomes rows and sections. What the network is asked for is
//! collected by [`App::take_jobs`] for the program to carry, and comes back through
//! [`App::news`]; the words all come from `locale/en.mf2`.

use crate::{
    api, external, icons, m,
    model::{self, Model, Target, View},
    net::Job,
    read,
    reddit::{self, Link},
    request::{Answer, CommentSort, Failure, Reply, Request, SearchSort, Sort, Top, Vote},
    rows, store, thread_doc,
};
use alloc::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    format,
    string::{String, ToString},
    sync::Arc,
    vec,
    vec::Vec,
};
use oscar_intl::Intl;
use oscar_text::{Align, Family, Style, TextSystem, Truncate, clean};
use oscar_ui::{
    AnyId, Backend, Event, Id, Key, Mods, Relation, Theme, Ui,
    widgets::{
        Activated, Align as Flow, Block, Button, Column, Document, DocumentPlace, Frame, Icon,
        Label, List as Pane, MenuBar, MenuEntry, MenuItem, Row, Scroll, Section, Select, Separator,
        Split, TextArea, ToolButton, open_context_menu,
    },
};

pub mod compact;
pub mod find;
pub mod go_to;
pub mod keys;
pub mod menus;
pub mod page;
pub mod picture;
pub mod reply;
pub mod server;

use keys::Menu;

/// As 1.3 draws it.
pub const WIDTH: u32 = 960;
pub const HEIGHT: u32 = 680;
/// The smallest the user can make it.
pub const MIN_WIDTH: u32 = 640;
pub const MIN_HEIGHT: u32 = 420;

/// The listing sorts, in the order their numbers say them (1.5): `Sort`'s own order, so
/// that a number means the same sort in every group.
const LIST_SORTS: [Sort; 5] = [Sort::Hot, Sort::New, Sort::Top, Sort::Rising, Sort::Best];
/// And over what period Top counts, in `Top`'s own order (1.5).
const TOP_RANGES: [Top; 6] = [
    Top::Hour,
    Top::Day,
    Top::Week,
    Top::Month,
    Top::Year,
    Top::All,
];

/// How far the groups pane's bar can be dragged either way (1.3). What it starts at is
/// the settings' business (2.6).
const GROUPS_LEAST: u32 = 120;
const GROUPS_MOST: u32 = 320;
/// The row above the list, the status line, and the room between them: what the window
/// spends before the list and the reading pane divide the rest (1.3). The bar is where a
/// person corrects the estimate.
const CHROME: u32 = 90;
/// How long a chosen row waits before its thread is asked for. Choosing is enough now —
/// the arrows load what they land on — but a person holding a key down walks over ten
/// rows in that time, and only the last one is the post they meant to read.
/// The window's own loop wakes about every 50 ms, so this is counted in those waking
/// rather than in a clock the window doesn't have: about a quarter of a second.
const READING_AFTER: u8 = 5;
/// The reading pane is at most 68 em wide (1.6), one em being the size text is set in.
const EM_WIDTH: u32 = 68;
/// The least the reading pane's bar leaves itself.
const READING_LEAST: u32 = 120;
/// What a row's own marks and its trailing age take off a title (1.5). `List` uses the
/// same room when it cuts one; asking it the same question is what says whether a
/// tooltip would add anything.
const ROW_INSET: u32 = 34;
/// A title is shown over two lines (1.5). More than that means it was cut.
const TITLE_LINES: usize = 2;
/// Space goes a page less two lines down (1.6). A line is what text is set at plus the
/// room the toolkit leaves between them.
const LINES_KEPT: u32 = 2;
/// The comment sorts the heading's link offers, in the order 1.6 names them.
const SORTS: [CommentSort; 6] = [
    CommentSort::Best,
    CommentSort::Top,
    CommentSort::New,
    CommentSort::Old,
    CommentSort::Controversial,
    CommentSort::QandA,
];
/// A search sort said in the language being used (1.10).
fn search_words(intl: &Intl, by: SearchSort) -> String {
    intl.format(&match by {
        SearchSort::Relevance => m::search_relevance(),
        SearchSort::Hot => m::sort_hot(),
        SearchSort::New => m::sort_new(),
        SearchSort::Top => m::sort_top(),
        SearchSort::Comments => m::search_most_comments(),
    })
}

/// What the search row's sort offers (1.10), in the order it says them.
const SEARCH_SORTS: [SearchSort; 5] = [
    SearchSort::Relevance,
    SearchSort::Hot,
    SearchSort::New,
    SearchSort::Top,
    SearchSort::Comments,
];

/// The command number the first item of the sort menu carries; the rest follow the order
/// 1.6 names them in. A window's own menu, and the test of one, ask by these.
pub const SORT_FIRST: u32 = 0x2000;
/// The list's sort, opened from the thumb bar on a small window (1.13). Numbered by the
/// sort itself rather than by position, because the list of sorts a group offers depends
/// on the group, and a menu that is open shouldn't change what its lines mean.
pub const LIST_SORT_FIRST: u32 = 0x5000;
/// And over what period Top counts, from the same menu (1.5).
pub const TOP_FIRST: u32 = 0x5100;

/// The window's state and its controls.
pub struct App {
    /// What is shown and what is remembered: the groups, the list, the thread, the read
    /// marks (2.3).
    model: Model,
    /// Threads read this session, by post, so that coming back is from memory and not
    /// from the network (1.6).
    memory: BTreeMap<String, model::Thread>,
    /// Where each thread was left, so that coming back returns to it (1.6).
    places: BTreeMap<String, DocumentPlace>,
    /// The comments in the order the reading pane shows them, which is what `J` and `K`
    /// move along (1.6).
    visible: Vec<String>,
    /// Seconds since 1970, when the machine was told (2.5). Without it no row says an age.
    now: Option<i64>,
    /// What has been asked of the network and not heard about: what it was, and the
    /// number it was given. An answer is recognised by that number and nothing else (2.4).
    asking: BTreeMap<u64, Request>,
    /// The groups pane has nothing of its own to say it failed, so this is said here.
    groups_error: Option<Failure>,
    /// The last thing that went wrong anywhere. The status line holds it until an action
    /// succeeds (1.11).
    error: Option<Failure>,
    /// Something the window has to say that isn't an error and isn't a count (1.6).
    notice: Option<String>,
    /// When that was, so that a `retry_after` can be waited out (1.11). Only known when
    /// the machine was told the time (2.5).
    failed_at: Option<i64>,
    /// What the network hasn't been told yet. The program takes these when it can.
    out: VecDeque<Job>,
    /// The next number to hand out. The thread numbers a job that arrives without one,
    /// so the window's own start where that can't reach.
    next_id: u64,
    /// The groups pane's rows, so that a row number is a target again.
    targets: Vec<Option<Target>>,
    /// The sorts the row offers now, so that it isn't rebuilt on every answer.
    shown_sort: Option<Vec<String>>,
    /// Whether the first group has been opened. It is opened once, from the first answer
    /// that says whether there is an account (1.4).
    opened: bool,
    /// A thread whose place the reading pane hasn't been given yet. Setting sections and
    /// scrolling them are two frames apart.
    to_restore: Option<String>,
    /// The pictures decoded this session, which the picture window shares (2.7).
    cache: picture::Cache,
    /// The picture window, while it's open. The program holds its window; this is what it
    /// shows and which picture that is (1.7).
    shown: Option<picture::Window>,
    /// A picture window the last event asked for, and that hasn't been opened.
    want_picture: Option<usize>,
    /// The dialog showing an address Rag can't show (1.7).
    link: Option<external::Link>,
    /// The search row above the list, while it's open (1.10). Escape closes it first of
    /// all, before zoom and before anything else (1.9).
    searching: bool,
    /// What the search row is set to: which group it is limited to, and how it's sorted.
    scope: Option<String>,
    by: SearchSort,
    /// The list the search row is over the top of, put away so closing the search can
    /// bring it back at the same place (1.10).
    held: Option<model::List>,
    /// The Find in Thread row, while it's open (1.9).
    finding: bool,
    /// What the words in that field matched, in the order the page reads them, and which
    /// one is being shown. `found_words` are the words they were matched against, so the
    /// walking isn't started again by the next Enter.
    hits: Vec<find::Found>,
    hit: Option<usize>,
    found_words: String,
    /// The Go to Group dialog, while it's open (1.9).
    go_to: Option<go_to::GoTo>,
    /// The Server dialog, while it's open (1.11).
    server: Option<server::Server>,
    /// Whether read posts are hidden. It is the window's rather than a list's, because
    /// every list a person opens while it's on is hidden the same way (1.9, 2.6).
    hide_read: bool,
    /// How each group was being read when it was last left (2.6). What's opened again is
    /// read that way rather than the way it starts by itself.
    remembered: BTreeMap<String, (Sort, Top)>,
    /// The Keys window, while it's open (1.9). The program is told to open it and the
    /// driver opens it, because it's a window of its own.
    want_keys: bool,
    keys_window: Option<keys::Window>,
    /// A reply window the program is to open, and what was selected when it was asked
    /// for. Taken, so it's opened once (1.8).
    want_reply: Option<(reply::Parent, String)>,
    /// The reply windows that are open, by what each answers: several at once, one per
    /// parent (1.8).
    replies: BTreeMap<String, reply::Window>,
    /// What was written and never sent (1.8, 2.6). What a composer holds when it's
    /// closed with anything in it, and what it opens with again.
    drafts: store::Drafts,
    /// Where the window asks. The launcher says it, these files do, or the person does
    /// through the Server dialog (1.11).
    address: Option<String>,
    /// The address Connect is waiting about, and the one to go back to if it doesn't
    /// answer (1.11).
    waiting_about: Option<(String, Option<String>)>,
    /// An address the program is to use for what it asks next. Taken, so it's said once.
    next_address: Option<Option<String>>,
    /// The reading pane has the whole window (1.9). `Z` puts it there and Escape takes
    /// it back; nothing else about the window changes.
    zoom: bool,
    /// Where the window has been, for Alt-Left and Alt-Right to go back through (1.9).
    history: History,
    /// Applying a place from the history rather than a person choosing a new one, so that
    /// going back isn't itself a place (1.9).
    revisiting: bool,
    /// What the menus were built with, which is the only thing that changes what a line
    /// is called (1.4, 1.9). Said only when it changes, so that a menu a person is
    /// looking at isn't rebuilt and closed under them.
    menu_labels: menus::Labels,
    /// The accounts the File menu's Account line was last given, and which was marked.
    menu_accounts: (Vec<String>, Option<usize>),
    /// The toolbar's buttons, so that a press is known to be one of the window's own
    /// commands and so that the same state can say which of them may be used (1.3).
    tools: Vec<Tool>,
    /// What's chosen in the list and not yet open, and how many quiet frames it has
    /// been chosen for (1.5). Nothing else holds this: it is the step between a row
    /// being landed on and its thread being asked for.
    preview: Option<(String, u8)>,
    ids: Ids,
    /// The small layout's parts, and `None` for the desktop window's layout (1.13).
    small: Option<Small>,
    /// The pages the person has walked through, and where each was left scrolled (1.13).
    /// Kept either way: a window that becomes a desktop one and then a small one again
    /// comes back to the page it was on.
    stack: page::Stack,
    /// What the window was last given, which is the only thing that decides the layout
    /// (1.13).
    given: (u32, u32),
    /// The whole of whichever layout is built, so that crossing the line takes it away
    /// rather than leaving a second window's controls in the tree.
    layout: Option<AnyId>,
    pub closed: bool,
}

struct Ids {
    /// The menu bar, which the small layout has none of: its top bar's button opens the
    /// same lines (1.13).
    menu: Option<Id<MenuBar>>,
    panes: Option<Id<Split>>,
    parts: Option<Id<Split>>,
    groups: Id<Pane>,
    groups_frame: Id<Frame>,
    list_frame: Id<Frame>,
    posts: Id<Pane>,
    reading: Id<Document>,
    reading_scroll: Id<Scroll>,
    sorts: Id<Row>,
    sort: Id<Select>,
    top: Id<Select>,
    status: Id<Label>,
    search: Id<Row>,
    search_field: Id<TextArea>,
    search_scope: Id<Select>,
    search_sort: Id<Select>,
    search_close: Id<Button>,
    find: Id<Row>,
    find_field: Id<TextArea>,
}

/// One button of the toolbar, and the command it is (1.3).
#[derive(Clone, Copy)]
struct Tool {
    id: Id<ToolButton>,
    command: keys::Command,
}

/// The small layout's own parts (1.13): the two bars, the line that says what went wrong,
/// and the containers the pages switch between. The lists and the document are still
/// `App::ids`' — the same panes the desktop window has, given the whole window one at a
/// time — so nothing that fills them is said twice.
struct Small {
    /// The top bar's Back, which is on every page but Groups (1.13).
    back: Id<ToolButton>,
    /// The page's own name, cut with an ellipsis (1.13).
    title: Id<Label>,
    /// The commands this page carries, under the names of the menus they come from.
    menu: Id<ToolButton>,
    /// Where the status line's words go when there is no status line (1.13).
    line: Id<Row>,
    words: Id<Label>,
    retry: Id<Button>,
    /// The bottom bar, and its four targets (1.13).
    bar: Id<Row>,
    aims: Vec<Thumb>,
    /// The three reading pages' containers, shallowest first, so that showing a page is
    /// a matter of which of these is visible.
    pages: Vec<(page::Page, AnyId)>,
    /// Go to Group, as a page of this window rather than a second one (1.13).
    go_to: GoToPage,
    /// Server, the same (1.13).
    server: ServerPage,
    /// The address of a picture Rag can't show, the same (1.13).
    link: LinkPage,
}

/// A page that asks for something and then goes away: the field, and the button that says
/// what was typed (1.13). Nothing opens as a second window on a phone, so the forms the
/// desktop opens as dialogs are pages here, with Back like any other page.
struct GoToPage {
    form: go_to::Form,
    go: Id<Button>,
}

/// Server (1.11), as a page (1.13). Connect is what says the address; the page stays until
/// something answers there, and says why if nothing does.
struct ServerPage {
    form: server::Form,
    connect: Id<Button>,
}

/// The address of a picture (1.7), as a page (1.13). It says the address and nothing else;
/// Copy is what takes it away, and Back is what leaves the page.
struct LinkPage {
    form: external::Form,
    copy: Id<Button>,
}

/// One target of the thumb bar, and what it asks for (1.13).
#[derive(Clone, Copy)]
struct Thumb {
    id: Id<ToolButton>,
    aim: compact::Aim,
}

/// The toolbar, in the order the drawing has it, with what it is drawn as and whether a
/// separator is drawn before it (1.3): Get new and New post, then the answers and the
/// votes, then on to the next unread. Every one of them is a line in a menu already
/// (1.9); this is another way to the same command, not a second command.
const TOOLBAR: &[(keys::Command, Icon, bool)] = &[
    (keys::Command::GetNew, icons::GET_NEW, false),
    (keys::Command::NewPost, icons::NEW_POST, false),
    (keys::Command::Reply, icons::REPLY, true),
    (keys::Command::Upvote, icons::UPVOTE, false),
    (keys::Command::Downvote, icons::DOWNVOTE, false),
    (keys::Command::NextUnread, icons::NEXT_UNREAD, true),
];

/// One toolbar button. Its name is the menu line's own words, and its tooltip adds the
/// key that does the same thing, so that the picture never has to be guessed at.
fn tool<B: Backend>(
    ui: &mut Ui<B>,
    row: Id<Row>,
    command: keys::Command,
    icon: Icon,
    tools: &mut Vec<Tool>,
) {
    let mut button = ToolButton::new(icon, command.label());
    if let Some(shortcut) = command.key() {
        button = button.shortcut(shortcut.words());
    }
    let id = ui.add(row, button);
    tools.push(Tool { id, command });
}

impl App {
    /// The window, at the size it was given: either the one 1.3 draws, or the one 1.13
    /// draws for a window that small. Nothing asks which device this is; the size is the
    /// whole question, and `resized` says it again if the size changes.
    pub fn build<B: Backend>(ui: &mut Ui<B>, width: u32, height: u32) -> Self {
        let (ids, tools, small, layout) = if page::compact(width, height) {
            let (ids, small, layout) = Self::small_tree(ui);
            (ids, Vec::new(), Some(small), layout)
        } else {
            let (ids, tools, layout) = Self::wide_tree(ui, height);
            (ids, tools, None, layout)
        };
        let mut app = Self::newest(ids, tools, small, layout, (width, height));
        app.refresh(ui);
        app
    }

    /// The window: groups on the left, the sort row and the posts over the reading pane
    /// on the right, and a line at the bottom saying what state they're in (1.3).
    /// `height` is what the window opens at, which is where the list's 220 px come from.
    fn wide_tree<B: Backend>(ui: &mut Ui<B>, height: u32) -> (Ids, Vec<Tool>, AnyId) {
        // The menu bar is above the window and takes no room of the window's own (1.3).
        let shell = ui.add(ui.root(), Column::new());
        ui.set_flex(shell, 1);
        let menu = ui.add(shell, menus::bar());
        // The toolbar (1.3): the same commands as the lines in the menus above it, come
        // at by picture. Nothing here is a command of its own, it is out of the tab
        // order, and a button is usable exactly when its menu line is: the table in
        // keys.rs is what both are built from.
        let tools = ui.add(
            shell,
            Row::new()
                .padding(3)
                .gap(3)
                .align(Flow::Center)
                .rule_bottom(),
        );
        let mut toolbar = Vec::new();
        for (command, icon, apart) in TOOLBAR {
            if *apart {
                ui.add(tools, Separator::new());
            }
            tool(ui, tools, *command, *icon, &mut toolbar);
        }
        let body = ui.add(shell, Column::new().padding(6).gap(6));
        ui.set_flex(body, 1);
        let panes = ui.add(
            body,
            Split::side_by_side(store::GROUPS_WIDTH)
                .limits(GROUPS_LEAST, GROUPS_MOST)
                .label(m::list_groups()),
        );
        ui.set_flex(panes, 1);

        let groups_frame = ui.add(panes, Frame::sunken());
        let groups_scroll = ui.add(groups_frame, Scroll::new());
        let groups = ui.add(groups_scroll, Pane::new().label(m::list_groups()));

        let side = ui.add(panes, Column::new().gap(4));
        // The sort row (1.5). It is shown only where there is a sort to choose, and the
        // range only while Top is what's chosen.
        let sorts = ui.add(side, Row::new().gap(6));
        // The word in front of the choice (1.3). A Select's own label is what a test and
        // a screen reader call it by and is never drawn, so the window says it.
        ui.add(sorts, Label::new(m::sort()));
        let sort = ui.add(
            sorts,
            Select::new(m::sort(), Vec::new()).width_between(90, 180),
        );
        let top = ui.add(
            sorts,
            Select::new(m::top_all(), Vec::new()).width_between(90, 180),
        );
        ui.set_visible(sorts, false);
        // Search (1.10): a row above the post list, shown by `/` and put away by
        // Escape or its own button. It is not a pane — the results replace the list.
        let search = ui.add(side, Row::new().gap(6));
        let search_field = ui.add(
            search,
            TextArea::field()
                .placeholder(m::search_prompt())
                .submit_on_enter(),
        );
        ui.set_flex(search_field, 1);
        let search_scope = ui.add(
            search,
            Select::new(m::search_scope(), Vec::new()).width_between(90, 160),
        );
        let search_sort = ui.add(
            search,
            Select::new(m::search_sort(), Vec::new()).width_between(90, 160),
        );
        let search_close = ui.add(search, Button::new(m::close()));
        ui.set_visible(search, false);
        // The list over the reading pane (1.3). The bar's first place is where the list
        // is the height 1.3 starts it at.
        let parts = ui.add(
            side,
            Split::new(height.saturating_sub(store::LIST_HEIGHT + CHROME))
                .limits(READING_LEAST, u32::MAX),
        );
        ui.set_flex(parts, 1);

        let list_frame = ui.add(parts, Frame::sunken());
        let list_scroll = ui.add(list_frame, Scroll::new());
        let posts = ui.add(
            list_scroll,
            // J and K and the rest belong to the window, not to finding a row by its
            // first letter (1.9).
            Pane::new().label(m::list_posts()).without_type_ahead(),
        );

        // Find in Thread (1.9): a field above the reading pane, shown by Super-F, with
        // Enter for the next match and Shift-Enter for the previous.
        let read_side = ui.add(parts, Column::new().gap(4));
        let find = ui.add(read_side, Row::new());
        let find_field = ui.add(
            find,
            TextArea::field()
                .placeholder(m::find_prompt())
                .submit_on_enter(),
        );
        ui.set_flex(find_field, 1);
        ui.set_visible(find, false);
        let read_frame = ui.add(read_side, Frame::sunken());
        ui.set_flex(read_frame, 1);
        let reading_scroll = ui.add(read_frame, Scroll::new());
        let reading = ui.add(
            reading_scroll,
            Document::new()
                .padding(thread_doc::PADDING)
                .most_width(em_width(ui.theme())),
        );

        let status = ui.add(body, Label::plain("").truncate(Truncate::End));
        ui.focus(groups);

        (
            Ids {
                menu: Some(menu),
                panes: Some(panes),
                parts: Some(parts),
                groups,
                groups_frame,
                list_frame,
                posts,
                reading,
                reading_scroll,
                sorts,
                sort,
                top,
                status,
                search,
                search_field,
                search_scope,
                search_sort,
                search_close,
                find,
                find_field,
            },
            toolbar,
            body.into(),
        )
    }

    /// The same window for a size that small (1.13): one page at a time, the bar that
    /// says where you are at the top, and the thumb's own bar at the bottom.
    ///
    /// The panes are the ones `ids` names everywhere else — the same groups list, the same
    /// post list, the same document — so nothing that fills them is said twice. What is
    /// different is where they are, and that only one of them is showing.
    fn small_tree<B: Backend>(ui: &mut Ui<B>) -> (Ids, Small, AnyId) {
        let theme = *ui.theme();
        let shell = ui.add(ui.root(), Column::new());
        ui.set_flex(shell, 1);
        // The top bar (1.13), in the charcoal the window server fills title bars with: a
        // window that has no title bar of the server's is drawn in that style and not a
        // new one. Back at its start on every page but Groups, the page's own name in the
        // middle, and behind the last the commands this page carries.
        let top = ui.add(
            shell,
            Row::new()
                .padding(2)
                .gap(2)
                .align(Flow::Center)
                .background(theme.title),
        );
        ui.set_min_size(top, 0, page::BAR);
        let back = ui.add(top, ToolButton::new(icons::BACK, m::bar_back()).mirrors());
        // A thumb has something to aim at, at the top of the window as at the bottom (1.13).
        ui.set_min_size(back, page::TARGET, page::TARGET);
        let title = ui.add(
            top,
            Label::plain("")
                .color(theme.paper)
                .center()
                .truncate(Truncate::End),
        );
        ui.set_flex(title, 1);
        let menu = ui.add(top, ToolButton::new(icons::MENU, m::bar_menu()));
        ui.set_min_size(menu, page::TARGET, page::TARGET);
        // What went wrong, where the status line would have said it (1.13), with the one
        // thing to do about it. It is drawn when something has gone wrong and not before.
        let line = ui.add(shell, Row::new().padding(2).gap(6));
        let words = ui.add(line, Label::plain("").truncate(Truncate::End));
        ui.set_flex(words, 1);
        let retry = ui.add(line, Button::new(m::try_again()));
        ui.set_visible(line, false);
        // The three pages, only one of which is showing (1.13). A page that isn't costs
        // nothing to draw: a column lays out and places what it shows and no more.
        let pages = ui.add(shell, Column::new());
        ui.set_flex(pages, 1);
        // The groups. A row here is a thumb's target like any other on this window, so it
        // is given the same height the post list's rows are.
        let groups_frame = ui.add(pages, Frame::sunken());
        ui.set_flex(groups_frame, 1);
        let groups_scroll = ui.add(groups_frame, Scroll::new());
        let groups = ui.add(
            groups_scroll,
            Pane::new().label(m::list_groups()).row_least(page::ROW),
        );
        // The group's posts (1.5). The sort row and the search row are the desktop
        // window's rows, built here because the window's own code addresses them; neither
        // is drawn — on this window `Sort` and `Search` are thumb-bar targets, and what
        // they open is the same choosing these rows would make.
        let posts_page = ui.add(pages, Column::new().gap(4));
        ui.set_flex(posts_page, 1);
        let sorts = ui.add(posts_page, Row::new().gap(6));
        ui.add(sorts, Label::new(m::sort()));
        let sort = ui.add(
            sorts,
            Select::new(m::sort(), Vec::new()).width_between(90, 180),
        );
        let top_range = ui.add(
            sorts,
            Select::new(m::top_all(), Vec::new()).width_between(90, 180),
        );
        ui.set_visible(sorts, false);
        let search = ui.add(posts_page, Row::new().gap(6));
        let search_field = ui.add(
            search,
            TextArea::field()
                .placeholder(m::search_prompt())
                .submit_on_enter(),
        );
        ui.set_flex(search_field, 1);
        let search_scope = ui.add(
            search,
            Select::new(m::search_scope(), Vec::new()).width_between(90, 160),
        );
        let search_sort = ui.add(
            search,
            Select::new(m::search_sort(), Vec::new()).width_between(90, 160),
        );
        let search_close = ui.add(search, Button::new(m::close()));
        ui.set_visible(search, false);
        let list_frame = ui.add(posts_page, Frame::sunken());
        ui.set_flex(list_frame, 1);
        let list_scroll = ui.add(list_frame, Scroll::new());
        let posts = ui.add(
            list_scroll,
            Pane::new()
                .label(m::list_posts())
                .without_type_ahead()
                .row_least(page::ROW),
        );
        // The thread (1.6), with the finding row above it as the desktop window has it.
        // There is no measure to keep the lines to: the page is already the width.
        let read_page = ui.add(pages, Column::new().gap(4));
        ui.set_flex(read_page, 1);
        let find = ui.add(read_page, Row::new());
        let find_field = ui.add(
            find,
            TextArea::field()
                .placeholder(m::find_prompt())
                .submit_on_enter(),
        );
        ui.set_flex(find_field, 1);
        ui.set_visible(find, false);
        let reading_frame = ui.add(read_page, Frame::sunken());
        ui.set_flex(reading_frame, 1);
        let reading_scroll = ui.add(reading_frame, Scroll::new());
        let reading = ui.add(reading_scroll, Document::new().padding(page::PAD));
        // Go to Group (1.9), as a page (1.13): the same asking as the dialog has, in this
        // window — the field, the words for a name that isn't one, and the button that
        // says it, tall enough for a thumb.
        let go_page = ui.add(pages, Column::new().gap(8).padding(page::PAD));
        ui.set_flex(go_page, 1);
        let form = go_to::Form::build(ui, go_page);
        let go = ui.add(go_page, Button::new(m::go_to_go()));
        ui.set_min_size(go, 0, page::TARGET);
        ui.set_visible(go_page, false);
        // Server (1.11), as a page (1.13): the address it has now, and Connect, which is
        // only done when something answers there.
        let server_page = ui.add(pages, Column::new().gap(8).padding(page::PAD));
        ui.set_flex(server_page, 1);
        let asked = server::Form::build(ui, server_page);
        let connect = ui.add(server_page, Button::new(m::server_connect()));
        ui.set_min_size(connect, 0, page::TARGET);
        ui.set_visible(server_page, false);
        // The address of a picture (1.7), as a page (1.13): the whole of it, read-only, and
        // Copy. There is no browser to send it to, which is why saying it is what there is.
        let link_page = ui.add(pages, Column::new().gap(8).padding(page::PAD));
        ui.set_flex(link_page, 1);
        let link_form = external::Form::build(ui, link_page);
        let copy = ui.add(link_page, Button::new(m::copy()));
        ui.set_min_size(copy, 0, page::TARGET);
        ui.set_visible(link_page, false);
        // The status line exists so that the window's own code has the one place it says
        // it is to talk about; on this window what a person reads is the line under the
        // top bar, and `status_line` says it to both.
        let status = ui.add(shell, Label::plain("").truncate(Truncate::End));
        ui.set_visible(status, false);
        // The thumb bar (1.13), which holds what the page showing carries. It is filled
        // by `show_page`, because the four targets of Posts are not the four of Thread.
        let bar = ui.add(
            shell,
            Row::new().padding(2).gap(2).align(Flow::Center).rule_top(),
        );
        ui.set_min_size(bar, 0, page::BAR);
        ui.set_visible(bar, false);
        ui.focus(groups);

        let small = Small {
            back,
            title,
            menu,
            line,
            words,
            retry,
            bar,
            aims: Vec::new(),
            pages: vec![
                (page::Page::Groups, groups_frame.into()),
                (page::Page::Posts, posts_page.into()),
                (page::Page::Thread, read_page.into()),
                (page::Page::GoTo, go_page.into()),
                (page::Page::Server, server_page.into()),
                (page::Page::Link, link_page.into()),
            ],
            go_to: GoToPage { form, go },
            server: ServerPage {
                form: asked,
                connect,
            },
            link: LinkPage {
                form: link_form,
                copy,
            },
        };
        (
            Ids {
                // There is no menu bar here: the top bar's button is the way to the same
                // lines (1.13).
                menu: None,
                panes: None,
                parts: None,
                groups,
                groups_frame,
                list_frame,
                posts,
                reading,
                reading_scroll,
                sorts,
                sort,
                top: top_range,
                status,
                search,
                search_field,
                search_scope,
                search_sort,
                search_close,
                find,
                find_field,
            },
            small,
            shell.into(),
        )
    }

    /// The state, with nothing in it yet and the tree that was just built under it. Every
    /// part of what a person had come to — the model, the places, the drafts — is said
    /// again by `refresh` out of the model, so a window that changes layout keeps them.
    fn newest(
        ids: Ids,
        tools: Vec<Tool>,
        small: Option<Small>,
        layout: AnyId,
        given: (u32, u32),
    ) -> Self {
        Self {
            model: Model::default(),
            memory: BTreeMap::new(),
            places: BTreeMap::new(),
            visible: Vec::new(),
            now: None,
            asking: BTreeMap::new(),
            groups_error: None,
            error: None,
            notice: None,
            failed_at: None,
            out: VecDeque::new(),
            next_id: 1 << 48,
            targets: Vec::new(),
            shown_sort: None,
            opened: false,
            to_restore: None,
            cache: picture::Cache::default(),
            shown: None,
            want_picture: None,
            link: None,
            searching: false,
            scope: None,
            by: SearchSort::Relevance,
            held: None,
            finding: false,
            hits: Vec::new(),
            hit: None,
            found_words: String::new(),
            go_to: None,
            server: None,
            hide_read: false,
            remembered: BTreeMap::new(),
            want_keys: false,
            keys_window: None,
            want_reply: None,
            replies: BTreeMap::new(),
            drafts: store::Drafts::default(),
            address: None,
            waiting_about: None,
            next_address: None,
            zoom: false,
            history: History::default(),
            revisiting: false,
            menu_labels: menus::Labels::default(),
            menu_accounts: (Vec::new(), None),
            tools,
            preview: None,
            ids,
            small,
            stack: page::Stack::new(),
            given,
            layout: Some(layout),
            closed: false,
        }
    }

    /// Crosses the line between the two layouts when the size says it has (1.13). The
    /// model, the places and what's on the way back are untouched; the controls are built
    /// again and said what they show, which is what `refresh` is for.
    fn resized<B: Backend>(&mut self, ui: &mut Ui<B>, width: u32, height: u32) {
        self.given = (width, height);
        let small = page::compact(width, height);
        if small == self.small.is_some() {
            return;
        }
        if let Some(gone) = self.layout.take() {
            ui.remove(gone);
        }
        let (ids, tools, built, layout) = if small {
            let (ids, small, layout) = Self::small_tree(ui);
            (ids, Vec::new(), Some(small), layout)
        } else {
            let (ids, tools, layout) = Self::wide_tree(ui, height);
            (ids, tools, None, layout)
        };
        self.ids = ids;
        self.tools = tools;
        self.small = built;
        self.layout = Some(layout);
        // The new controls have been told nothing yet, so nothing may be taken for known
        // about what they show.
        self.shown = None;
        self.shown_sort = None;
        self.menu_labels = menus::Labels::default();
        self.menu_accounts = (Vec::new(), None);
        self.refresh(ui);
    }

    /// Which page is showing, what its bars say, and which of their targets can be used
    /// (1.13). Said whenever anything else is said again, because a thumb bar's target is
    /// usable exactly when the menu line of the same name is.
    fn show_page<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let Some(own) = self.small.as_ref() else {
            return;
        };
        let at = self.stack.top();
        // The page's own name: the program's on Groups, and the group's on the two pages
        // that are about a group (1.13).
        let named = match at {
            page::Page::Groups => ui.intl().format(&m::bar_groups()),
            // Where to go and where qoi is say what they are for, as the dialogs' titles
            // did (1.13).
            page::Page::GoTo => ui.intl().format(&m::go_to_title()),
            page::Page::Server => ui.intl().format(&m::server_title()),
            page::Page::Link => ui.intl().format(&m::link()),
            _ => self.group_name(ui.intl()),
        };
        let open = self.open_state();
        let labels = self.menu_labels;
        let aims = compact::aims(at);
        let bar = own.bar;
        let (back, title) = (own.back, own.title);
        let own = self.small.as_mut().expect("the window is small");
        for (page, container) in own.pages.iter() {
            ui.set_visible(*container, *page == at);
        }
        ui.set_visible(back, at.backed());
        ui.update(title, |line, _| line.set_plain(&named));
        // The bar is the page's, so it is rebuilt when the page is. Nothing in it is a
        // command of its own: each target is the line a menu would carry, drawn unusable
        // exactly when that line is (1.13).
        for gone in own.aims.drain(..) {
            ui.remove(gone.id);
        }
        for aim in aims {
            let mut button = ToolButton::new(aim.icon(), aim.label(labels));
            if let Some(shortcut) = aim.command().and_then(keys::Command::key) {
                button = button.shortcut(shortcut.words());
            }
            let id = ui.add(bar, button);
            // 44 by 44, so that a thumb has something to aim at (1.13), and sharing the
            // bar's width so that four of them are the bar.
            ui.set_min_size(id, page::TARGET, page::TARGET);
            ui.set_flex(id, 1);
            ui.set_enabled(id, aim.allowed(&open));
            own.aims.push(Thumb { id, aim });
        }
        ui.set_visible(bar, !own.aims.is_empty());
    }

    /// Walks to a page (1.13). Nothing happens on the desktop layout, where the same
    /// things are panes that are all showing at once.
    fn walk_to<B: Backend>(&mut self, ui: &mut Ui<B>, at: page::Page) {
        if self.small.is_none() {
            return;
        }
        self.stack.show(at);
        self.show_page(ui);
    }

    /// Back (1.13): a page that opened over another closes, else a thread goes to its
    /// group's posts, else the posts go to the groups. Groups has nothing under it and no
    /// Back to press.
    fn back_page<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if self.small.is_none() || self.stack.back_to().is_none() {
            return;
        }
        self.show_page(ui);
    }

    /// The top bar's menu (1.13): the lines this page carries, under the names of the
    /// menus they come from. Made when it is pressed rather than kept up to date, so that
    /// what a person reads is what is true as they read it.
    fn small_menu<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let Some(own) = self.small.as_ref() else {
            return;
        };
        let at = self.stack.top();
        let labels = self.menu_labels;
        let open = self.open_state();
        let account = menus::account_line(
            self.model.groups.accounts.clone(),
            self.model.groups.chosen(),
        );
        let entries = compact::entries(at, labels, &open, account);
        let menu = own.menu;
        // Under the button, as a menu opens under the line that opens it.
        let (x, y) = self.where_in(ui, menu.into(), (0, page::BAR as i32));
        ui.update(menu, |_, cx| open_context_menu(cx, entries, x, y, false));
    }

    /// The list's sort, opened from the thumb bar (1.13). The same choosing the desktop
    /// window's sort row is, said as a menu because a phone's page has no room for the
    /// row; what is chosen does exactly what choosing it there does.
    fn sort_choice<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let offered = self.offered(ui.intl());
        let Some(list) = self.model.list.as_ref() else {
            return;
        };
        let current = match &list.view {
            View::Group { sort, t, .. } => (*sort, *t),
            _ => return,
        };
        let mut entries: Vec<MenuEntry> = offered
            .iter()
            .map(|(sort, words)| {
                MenuEntry::Item(
                    MenuItem::new(marked(words), LIST_SORT_FIRST + *sort as u32)
                        .radio()
                        .checked(*sort == current.0),
                )
            })
            .collect();
        // Over what period Top counts, beside it: one place for both of the choices the
        // desktop window's two selects make.
        let past: Vec<MenuEntry> = ranges(ui.intl())
            .into_iter()
            .map(|(t, words)| {
                MenuEntry::Item(
                    MenuItem::new(marked(&words), TOP_FIRST + t as u32)
                        .radio()
                        .checked(t == current.1),
                )
            })
            .collect();
        entries.push(MenuEntry::Item(
            MenuItem::new(m::top_period(), TOP_FIRST).submenu(past),
        ));
        let at = self.ids.posts.into();
        let (x, y) = self.where_in(ui, at, (0, 0));
        let posts = self.ids.posts;
        ui.update(posts, |_, cx| {
            open_context_menu(cx, entries, x, y.saturating_sub(8), false)
        });
    }

    /// What the lines of the table can be used on now (1.9), said the same way to the
    /// menu bar, the toolbar, the thumb bar and the top bar's menu.
    fn open_state(&self) -> menus::Open {
        let target = self.view().and_then(View::target);
        menus::Open {
            thread: self.model.thread.is_some(),
            group: self.model.list.is_some(),
            hide_read: self.model.list.as_ref().is_some_and(|list| list.hide_read),
            zoom: self.zoom,
            signed_in: self.model.groups.signed_in,
            // A `+` group, Front page, All and a person's posts are not things a
            // person joins (1.4, 1.8).
            subscribable: target.as_ref().is_some_and(|target| target.subscribable()),
        }
    }

    /// What a row of the post list that was used does (1.5). Whatever was about to be
    /// opened by landing on it is being opened now, or was a row that isn't a post at all.
    fn row_used<B: Backend>(&mut self, ui: &mut Ui<B>, key: Option<&str>) {
        self.preview = None;
        match key {
            Some("load-more") => {
                let asking = self.model.list.as_mut().and_then(model::List::more);
                self.asking_for(asking);
                self.status_line(ui);
            }
            Some("try-again") => self.retry_list(ui),
            Some(id) => self.open_post(ui, id),
            None => {}
        }
    }

    /// The reading pane, for a program or a test that needs to ask it where something is
    /// (1.6).
    pub fn reading(&self) -> Id<Document> {
        self.ids.reading
    }

    /// The Link dialog, while it's open over the window (1.7). It's the window that opens it
    /// and closes it; this is only for saying what it shows.
    pub fn link(&self) -> Option<&external::Link> {
        self.link.as_ref()
    }

    /// The Go to Group dialog, while it's open (1.9).
    pub fn go_to(&self) -> Option<&go_to::GoTo> {
        self.go_to.as_ref()
    }

    /// The field of the Go to Group page, while that page is the one showing (1.13). On a
    /// desktop window the asking is a dialog and this says nothing; on a phone it is a page
    /// of this window and there is no second window to ask about.
    pub fn go_to_field(&self) -> Option<go_to::Field> {
        if self.stack.top() != page::Page::GoTo {
            return None;
        }
        self.small.as_ref().map(|small| small.go_to.form.field())
    }

    /// The field of the Server page, while that page is the one showing (1.13), said the
    /// same way as Go to Group's.
    pub fn server_field(&self) -> Option<Id<TextArea>> {
        if self.stack.top() != page::Page::Server {
            return None;
        }
        self.small.as_ref().map(|small| small.server.form.field())
    }

    /// The field of the page that says an address Rag can't show, while that page is the
    /// one showing (1.13). What's in it is what Copy copies.
    pub fn link_field(&self) -> Option<Id<TextArea>> {
        if self.stack.top() != page::Page::Link {
            return None;
        }
        self.small.as_ref().map(|small| small.link.form.field())
    }

    /// The Server dialog, while it's open (1.11).
    pub fn server(&self) -> Option<&server::Server> {
        self.server.as_ref()
    }

    /// The dialogs open over this window, by id, for a program or a test that needs to see    /// what one of them looks like from outside — which is how a small window checks that a
    /// dialog it opens stays inside it (1.13). The Reply window isn't here: it's a window of
    /// its own, not a dialog over this one.
    pub fn dialogs(&self) -> Vec<u32> {
        let mut open = Vec::new();
        for id in [
            self.link.as_ref().map(external::Link::id),
            self.go_to.as_ref().map(go_to::GoTo::id),
            self.server.as_ref().map(server::Server::id),
        ]
        .into_iter()
        .flatten()
        {
            open.push(id);
        }
        open
    }

    /// What the Find field has matched, and which of those is being shown (1.9). For a
    /// program or a test that needs to say where the walking has got to.
    pub fn found(&self) -> (usize, Option<usize>) {
        (self.hits.len(), self.hit)
    }

    /// What has been read, as the last run left it (2.6). This is the model's own record,
    /// and the window is told about it once, before anything is asked.
    pub fn load_read(&mut self, said: &str) {
        self.model.read = read::Read::load(said);
    }

    /// What to write down of what has been read (2.6). Says nothing when nothing has
    /// changed since it was last written.
    pub fn save_read(&self) -> Option<String> {
        self.model.read.changed().then(|| self.model.read.save())
    }

    /// That what has been read was written down (2.6). The window doesn't know when that
    /// happens — the program does — and this is what stops it asking again.
    pub fn read_saved(&mut self) {
        self.model.read.saved();
    }

    /// What was being written and never sent, from the file (2.6).
    pub fn load_drafts(&mut self, said: &str) {
        self.drafts = store::Drafts::parse(said.as_bytes());
    }

    /// What to write down of what's being written (2.6). Says nothing when nothing has
    /// changed since it was last written.
    pub fn save_drafts(&self) -> Option<String> {
        self.drafts
            .changed()
            .then(|| String::from_utf8(self.drafts.bytes()).expect("what was written"))
    }

    /// That the drafts were written down (2.6). A composer that closes is what asks for
    /// this, and it's the only time they're written (1.8).
    pub fn drafts_saved(&mut self) {
        self.drafts.saved();
    }

    /// The reply windows that are open, by what they answer (1.8).
    pub fn open_replies(&self) -> Vec<String> {
        self.replies.keys().cloned().collect()
    }

    /// The sort row's two choices: how a group is being read, and over what period. For
    /// a program or a test that needs to use them (1.5).
    pub fn sort_row(&self) -> (Id<Select>, Id<Select>) {
        (self.ids.sort, self.ids.top)
    }

    /// The status line (1.3), so a test can read what the window says there instead of
    /// guessing which label it is from the words it happens to be holding.
    pub fn status_line_id(&self) -> AnyId {
        // On a small window the words a person reads are the line under the top bar;
        // the one below is there so that the window has one place to say them (1.13).
        match &self.small {
            Some(own) => own.words.into(),
            None => self.ids.status.into(),
        }
    }

    /// How wide the groups pane is, as the window it is in has it (1.3).
    pub fn groups_width<B: Backend>(&self, ui: &Ui<B>) -> u32 {
        let Some(panes) = self.ids.panes else {
            return 0;
        };
        ui.get(panes).map_or(0, |split: &Split| split.position())
    }

    /// Whether the Keys window has been asked for. Taken, so it's opened once (1.9).
    pub fn take_keys(&mut self) -> bool {
        core::mem::take(&mut self.want_keys)
    }

    /// The Keys window (1.9): the whole table, in a child window beside this one. One at
    /// a time; asking again brings the same one forward.
    pub fn show_keys<B: Backend>(&mut self, ui: &mut Ui<B>) -> Option<Ui<B>> {
        if self.keys_window.is_some() {
            return None;
        }
        let mut window = ui
            .open_child(
                keys::KEYS_WIDTH,
                keys::KEYS_HEIGHT,
                &m::cmd_keys(),
                Relation::Child,
            )
            .ok()?;
        let shown = keys::Window::build(&mut window);
        self.keys_window = Some(shown);
        if let Some(shown) = self.keys_window.as_ref() {
            shown.refresh(&mut window);
        }
        // Its first frame is what the person should see first, as with any other window.
        let _ = window.frame();
        Some(window)
    }

    /// What a reply answers, and who wrote it (1.8). The current comment if there is
    /// one, and the post when nothing is current.
    fn answering(&self) -> Option<reply::Parent> {
        let thread = self.model.thread.as_ref()?;
        let (id, author) = match self.current() {
            Some(at) => (
                at.to_string(),
                thread
                    .comment(at)
                    .map(|node| node.author.clone())
                    .unwrap_or_default(),
            ),
            None => (thread.post.id.clone(), thread.post.author.clone()),
        };
        Some(reply::Parent { id, author })
    }

    /// Reply (1.8). Writing needs an account; without one the line is disabled and this
    /// is never reached, but the key isn't, so it says nothing rather than half a thing.
    fn open_reply(&mut self) {
        if !self.model.groups.signed_in {
            return;
        }
        let Some(here) = self.answering() else {
            return;
        };
        // One window per parent: asking again for one that's open brings nothing new.
        if self.replies.contains_key(&here.id) {
            return;
        }
        self.want_reply = Some((here, String::new()));
    }

    /// A reply window to open, and what was selected when it was asked for. Taken, so
    /// it's opened once (1.8).
    pub fn take_reply(&mut self) -> Option<(reply::Parent, String)> {
        self.want_reply.take()
    }

    /// The reply window (1.8): 560x360, with what was being written here before, or the
    /// words that were selected quoted as what's being answered.
    pub fn show_reply<B: Backend>(
        &mut self,
        ui: &mut Ui<B>,
        parent: &reply::Parent,
        quote: &str,
    ) -> Option<Ui<B>> {
        let title = m::reply_title(parent.author.clone());
        let mut window = ui
            .open_child(reply::WIDTH, reply::HEIGHT, &title, Relation::Child)
            .ok()?;
        let said = self.drafts.get(&parent.id).cloned();
        let words = reply::quoted(quote);
        let shown = reply::Window::build(&mut window, parent, said.as_ref(), &words);
        self.replies.insert(parent.id.clone(), shown);
        let _ = window.frame();
        Some(window)
    }

    /// One event from a reply window (1.8). Sending asks once; closing keeps what's in
    /// it as a draft for that parent, which is what makes it come back next time.
    pub fn reply_event<B: Backend>(&mut self, at: &str, window: &mut Ui<B>, event: Event) {
        let Some(shown) = self.replies.get_mut(at) else {
            return;
        };
        match shown.event(window, &event) {
            reply::Done::Held => {}
            reply::Done::Sending(words) => self.ask(Request::Comment {
                parent: at.to_string(),
                text: words,
            }),
            reply::Done::Closed(words) => {
                // Taking it away is what an empty window does: there's nothing to come
                // back to (1.8).
                self.drafts.put(
                    at,
                    store::Draft {
                        text: words,
                        ..Default::default()
                    },
                );
                self.replies.remove(at);
            }
        }
    }

    /// A reply window's field and Send button (1.8).
    pub fn reply_controls(&self, at: &str) -> Option<(Id<TextArea>, Id<Button>)> {
        self.replies.get(at).map(|shown| shown.controls())
    }

    /// The reply windows the program can stop keeping: a send that worked, or a window
    /// closed in a way this didn't see. Taken, so each is closed once.
    pub fn take_close_replies(&mut self) -> Vec<String> {
        let gone = self
            .replies
            .iter()
            .filter(|(_, shown)| shown.closed())
            .map(|(at, _)| at.clone())
            .collect::<Vec<_>>();
        for at in &gone {
            self.replies.remove(at);
        }
        gone
    }

    /// What an answer to a reply does to the window that sent it (1.8). Success closes
    /// it and takes the draft away; a refusal leaves it exactly as it was, with the
    /// reason above the buttons. The window itself is told when it's next drawn: it's a
    /// window of its own, and this is the main one.
    fn answered_comment(&mut self, at: &str, answer: &Answer, intl: &oscar_intl::Intl) {
        let Some(shown) = self.replies.get_mut(at) else {
            return;
        };
        match answer {
            Answer::Wrote(wrote) => match wrote.as_ref() {
                api::Write::Done { .. } => {
                    shown.finish();
                    self.drafts.drop(at);
                }
                // Reddit's own reason, as it said it (1.8).
                api::Write::Refused(reason) => shown.answered(reply::Said::Refused(reason.clone())),
            },
            Answer::Failed(why) => {
                shown.answered(reply::Said::Refused(rows::words(why, intl)));
            }
            _ => {}
        }
    }

    /// What an answer said to a reply window, when it's next drawn (1.8).
    pub fn reply_refresh<B: Backend>(&mut self, at: &str, window: &mut Ui<B>) {
        let Some(shown) = self.replies.get_mut(at) else {
            return;
        };
        let Some(reply::Said::Refused(why)) = shown.take_said() else {
            return;
        };
        shown.refused(window, &why);
    }

    /// A comment that was just written, put where Reddit said it went, made the current
    /// one, and brought into view (1.8).
    fn shown_made<B: Backend>(&mut self, ui: &mut Ui<B>, made: &api::Made) {
        let here = self.now.unwrap_or(0);
        let changed = self.model.added(made, here);
        if !changed.thread {
            return;
        }
        // The section is the top-level comment the new one is under: that's what the
        // reading pane is divided by (1.6).
        let above = self
            .model
            .thread
            .as_ref()
            .and_then(|thread| thread.lineage(&made.id))
            .and_then(|line| line.first().cloned());
        let section = thread_doc::key(above.as_deref().unwrap_or(made.id.as_str()));
        self.show_reading(ui);
        ui.update(self.ids.reading, |document, cx| {
            document.scroll_to_section(cx, &section, true)
        });
    }

    /// One event from the Keys window: Escape or its close box ends it (1.9).
    pub fn keys_event<B: Backend>(&mut self, window: &mut Ui<B>, event: Event) {
        if let Some(shown) = self.keys_window.as_mut() {
            shown.event(&event);
            let _ = window.frame();
        }
    }

    /// That the Keys window is to be dropped. Taken, so it's said once; this forgets it,
    /// which is what closes it (1.9).
    pub fn take_close_keys(&mut self) -> bool {
        let closing = self
            .keys_window
            .as_ref()
            .is_some_and(|shown| shown.closed());
        if closing {
            self.keys_window = None;
        }
        closing
    }

    /// The search row's controls: the field, the scope, the sort, and the button that
    /// puts it away. For a program or a test that needs to use them (1.10).
    pub fn search(&self) -> (Id<TextArea>, Id<Select>, Id<Select>, Id<Button>) {
        (
            self.ids.search_field,
            self.ids.search_scope,
            self.ids.search_sort,
            self.ids.search_close,
        )
    }

    /// What to ask at start: who is signed in, and what they read (1.4).
    pub fn start(&mut self) {
        // Who is signed in, what they're subscribed to, and which accounts there are to
        // be (1.4, 1.11). The third is what the File menu's Account line is built from.
        self.ask(Request::Me);
        self.ask(Request::Subs);
        self.ask(Request::Accounts);
    }

    /// The clock, in seconds since 1970. Without it a row says no age (2.5).
    pub fn set_clock(&mut self, now: Option<i64>) {
        self.now = now;
    }

    /// The requests the program is to carry out, in the order they were asked for.
    pub fn take_jobs(&mut self) -> Vec<Job> {
        self.out.drain(..).collect()
    }

    /// One event from `Ui::wait`.
    pub fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, event: Event) {
        // A dialog is over this window and takes what it wants before anything under it (1.7).
        if let Some(link) = &self.link {
            if link.handle(ui, &event) {
                return;
            }
            self.link = None;
        }
        // Go to Group, as a page of this window (1.13): the same asking as the dialog —
        // Enter or the button says the name, a name that isn't one is said on the page and
        // the words stay — and Back is what closes it.
        if self.small.is_some() && self.stack.top() == page::Page::GoTo {
            let asked = &self.small.as_ref().expect("the window is small").go_to;
            let field = asked.form.field();
            let used = matches!(&event, Event::Submitted(at) if *at == field)
                || matches!(&event, Event::Activated(at) if *at == asked.go);
            if used {
                if let Some(place) = asked.form.asked(ui) {
                    self.back_page(ui);
                    match place {
                        Place::List(view) => self.show_view(ui, view),
                        Place::Thread { group, link } => self.open_at(ui, &group, &link),
                    }
                }
                return;
            }
        }
        if let Some(at) = &self.go_to {
            // Go to Group (1.9). A name that isn't one is said in the dialog, which
            // stays open; a place is opened and the dialog is done.
            match at.handle(ui, &event) {
                go_to::Done::Held => return,
                go_to::Done::Closed => {
                    self.go_to = None;
                    return;
                }
                go_to::Done::Went(place) => {
                    self.go_to = None;
                    match place {
                        Place::List(view) => self.show_view(ui, view),
                        Place::Thread { group, link } => self.open_at(ui, &group, &link),
                    }
                    return;
                }
            }
        }
        // The address of a picture, as a page (1.13). Copy takes it to the clipboard and the
        // page stays, because the address is what was asked for; Back is what leaves it.
        if let Some(page) = self.small.as_ref().map(|small| &small.link)
            && self.stack.top() == page::Page::Link
            && matches!(&event, Event::Activated(at) if *at == page.copy)
        {
            page.form.copied(ui);
            return;
        }
        // Server, as a page of this window (1.13): the same asking as the dialog. Connect
        // or Enter takes the address; the page stays until something answers there, and
        // says why if nothing does.
        if self.small.is_some() && self.stack.top() == page::Page::Server {
            let page = &self.small.as_ref().expect("the window is small").server;
            let field = page.form.field();
            let used = matches!(&event, Event::Submitted(at) if *at == field)
                || matches!(&event, Event::Activated(at) if *at == page.connect);
            if used {
                if let Some(at) = page.form.asked(ui) {
                    self.waiting_about = Some((at.clone(), self.address.clone()));
                    self.address = Some(at.clone());
                    self.next_address = Some(Some(at));
                    self.ask(Request::Health);
                }
                return;
            }
        }
        if let Some(at) = &self.server {
            // Connect (1.11): the address is used from now on, and given back if nothing
            // answers there.
            match at.handle(ui, &event) {
                server::Done::Held => return,
                server::Done::Closed => {
                    self.server = None;
                    return;
                }
                server::Done::Connect(at) => {
                    self.waiting_about = Some((at.clone(), self.address.clone()));
                    self.address = Some(at.clone());
                    self.next_address = Some(Some(at));
                    self.ask(Request::Health);
                    return;
                }
            }
        }
        match event {
            // The size the window was given is the only thing that decides which layout
            // it is, and a window that crosses the line changes nothing else (1.13).
            Event::Resized { width, height } => self.resized(ui, width, height),
            // Back, the menu, and the thumb bar's four targets (1.13). They are looked
            // for in the small layout's own parts, which only exist when it is built.
            Event::Activated(id) if self.small.as_ref().is_some_and(|own| own.back == id) => {
                self.back_page(ui);
            }
            Event::Activated(id) if self.small.as_ref().is_some_and(|own| own.menu == id) => {
                self.small_menu(ui);
            }
            Event::Activated(id)
                if self
                    .small
                    .as_ref()
                    .is_some_and(|own| own.aims.iter().any(|aim| aim.id == id)) =>
            {
                let aim = self
                    .small
                    .as_ref()
                    .and_then(|own| own.aims.iter().find(|aim| aim.id == id).copied());
                match aim.and_then(|thumb| thumb.aim.command()) {
                    Some(command) => self.do_command(ui, command),
                    // The bar's `Sort` opens the choosing the desktop window's sort row
                    // is, because there is no room for the row here (1.13).
                    None => self.sort_choice(ui),
                }
            }
            Event::Activated(id) if self.small.as_ref().is_some_and(|own| own.retry == id) => {
                // The one thing to do about what the line above it says (1.13): ask the
                // group list again if that's what came back wrong, and this list else.
                if self.groups_error.is_some() {
                    self.retry_groups(ui);
                } else {
                    self.retry_list(ui);
                }
            }
            Event::CloseRequested => self.closed = true,
            // Search (1.10): Enter in the field searches; its scope and sort are chosen
            // there; its button, or Escape, puts the row away.
            Event::Submitted(id) if id == self.ids.search_field => {
                let words = ui
                    .get(self.ids.search_field)
                    .map(|field| field.text())
                    .unwrap_or_default();
                let by = self.by;
                let scope = self.scope.clone();
                self.search_now(ui, &words, scope, by);
            }
            Event::RowChosen(id, at) if id == self.ids.search_scope => {
                // The scope lines are in the order the row shows them (1.10).
                if self.group_of_view().is_some() && at == 1 {
                    self.scope = None;
                } else {
                    self.scope = self.group_of_view();
                }
                if !self.searching {
                    return;
                }
                let words = ui
                    .get(self.ids.search_field)
                    .map(|field| field.text())
                    .unwrap_or_default();
                let by = self.by;
                let scope = self.scope.clone();
                self.search_now(ui, &words, scope, by);
            }
            Event::RowChosen(id, at) if id == self.ids.search_sort => {
                let Some(by) = SEARCH_SORTS.get(at).copied() else {
                    return;
                };
                self.by = by;
                if !self.searching {
                    return;
                }
                let words = ui
                    .get(self.ids.search_field)
                    .map(|field| field.text())
                    .unwrap_or_default();
                let scope = self.scope.clone();
                self.search_now(ui, &words, scope, by);
            }
            Event::Activated(id) if id == self.ids.search_close => {
                self.end_search(ui);
            }
            // Find in Thread (1.9): Enter is the next match. Shift-Enter never reaches
            // the field as text, so it comes to the window as the previous one.
            Event::Submitted(id) if id == self.ids.find_field => {
                self.find_move(ui, true);
            }
            // Opening a group is a pointer or Enter (1.4). The arrows that move through
            // the pane ask for nothing.
            Event::RowChosen(id, row)
                if id == self.ids.groups && !self.by_key(ui, self.ids.groups) =>
            {
                self.open_target(ui, self.target_at(row));
            }
            Event::RowActivated(id, row) if id == self.ids.groups => {
                if self.key_of(ui, self.ids.groups, row).as_deref() == Some("try-again") {
                    self.retry_groups(ui);
                } else if let Some(target) = self.target_at(row) {
                    self.open_target(ui, Some(target));
                }
            }
            // The arrows move the selection, and what's selected is what gets read
            // (1.5): the same whether the key moved it or the pointer did.
            Event::RowChosen(id, row) if id == self.ids.posts => {
                let key = self.key_of(ui, self.ids.posts, row);
                // On a phone there is no selecting without opening: one tap does what the
                // click and Enter together do on the desktop, and nothing is asked for on
                // the way that a second tap would undo (1.13).
                if self.small.is_some() {
                    self.row_used(ui, key.as_deref());
                } else {
                    self.select(ui, key.as_deref());
                }
            }
            // Enter, a click: the post is opened (1.5).
            Event::RowActivated(id, row) if id == self.ids.posts => {
                let key = self.key_of(ui, self.ids.posts, row);
                self.row_used(ui, key.as_deref());
            }
            Event::RowChosen(id, at) if id == self.ids.sort => {
                if let Some(sort) = self.offered(ui.intl()).get(at).map(|(sort, _)| *sort) {
                    self.choose_sort(ui, sort);
                }
            }
            Event::RowChosen(id, at) if id == self.ids.top => {
                let chosen = ranges(ui.intl()).get(at).map(|(t, _)| *t);
                let sort = match self.view() {
                    Some(View::Group { sort, .. }) => *sort,
                    _ => Sort::Hot,
                };
                if let (Some(t), Some(list)) = (chosen, self.model.list.as_mut()) {
                    let asking = list.set_sort(sort, t);
                    self.asking_for(asking);
                    self.refresh(ui);
                }
            }
            // What the reading pane says was used: a comment's line, a row that asked
            // for what was held back, or a link (1.6, 1.7).
            Event::Activated(id) if id == self.ids.reading => {
                let used = ui
                    .update(self.ids.reading, |document, _| document.take_activated())
                    .flatten();
                match used {
                    Some(Activated::Row(key)) => self.used_row(ui, &key),
                    Some(Activated::Link(href)) => {
                        let link = reddit::link(&href);
                        self.follow(ui, link);
                    }
                    // A picture opens in a window of its own (1.7). The program opens it,
                    // because a window is the program's to hold.
                    Some(Activated::Image(address)) => {
                        self.want_picture = self.picture_at(&address);
                    }
                    None => {}
                }
            }
            Event::Command(command) => self.command(ui, command),
            // The window's loop wakes when nothing else has happened: that is the moment
            // a chosen row has been sat on long enough to be the one meant (1.5).
            Event::Timeout => self.read_chosen(ui),
            // A toolbar button is the command its menu line is, and nothing else (1.3).
            Event::Activated(id) => {
                if let Some(number) = self
                    .tools
                    .iter()
                    .find(|tool| AnyId::from(tool.id) == id)
                    .map(|tool| tool.command.command())
                {
                    self.command(ui, number);
                }
            }
            Event::UnhandledKey { key, mods } => self.key(ui, key, mods),
            // Nothing else is a person doing something to this window yet.
            _ => {}
        }
    }

    /// One answer from the network. What its generation says is too old is dropped by
    /// the model, and here what isn't for us at all is dropped first (2.4).
    pub fn news<B: Backend>(&mut self, ui: &mut Ui<B>, reply: Reply) {
        // An answer to something the user stopped waiting for changes nothing.
        let Some(asked) = self.asking.remove(&reply.id) else {
            return;
        };
        // A picture isn't a pane's answer: its bytes are decoded and kept, and what shows
        // them is told to look again (1.7). Nothing about it is said in the status line.
        if let Request::Picture { url } = &asked {
            match reply.answer {
                Answer::Picture(bytes) => {
                    self.model.pictures.got(url);
                    // The same limits as everywhere else: what this can't read, nothing can,
                    // and the words that say so are the reading pane's (1.7).
                    match oscar_image::decode(&bytes, thread_doc::WIDEST, thread_doc::WIDEST) {
                        Some(picture) => self.cache.put(url, Arc::new(picture)),
                        None => self.cache.drop(url),
                    }
                }
                Answer::Failed(why) => self.model.pictures.failed(url, why),
                _ => {}
            }
            self.show_reading(ui);
            return;
        }
        // What Connect asked (1.11): an address that answered is kept and the dialog
        // closes; one that didn't is given back, and the dialog says why.
        if let Request::Health = asked {
            match &reply.answer {
                Answer::Health => {
                    self.waiting_about = None;
                    if let Some(at) = self.server.take() {
                        at.close(ui);
                    }
                    // On a phone the asking was a page, and an address that answered is a
                    // reason to leave it (1.13).
                    if self.stack.top() == page::Page::Server {
                        self.back_page(ui);
                    }
                    self.error = None;
                    // Everything the old address was answering for has to be asked again.
                    self.opened = false;
                    self.start();
                }
                Answer::Failed(why) => {
                    if let Some((_, was)) = self.waiting_about.take() {
                        self.address = was.clone();
                        self.next_address = Some(was);
                        if let Some(dialog) = &self.server {
                            dialog.refused(ui, why);
                        } else if let Some(small) = self.small.as_ref() {
                            // On a phone the asking is a page of the window, and that is
                            // where a refusal is said (1.13).
                            if self.stack.top() == page::Page::Server {
                                small.server.form.refused(ui, why);
                            }
                        }
                    }
                    self.error = Some(why.clone());
                    self.failed_at = self.now;
                }
                _ => {}
            }
            self.refresh(ui);
            return;
        }
        let groups_lane = matches!(
            asked,
            Request::Me | Request::Accounts | Request::Subs | Request::SelectAccount { .. }
        );
        // A write Reddit refused — its own reason, inside a 200 — is a failure the same
        // way one that never answered is: what was guessed at goes back, and the reason
        // is said (1.8).
        let failed = match &reply.answer {
            Answer::Failed(_) => true,
            Answer::Wrote(wrote) => matches!(wrote.as_ref(), api::Write::Refused(_)),
            _ => false,
        };
        if groups_lane {
            // Choosing which account to be is the one thing in this lane that changes
            // what every other answer would say (1.11).
            let switched = matches!(&asked, Request::SelectAccount { .. });
            // The groups pane is asked for by two requests at once and has no generation
            // of its own, so its answer is taken here and not by the model (1.4).
            match reply.answer {
                Answer::Me(who) => self.model.groups.signed_in(who.signed_in()),
                Answer::Accounts(list) => {
                    // What the accounts are, and which one is being used, is only ever
                    // said by an answer (1.11).
                    self.model.groups.set_accounts(*list);
                }
                Answer::Subs(names) => self.model.groups.set_subscribed(names),
                Answer::Failed(why) => {
                    self.groups_error = Some(why.clone());
                    self.error = Some(why);
                    self.failed_at = self.now;
                }
                _ => {}
            }
            if !failed {
                self.error = None;
                self.failed_at = None;
                self.groups_error = None;
            }
            // What the groups should be is only known from an answer that came. A pane
            // that failed says so in its own place; nothing is opened on a guess (1.4).
            if !failed {
                if switched {
                    // Who is signed in and what they read are asked again, and what the
                    // person is looking at is asked again at the new account (1.11).
                    self.start();
                    if let Some(view) = self.view().cloned() {
                        self.show_view(ui, view);
                    }
                } else {
                    self.open_first(ui);
                }
            }
            self.refresh(ui);
            return;
        }
        // A reply is the window's to answer as well as the model's: the window that sent
        // it is the one that says what happened (1.8).
        if let Request::Comment { parent, .. } = &asked {
            let at = parent.clone();
            let answer = &reply.answer;
            self.answered_comment(&at, answer, ui.intl());
            // The comment it made goes under its parent, which is the one thing the
            // reading pane has to do about a write (1.8).
            if let Answer::Wrote(wrote) = answer
                && let api::Write::Done {
                    made: Some(made), ..
                } = wrote.as_ref()
            {
                self.shown_made(ui, made);
            }
        }
        // A vote that didn't work is taken back: the numbers were shown as if it had
        // (1.8). Any other write has nothing to take back.
        if let (Request::Vote { id, .. }, true) = (&asked, failed) {
            self.model.failed_write(id);
        }
        // A subscribe is the window's to apply: it's the one write that changes what the
        // groups pane says about a group, and only Reddit taking it says that (1.8).
        let subscribed = match (&asked, &reply.answer) {
            (Request::Subscribe { group, subscribe }, Answer::Wrote(wrote))
                if matches!(wrote.as_ref(), api::Write::Done { .. }) =>
            {
                self.model.groups.set_subscribed_to(group, *subscribe)
            }
            _ => false,
        };
        // Everything else is the model's to route: which pane it is for, and whether the
        // generation says the user has moved on (2.4).
        // `closed` says the answer was for a thread the user has left; the model took
        // nothing from it, so there is nothing here to undo (2.4).
        let mut changed = self.model.got(&reply);
        changed.groups |= subscribed;
        if !failed {
            self.error = None;
            self.failed_at = None;
            self.notice = None;
        } else if let Answer::Failed(why) = &reply.answer {
            self.error = Some(why.clone());
            self.failed_at = self.now;
        } else if let Answer::Wrote(wrote) = &reply.answer {
            // Not an error the network made, so nothing is waited out and no pane says
            // "try again": it's a sentence from Reddit, and it's said as one (1.8).
            if let api::Write::Refused(reason) = wrote.as_ref() {
                self.notice = Some(reason.clone());
            }
        }
        if changed.list {
            self.show_sorts(ui);
            // A group's list arrives with its first post landed on, and what's landed on
            // is what gets read (1.5). The same quiet applies, because a person walking
            // through their groups with the arrow keys would otherwise ask for a thread
            // at every one of them.
            self.read_landing();
        }
        if changed.thread || changed.list || changed.groups {
            self.refresh(ui);
        } else {
            self.status_line(ui);
        }
    }

    /// The single keys (1.9). They work when a list or the reading pane has focus, which
    /// is what `Event::UnhandledKey` says: no control wanted the key. What a key does is
    /// the table's, so that the menu, this and the Keys window can't say three things.
    fn key<B: Backend>(&mut self, ui: &mut Ui<B>, key: Key, mods: Mods) {
        let (shift, alt) = (mods.has(Mods::SHIFT), mods.has(Mods::ALT));
        match key {
            Key::Escape => self.escape(ui),
            // Back and forward through the places the window has been (1.9). The mouse's
            // side buttons are the same two.
            Key::Left if alt => self.back(ui),
            Key::Right if alt => self.forward(ui),
            Key::Back => self.back(ui),
            Key::Forward => self.forward(ui),
            // Up a page, which is not a command with a line of its own: Space is Read On,
            // and holding Shift turns it round (1.6). `B` is the same on its own.
            Key::Character(' ') if shift && !mods.shortcut() && !alt => {
                ui.update(self.ids.reading_scroll, |scroll, cx| scroll.page(cx, -1));
            }
            Key::Character('b') if !mods.shortcut() && !alt => {
                ui.update(self.ids.reading_scroll, |scroll, cx| scroll.page(cx, -1));
            }
            // Shift-Enter is the previous match (1.9). The Find field leaves it alone
            // rather than making a new line, so it comes here as an unused key.
            Key::Enter if shift && self.finding => self.find_move(ui, false),
            _ => {
                if let Some(what) = keys::find(key, mods) {
                    self.do_command(ui, what);
                }
            }
        }
    }

    /// Escape (1.9), in its order: it closes the search row, leaves zoom, or goes back a
    /// pane in a window narrow enough to show one at a time. Nothing else is undone by it
    /// — a dialog is the toolkit's to close, and this is never reached under one.
    fn escape<B: Backend>(&mut self, ui: &mut Ui<B>) {
        // The most recently asked-for thing goes first: the field, then the search row,
        // then the zoom (1.9).
        if self.finding {
            self.close_find(ui);
            return;
        }
        if self.searching {
            self.close_search(ui);
            return;
        }
        if self.zoom {
            self.set_zoom(ui, false);
        }
        // What's left is the narrow window's, which is later than this: a window that
        // shows both panes has no pane to go back from.
    }

    /// Alt-Left, or the browser's back button: the place before this one (1.9). Nothing
    /// is closed by going back; the places are still there to come forward to.
    fn back<B: Backend>(&mut self, ui: &mut Ui<B>) {
        // On a phone, Back is the page under this one, not the history of places (1.13).
        if self.small.is_some() {
            self.back_page(ui);
            return;
        }
        if let Some(place) = self.history.back() {
            self.revisit(ui, place);
        }
    }

    /// Alt-Right, or the forward button (1.9).
    fn forward<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if let Some(place) = self.history.forward() {
            self.revisit(ui, place);
        }
    }

    /// Going to a place the history names, which is not itself a new place (1.9).
    fn revisit<B: Backend>(&mut self, ui: &mut Ui<B>, place: Place) {
        self.revisiting = true;
        match place {
            Place::List(view) => self.show_view(ui, view),
            // A thread that isn't in the list anymore can't be opened again: the list is
            // where a post comes from. The pointer stays where it moved to.
            Place::Thread { group, link } => self.open_at(ui, &group, &link),
        }
        self.revisiting = false;
    }

    /// What the reading pane's `J` and `K` move between: the comments in the order
    /// they're shown, with what's collapsed left out (1.6).
    fn step_comment<B: Backend>(&mut self, ui: &mut Ui<B>, on: isize) {
        if self.visible.is_empty() {
            return;
        }
        let at = self
            .current()
            .and_then(|id| self.visible.iter().position(|id2| id2 == id))
            .map_or(-1, |at| at as isize);
        let wanted = (at + on).clamp(0, self.visible.len() as isize - 1) as usize;
        let Some(id) = self.visible.get(wanted).cloned() else {
            return;
        };
        if let Some(thread) = self.model.thread.as_mut() {
            thread.set_current(Some(&id));
        }
        self.show_reading(ui);
        // Into view with some room above it (1.6).
        ui.update(self.ids.reading, |document, cx| {
            document.scroll_to_section(cx, &thread_doc::key(&id), false)
        });
    }

    /// `C`: the current comment is closed, or opened again (1.6).
    fn collapse<B: Backend>(&mut self, ui: &mut Ui<B>, id: &str) {
        if let Some(thread) = self.model.thread.as_mut() {
            thread.collapse(id);
        }
        self.show_reading(ui);
    }

    /// What a menu line, a key, or the toolbar asked for (1.9). The numbers come from the
    /// table, from the comment sort's own menu, or from the accounts; this is where the
    /// three of them meet, which is what keeps them from disagreeing.
    fn command<B: Backend>(&mut self, ui: &mut Ui<B>, number: u32) {
        if let Some(what) = keys::ALL.into_iter().find(|what| what.command() == number) {
            self.do_command(ui, what);
            return;
        }
        // The list's sort and the period Top counts over, from a small window's thumb
        // bar (1.13): the same two choices the desktop window's sort row makes. These are
        // numbered above the accounts, so they are looked for first — the account range
        // has no end to it, and would otherwise swallow everything above its start.
        if let Some(sort) = number
            .checked_sub(LIST_SORT_FIRST)
            .and_then(|at| usize::try_from(at).ok())
            .and_then(|at| LIST_SORTS.get(at).copied())
        {
            self.choose_sort(ui, sort);
            return;
        }
        if let Some(t) = number
            .checked_sub(TOP_FIRST)
            .and_then(|at| usize::try_from(at).ok())
            .and_then(|at| TOP_RANGES.get(at).copied())
        {
            self.choose_range(ui, t);
            return;
        }
        // The account lines are under their own numbers, above every command there is.
        // The only line there is without an account says there aren't any, and can't be
        // used, so this is only ever reached with one (1.11). A submenu's number is above
        // these too and asks for nothing: the toolkit opens a submenu itself (1.13).
        if let Some(at) = number.checked_sub(keys::ACCOUNT_FIRST + 1) {
            self.choose_account(ui, at as usize);
            return;
        }
        // What's left is the comment sort, which is numbered below the commands (1.6).
        self.sort_menu(ui, number);
    }

    /// Which order the list is to be in (1.5), from whichever control chooses it.
    fn choose_sort<B: Backend>(&mut self, ui: &mut Ui<B>, sort: Sort) {
        let t = self.view().and_then(|view| match view {
            View::Group { t, .. } => Some(*t),
            _ => None,
        });
        let Some(list) = self.model.list.as_mut() else {
            return;
        };
        let asking = list.set_sort(sort, t.unwrap_or(Top::All));
        self.asking_for(asking);
        self.refresh(ui);
    }

    /// And over what period, when it's Top (1.5).
    fn choose_range<B: Backend>(&mut self, ui: &mut Ui<B>, t: Top) {
        let sort = match self.view() {
            Some(View::Group { sort, .. }) => *sort,
            _ => return,
        };
        let Some(list) = self.model.list.as_mut() else {
            return;
        };
        let asking = list.set_sort(sort, t);
        self.asking_for(asking);
        self.refresh(ui);
    }

    /// Use another account (1.11). qoi answers with the accounts again, which is what
    /// says it worked; nothing is guessed at before that.
    fn choose_account<B: Backend>(&mut self, ui: &mut Ui<B>, at: usize) {
        let Some(name) = self.model.groups.account(at).map(str::to_string) else {
            return;
        };
        if self.model.groups.current.as_deref() == Some(name.as_str()) {
            return;
        }
        self.ask(Request::SelectAccount { name });
        self.status_line(ui);
    }

    /// Carrying out a command (1.9). What it acts on is what the window is looking at:
    /// the list, the thread, or the comment that's current.
    fn do_command<B: Backend>(&mut self, ui: &mut Ui<B>, what: keys::Command) {
        use keys::Command::*;
        match what {
            // The reading pane's own keys (1.6).
            ReadOn => self.read_on(ui),
            NextPost => self.step_post(ui, 1),
            PreviousPost => self.step_post(ui, -1),
            NextUnread => self.next_unread(ui),
            NextComment => self.step_comment(ui, 1),
            PreviousComment => self.step_comment(ui, -1),
            Collapse => {
                if let Some(id) = self.current().map(str::to_string) {
                    self.collapse(ui, &id);
                }
            }
            CollapseAll => {
                if let Some(thread) = self.model.thread.as_mut() {
                    thread.collapse_all();
                }
                self.show_reading(ui);
            }
            Zoom => self.set_zoom(ui, !self.zoom),
            HideRead => {
                let hiding = !self.model.list.as_ref().is_some_and(|list| list.hide_read);
                self.set_hide_read(ui, hiding);
            }
            // One line, one key: `M` marks the post read, or unread again when it is
            // (1.9). Mark All Read's own undo is this same line (1.9).
            MarkRead => {
                let read = !self.marked().is_some_and(|id| self.model.read.is_read(id));
                self.mark(ui, read);
            }
            MarkAllRead => self.mark_all(ui),
            GetNew => self.get_new(ui),
            GetComments => {
                let asking = self.model.refresh_thread();
                self.asking_for(asking);
                self.status_line(ui);
            }
            Upvote | Downvote => self.vote(
                ui,
                match what {
                    Upvote => Vote::Up,
                    _ => Vote::Down,
                },
            ),
            Copy => self.copy(ui),
            CopyLink => self.copy_link(ui),
            // Select All is the reading pane's and a field's own; a list has one thing
            // chosen at a time, so there's nothing more for it to take (1.9).
            SelectAll => {}
            Subscribe => self.subscribe(ui),
            // The window is the program's to close; this is what says to close it.
            Close => self.closed = true,
            // Go to Group and Server, each in its own file (1.9, 1.11).
            GoTo => self.open_go_to(ui),
            Server => self.open_server(ui),
            // What these open comes next: the composer is milestone 8's, and Search,
            // Find in Thread and the Keys window are the rest of this one.
            Search => self.open_search(ui),
            // The Keys window is the rest of this milestone.
            // A thread to find in is what this is for (1.9).
            Find => {
                if self.model.thread.is_some() {
                    self.open_find(ui);
                }
            }
            Reply => self.open_reply(),
            NewPost | Keys => {}
        }
    }

    /// The reading pane with the whole window, or the window as it was (1.9). Everything
    /// that isn't the reading pane is hidden and nothing about it is changed, so the
    /// panes come back exactly where they were.
    fn set_zoom<B: Backend>(&mut self, ui: &mut Ui<B>, zoom: bool) {
        // A small window is one pane at a time already (1.13): there is nothing for
        // zooming to take away, and its menu says so by not carrying the line.
        if self.small.is_some() {
            return;
        }
        self.zoom = zoom;
        ui.set_visible(self.ids.groups_frame, !zoom);
        ui.set_visible(self.ids.list_frame, !zoom);
        self.show_sorts(ui);
        self.status_line(ui);
    }

    /// Hide read posts (1.5). The list is built again from what's already here: the
    /// posts aren't missing, they're read, so nothing is asked for.
    fn set_hide_read<B: Backend>(&mut self, ui: &mut Ui<B>, hiding: bool) {
        self.hide_read = hiding;
        if let Some(list) = self.model.list.as_mut() {
            list.hide_read = hiding;
        }
        self.refresh(ui);
    }

    /// `M`: the post being read, or the one chosen when nothing is (1.9). This is the
    /// window's own record; nothing is asked of the server (2.6).
    fn mark<B: Backend>(&mut self, ui: &mut Ui<B>, read: bool) {
        let Some(id) = self.marked().map(str::to_string) else {
            return;
        };
        let at = self.now.unwrap_or(i64::MAX);
        let changed = self.model.mark_read(&id, read, at);
        if changed.list {
            self.refresh(ui);
        }
    }

    /// Mark All Read (1.5): every post the list has, which is all any of them can mean.
    fn mark_all<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let at = self.now.unwrap_or(i64::MAX);
        if self.model.mark_all_read(at) > 0 {
            self.refresh(ui);
        }
    }

    /// The post Mark read and Mark unread act on: what's being read, or what's chosen.
    fn marked(&self) -> Option<&str> {
        self.open_id().or_else(|| {
            self.model
                .list
                .as_ref()
                .and_then(model::List::selected)
                .map(|post| post.id.as_str())
        })
    }

    /// Get New Posts (1.5): the same list again, from the top, keeping what's open.
    fn get_new<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if self.waiting() {
            return;
        }
        let asking = self.model.list.as_mut().and_then(model::List::get_new);
        self.asking_for(asking);
        self.status_line(ui);
    }

    /// `U` and `D`: the current comment, or the post when none is (1.8). The same key
    /// again takes the vote back, which is what `Vote::aimed` is for.
    fn vote<B: Backend>(&mut self, ui: &mut Ui<B>, dir: Vote) {
        // The comment that's current first, then the post being read (1.8).
        let Some(id) = self
            .current()
            .map(str::to_string)
            .or_else(|| self.open_id().map(str::to_string))
        else {
            return;
        };
        let Some(likes) = self.model.likes(&id) else {
            return;
        };
        // The model knows where the thing being voted on is said — the thread, the list,
        // or both — and asks once (1.8).
        let asked = self.model.vote(&id, dir.aimed(likes));
        self.asking_for(asked);
        // The numbers change at once, whether or not the server agrees yet.
        self.refresh(ui);
    }

    /// Copy, from whichever pane has the keyboard (1.9). What can copy itself — the
    /// reading pane's selection, words being edited — has already done so and this was
    /// never reached; what's left is a list, whose selection is a row: its own words go
    /// on the clipboard.
    fn copy<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let text = if ui.focus_within(AnyId::from(self.ids.posts)) {
            self.model
                .list
                .as_ref()
                .and_then(model::List::selected)
                .map(|post| post.title.clone())
        } else if ui.focus_within(AnyId::from(self.ids.groups)) {
            let row = ui.get(self.ids.groups).and_then(Pane::selected);
            row.and_then(|row| self.target_at(row))
                .map(|target| target.name().to_string())
        } else {
            None
        };
        let Some(text) = text else { return };
        // The clipboard belongs to the window, and any control will do to reach it. The
        // status label is in both layouts, which the menu bar is not (1.13).
        let words = text;
        ui.update(self.ids.status, |_, cx| cx.set_clipboard(&words));
    }

    /// Copy Link: the address of the post, as Reddit gives it (1.9). The permalink is
    /// what the API says it is, so this is what someone else would open.
    fn copy_link<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let Some(post) = self.opened_post() else {
            return;
        };
        let address = post.permalink.clone();
        ui.update(self.ids.status, |_, cx| cx.set_clipboard(&address));
    }

    /// The post in the reading pane.
    fn opened_post(&self) -> Option<&api::Post> {
        let id = self.open_id()?;
        self.model
            .list
            .as_ref()
            .and_then(|list| list.posts.iter().find(|post| post.id == id))
    }

    /// Subscribe or Unsubscribe (1.8), for the group being looked at. The line says which
    /// of the two it is before it's used, so this only has to ask.
    fn subscribe<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let Some(target) = self.view().and_then(View::target) else {
            return;
        };
        let name = target.name().to_string();
        if !target.subscribable() {
            return;
        }
        let on = !self.model.groups.subscribed(&name);
        self.ask(Request::Subscribe {
            group: name,
            subscribe: on,
        });
        self.status_line(ui);
    }

    /// What the window has been asked to show: the search row is closed (1.10).
    fn close_search<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.end_search(ui);
    }

    /// `/` (1.9, 1.10): the row above the list, with the field ready. The scope starts
    /// at this group where that means something, and at all groups where it doesn't.
    fn open_search<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if !self.searching {
            self.searching = true;
            self.scope = self.group_of_view();
            self.build_search(ui);
            ui.set_visible(self.ids.search, true);
        }
        ui.focus(self.ids.search_field);
    }

    /// The group a search would be limited to, or none when the view isn't a group's —
    /// which includes the Front page and All, where only All groups means anything.
    fn group_of_view(&self) -> Option<String> {
        match self.model.list.as_ref().map(|list| &list.view)? {
            View::Group { name, .. } if name != "front" && name != "all" => Some(name.clone()),
            _ => None,
        }
    }

    /// The scope and sort the row offers (1.10). The scope is only All groups where
    /// "this group" isn't a thing — the Front page, All, and someone's posts.
    fn build_search<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let here = self.group_of_view();
        let scopes = if here.is_some() {
            vec![m::search_this_group(), m::search_all_groups()]
        } else {
            vec![m::search_all_groups()]
        };
        let words: Vec<String> = scopes.iter().map(|said| ui.intl().format(said)).collect();
        // All groups is the second line when there is one; where there isn't, it is
        // the only one and the only choice.
        let chosen = if self.scope.is_none() && scopes.len() == 2 {
            1
        } else {
            0
        };
        self.scope = if chosen == 1 { None } else { here };
        let sorts: Vec<String> = SEARCH_SORTS
            .iter()
            .map(|by| search_words(ui.intl(), *by))
            .collect();
        let at = SEARCH_SORTS
            .iter()
            .position(|by| *by == self.by)
            .unwrap_or(0);
        ui.update(self.ids.search_scope, |choose, _| {
            choose.set_options(words);
            choose.set_chosen(Some(chosen));
        });
        ui.update(self.ids.search_sort, |choose, _| {
            choose.set_options(sorts);
            choose.set_chosen(Some(at));
        });
    }

    /// Searching (1.10). The results replace the list, and the list that was there is
    /// put away so closing the row can bring it back at the same place.
    fn search_now<B: Backend>(
        &mut self,
        ui: &mut Ui<B>,
        words: &str,
        scope: Option<String>,
        by: SearchSort,
    ) {
        let words = words.trim();
        if words.is_empty() {
            return;
        }
        let view = View::Search {
            query: words.to_string(),
            group: scope.clone(),
            sort: by,
            t: Top::All,
        };
        let Some(request) = view.request(None) else {
            return;
        };
        if !self.searching {
            // `/` was never pressed; the row comes up with the results.
            self.searching = true;
            self.scope = scope;
            self.build_search(ui);
            ui.set_visible(self.ids.search, true);
        }
        self.held = self.model.list.take();
        self.model.search(view);
        self.error = None;
        self.ask(request);
        self.refresh(ui);
    }

    /// Escape, or the row's own button (1.10): the row goes away and the list that was
    /// there comes back at the place it was left at. Nothing is asked.
    fn end_search<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if !self.searching {
            return;
        }
        self.searching = false;
        ui.set_visible(self.ids.search, false);
        if let Some(held) = self.held.take() {
            self.model.list = Some(held);
        }
        self.refresh(ui);
    }

    /// Find in Thread (1.9): the field above the reading pane. What was searched for
    /// before is left in it.
    fn open_find<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if !self.finding {
            self.finding = true;
            self.hits.clear();
            self.hit = None;
            self.found_words = String::new();
            ui.set_visible(self.ids.find, true);
        }
        ui.focus(self.ids.find_field);
    }

    /// Escape (1.9): the field goes away. What it was showing stays where it was.
    fn close_find<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if !self.finding {
            return;
        }
        self.finding = false;
        self.hits.clear();
        self.hit = None;
        self.found_words = String::new();
        ui.set_visible(self.ids.find, false);
    }

    /// Every match of `words`, in the order the page reads them (1.9). The thread is read
    /// with every comment open, so a match inside a collapsed one is still found; whether
    /// it is shown is settled when the window goes to it.
    fn find_in<B: Backend>(&mut self, ui: &mut Ui<B>, words: &str) {
        let Some(thread) = self.model.thread.as_ref().map(|thread| {
            let mut open = thread.clone();
            open.show_all();
            open
        }) else {
            self.hits.clear();
            self.hit = None;
            return;
        };
        let sections = Self::sections_of(
            &mut self.cache,
            &self.model,
            self.now,
            self.ids.reading.into(),
            ui,
            &thread,
        );
        self.hits = find::in_sections(&sections, ui.intl(), words);
        self.hit = None;
    }

    /// Enter, or Shift-Enter (1.9): the next match, or the previous one. The comments a
    /// match is inside of are opened first, since any one of them closed would hide it.
    /// Past the last match it wraps to the first: the field stays open until Escape.
    fn find_move<B: Backend>(&mut self, ui: &mut Ui<B>, onwards: bool) {
        // The words are only looked through again when they've changed; where the walking
        // got to stays between one Enter and the next (1.9).
        let words = ui
            .get(self.ids.find_field)
            .map(|field| field.text())
            .unwrap_or_default();
        if words != self.found_words {
            self.found_words = words;
            self.find_in(ui, &self.found_words.clone());
        }
        if self.hits.is_empty() {
            // Nothing matched. The page stays where it was, and says nothing else (1.9).
            return;
        }
        let next = match self.hit {
            None => 0,
            Some(at) if onwards => (at + 1) % self.hits.len(),
            Some(at) => (at + self.hits.len() - 1) % self.hits.len(),
        };
        self.hit = Some(next);
        let found = self.hits[next].clone();
        if let Some(id) = &found.comment {
            // Opened from the outermost in: a reply is hidden by any comment above it.
            let line = self
                .model
                .thread
                .as_ref()
                .and_then(|thread| thread.lineage(id));
            if let (Some(thread), Some(line)) = (self.model.thread.as_mut(), line) {
                for asked in line {
                    if thread.collapsed(&asked) {
                        thread.collapse(&asked);
                    }
                }
                // The comment being read is the one the match is in (1.6).
                thread.set_current(Some(id));
            }
        }
        self.show_reading(ui);
        ui.update(self.ids.reading, |document, cx| {
            document.scroll_to_section(cx, &found.section, true)
        });
    }

    /// Go to Group (1.9). One at a time; asking again brings the same one forward.
    fn open_go_to<B: Backend>(&mut self, ui: &mut Ui<B>) {
        // On a phone this is a page of the window rather than a second one: Back is how it
        // goes away, and there is only ever one of it (1.13).
        if let Some(small) = self.small.as_ref() {
            let field = small.go_to.form.field();
            self.walk_to(ui, page::Page::GoTo);
            ui.focus(field);
            return;
        }
        if self.go_to.is_some() {
            return;
        }
        self.go_to = go_to::open(ui);
    }

    /// Server (1.11).
    fn open_server<B: Backend>(&mut self, ui: &mut Ui<B>) {
        // On a phone this is a page of the window rather than a second one (1.13), with the
        // address it has now in the field, as the dialog would have it.
        if self.small.is_some() {
            let (field, at) = {
                let small = self.small.as_ref().expect("the window is small");
                (small.server.form.field(), self.address.clone())
            };
            // The walk is what shows the page; the address goes in it after, so that a
            // page rebuilt by the walk is the one that gets it (1.13).
            self.walk_to(ui, page::Page::Server);
            let small = self.small.as_ref().expect("the window is small");
            small.server.form.shown_with(ui, at.as_deref());
            ui.focus(field);
            return;
        }
        if self.server.is_some() {
            return;
        }
        self.server = server::open(ui, self.address.as_deref());
    }

    /// What the last run left (2.6): where to ask, how the panes were set, what was
    /// hidden, and where the window was. The read state is the model's own and is given
    /// to it directly, from `read::Read::load`.
    ///
    /// This is called before anything is asked: the address decides what an address means,
    /// and the group is opened as soon as there is one. With no address at all the person
    /// is asked for one, and nothing goes out until they say (1.11).
    pub fn restore<B: Backend>(&mut self, ui: &mut Ui<B>, said: &store::Settings) {
        self.address = said.server.clone();
        self.hide_read = said.hide_read;
        if let Some(list) = self.model.list.as_mut() {
            list.hide_read = said.hide_read;
        }
        self.remembered = said.sorts.clone();
        // The panes keep what they can of what was asked for: a window that has been
        // made smaller since takes less of it, and the split says so itself. A small
        // window has no splits, so there is nothing to put back (1.13).
        if let (Some(panes), Some(parts)) = (self.ids.panes, self.ids.parts) {
            let groups = said.groups_width;
            ui.update(panes, |panes, _| panes.set_position(groups));
            let list = said.list_height;
            let room = self
                .pane_size(ui, parts.into())
                .map_or(0, |(_, height)| height);
            ui.update(parts, |panes, _| {
                panes.set_position(room.saturating_sub(list))
            });
        }
        if let Some(name) = &said.group {
            // The group is where the window was, and it is opened rather than waited for:
            // nothing else is opened on its account of where it is (1.4).
            self.opened = true;
            self.open_target(ui, Some(Target::Group(name.clone())));
        } else if self.address.is_none() {
            self.open_server(ui);
        }
    }

    /// What to write down for the next run (2.6). Whoever writes it writes these bytes
    /// whole to a temporary name and renames them (2.6); the window only says what they
    /// would say now.
    pub fn settings<B: Backend>(&self, ui: &mut Ui<B>) -> store::Settings {
        let mut sorts = self.remembered.clone();
        // The group being read is read the way it is being read now.
        if let Some(View::Group { name, sort, t }) = self.view() {
            sorts.insert(name.clone(), (*sort, *t));
        }
        // A person's posts aren't a group, and aren't written as one.
        let group = match self.view() {
            Some(View::Group { name, .. }) => Some(name.clone()),
            _ => None,
        };
        // A phone's window has no bars to drag and no split to settle, so what it keeps
        // is what was kept before (1.13).
        let list = self.ids.parts.map_or(store::LIST_HEIGHT, |parts| {
            self.pane_size(ui, parts.into())
                .map_or(store::LIST_HEIGHT, |(_, height)| {
                    height.saturating_sub(ui.get(parts).map_or(0, |panes| panes.position()))
                })
        });
        let groups_width = self
            .ids
            .panes
            .and_then(|panes| ui.get(panes).map(|panes| panes.position()))
            .unwrap_or(store::GROUPS_WIDTH);
        store::Settings {
            server: self.address.clone(),
            group,
            sorts,
            hide_read: self.hide_read,
            groups_width,
            list_height: list,
        }
    }

    /// Where to ask, as the program said it at start — from its own files, or from the
    /// launcher (1.11). With nothing from either, the Server dialog is what the person
    /// is asked with, before anything else is asked.
    pub fn set_address<B: Backend>(&mut self, ui: &mut Ui<B>, at: Option<String>) {
        self.address = at;
        if self.address.is_none() {
            self.open_server(ui);
        }
    }

    /// The address the window is asking at.
    pub fn address(&self) -> Option<&str> {
        self.address.as_deref()
    }

    /// The address to ask at now, if it changed (1.11). Taken, so it's said once; the
    /// `None` inside is "there isn't one", which is where the window was before a
    /// Connect that didn't answer.
    pub fn take_address(&mut self) -> Option<Option<String>> {
        self.next_address.take()
    }

    /// The picture window a person asked for, opened on the picture at `at` of the post
    /// being read (1.7). The program holds what this returns and gives it its events, and
    /// drops it when [`App::take_close_picture`] says to. `None` when there's no such
    /// picture, or the window server has no room for another window.
    pub fn open_picture<B: Backend>(&mut self, ui: &mut Ui<B>, at: usize) -> Option<Ui<B>> {
        let thread = self.model.thread.as_ref()?;
        let shown = thread.post.media.shown();
        let urls: Vec<String> = shown
            .iter()
            .filter_map(|offered| offered.address().map(String::from))
            .collect();
        let preview = shown.get(at)?.preview?;
        let title = m::picture_title(&thread.post.title);
        // A window the picture's own size, as near as the server allows: it is made smaller
        // when the screen is, and the picture is what fits what's left of that.
        let width = preview
            .width
            .min(1200)
            .saturating_add(2 * picture::ROOM)
            .max(MIN_WIDTH);
        let height = preview
            .height
            .min(1200)
            .saturating_add(2 * picture::ROOM + u32::from(urls.len() > 1) * picture::BUTTONS)
            .max(MIN_HEIGHT);
        let mut window = ui.open_child(width, height, &title, Relation::Child).ok()?;
        self.shown = Some(picture::Window::build(&mut window, urls, at));
        self.refresh_picture(&mut window);
        // Its first frame is what the person should see first, as with any other window.
        let _ = window.frame();
        Some(window)
    }

    /// Which picture a window was asked for, if the last event asked. Taken, so that it is
    /// opened once.
    pub fn take_picture(&mut self) -> Option<usize> {
        self.want_picture.take()
    }

    /// That the picture window is to be dropped. Taken, so it is said once; this forgets it,
    /// which is what closes it (1.7).
    pub fn take_close_picture(&mut self) -> bool {
        let closing = self.shown.as_ref().is_some_and(|shown| shown.closed);
        if closing {
            self.shown = None;
        }
        closing
    }

    /// One event from the picture window: Escape or its close box ends it, and Left and
    /// Right — or the buttons — step through a gallery, each picture fetched when shown (1.7).
    pub fn picture_event<B: Backend>(&mut self, window: &mut Ui<B>, event: Event) {
        if let Some(shown) = self.shown.as_mut() {
            match &event {
                Event::CloseRequested => shown.closed = true,
                Event::UnhandledKey { key, .. } => match key {
                    Key::Escape => shown.closed = true,
                    Key::Left => {
                        shown.step(-1);
                    }
                    Key::Right => {
                        shown.step(1);
                    }
                    _ => {}
                },
                Event::Activated(_) => {
                    if let Some(on) = shown.button(&event) {
                        shown.step(on);
                    }
                }
                _ => {}
            }
        }
        self.refresh_picture(window);
    }

    /// What the picture window shows, after an answer came or a person moved along (1.7).
    /// The program calls this after it has carried what [`App::take_jobs`] gave it.
    pub fn picture_refresh<B: Backend>(&mut self, window: &mut Ui<B>) {
        self.refresh_picture(window);
    }

    /// Shows the picture the window is on, and asks for it if it isn't here yet: which is
    /// what 1.7 means by each picture being loaded when it is shown.
    fn refresh_picture<B: Backend>(&mut self, window: &mut Ui<B>) {
        let Some(address) = self
            .shown
            .as_ref()
            .and_then(|shown| shown.current())
            .map(String::from)
        else {
            return;
        };
        let kept = self.cache.get(&address);
        // Without it the window says what's on its way, in the words a picture's place uses.
        if let Some(shown) = self.shown.as_mut() {
            shown.show(window, &kept);
        }
        if kept.is_none() && self.model.pictures.ask(&address) {
            self.ask(Request::Picture { url: address });
        }
    }

    /// Which of the post's pictures this address is, for opening a window on it (1.7).
    fn picture_at(&self, address: &str) -> Option<usize> {
        self.model.thread.as_ref().and_then(|thread| {
            thread
                .post
                .media
                .shown()
                .iter()
                .position(|offered| offered.address() == Some(address))
        })
    }

    /// A row of the reading pane was used (1.6).
    fn used_row<B: Backend>(&mut self, ui: &mut Ui<B>, key: &str) {
        // A marked post's picture is fetched and shown when a person asks for it, and then
        // that holds for the rest of the session (1.7).
        if key == thread_doc::SHOW {
            if let Some(thread) = self.model.thread.as_ref() {
                let id = thread.post.id.clone();
                self.model.pictures.reveal(&id);
            }
            self.show_reading(ui);
            return;
        }
        // An author line closes its comment and is the comment that commands act on. Its
        // key is the comment's own name, which is what the model keeps it by (1.6).
        if key.starts_with("t1_") {
            self.current_set(ui, key);
            self.collapse(ui, key);
            return;
        }
        // What was held back is asked for, once, and puts its answer in place.
        // While its answer is on its way the row says so, and a second click asks for
        // nothing: one click, one request (1.6).
        let busy = self.model.thread.as_ref().is_some_and(
            |thread| matches!(&thread.state, model::ThreadState::More(at) if at == key),
        );
        if busy {
            return;
        }
        let asking = self
            .model
            .thread
            .as_mut()
            .and_then(|thread| thread.more_by_key(key));
        self.asking_for(asking);
        self.show_reading(ui);
    }

    /// A link of the reading pane was followed (1.7).
    fn follow<B: Backend>(&mut self, ui: &mut Ui<B>, link: Link) {
        match link {
            Link::Group(name) => self.open_target(ui, Some(Target::Group(name))),
            Link::User(name) => self.open_target(ui, Some(Target::User(name))),
            Link::Sort => self.show_sort_menu(ui),
            // A post in the list is opened; one that isn't has no words here to show.
            Link::Post { link, .. } => {
                let known = self
                    .model
                    .list
                    .as_ref()
                    .is_some_and(|list| list.has(&full(&link)));
                if known {
                    self.open_post(ui, &full(&link));
                }
            }
            // A hidden passage: its words are shown where the link was, for the session (1.7).
            Link::Spoiler { id, at } => {
                if self.model.spoilers.open(&id, at) {
                    self.show_reading(ui);
                }
            }
            // Anywhere else Rag can't show: the whole address, so it can be copied. There is
            // no browser to send it to (1.7, 1.12).
            Link::Outside(address) => {
                // On a phone the address is a page of this window (1.13), said the same way
                // as the dialog says it: all of it, and all of it selected.
                if self.small.is_some() {
                    self.walk_to(ui, page::Page::Link);
                    let small = self.small.as_mut().expect("the window is small");
                    small.link.form.shown_with(ui, &address);
                    let field = small.link.form.field();
                    ui.focus(field);
                    return;
                }
                self.link = external::show(ui, &address);
            }
        }
    }

    /// The menu the heading's sort link opens: the other sorts, the current one marked
    /// (1.6). Changing it asks for the comments again.
    fn show_sort_menu<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let Some(current) = self.model.thread.as_ref().map(|thread| thread.sort) else {
            return;
        };
        let entries: Vec<MenuEntry> = SORTS
            .iter()
            .enumerate()
            .map(|(at, sort)| {
                let item = MenuItem::new(marked(&named(ui.intl(), *sort)), SORT_FIRST + at as u32)
                    .radio()
                    .enabled(*sort != current);
                MenuEntry::Item(if *sort == current {
                    item.checked(true)
                } else {
                    item
                })
            })
            .collect();
        // The menu opens where the sort is named.
        let named = ui.intl().format(&thread_doc::words(current));
        let at = ui
            .get(self.ids.reading)
            .and_then(|document| document.text_rect(&named))
            .map(|rect| (rect.x, rect.y + rect.h as i32))
            .unwrap_or((0, 0));
        let (x, y) = self.where_in(ui, self.ids.reading.into(), at);
        ui.update(self.ids.reading, |_, cx| {
            open_context_menu(cx, entries, x, y, false)
        });
    }

    /// A sort from that menu (1.6). The comments are asked for again in it.
    fn sort_menu<B: Backend>(&mut self, ui: &mut Ui<B>, command: u32) {
        let Some(chosen) = command
            .checked_sub(SORT_FIRST)
            .and_then(|at| usize::try_from(at).ok())
            .and_then(|at| SORTS.get(at).copied())
        else {
            return;
        };
        let changed = self
            .model
            .thread
            .as_mut()
            .is_some_and(|thread| thread.set_sort(chosen));
        if !changed {
            return;
        }
        let asking = self.model.refresh_thread();
        self.asking_for(asking);
        self.refresh(ui);
    }

    /// Space (1.6): a page less two lines down, and at the bottom of the reading pane
    /// the next unread post.
    fn read_on<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let at_end = ui.get(self.ids.reading_scroll).is_some_and(Scroll::at_end);
        if !at_end {
            let room = ui.theme().text_size + ui.theme().gap;
            ui.update(self.ids.reading_scroll, |scroll, cx| {
                let less = LINES_KEPT * room;
                let page = scroll.view().saturating_sub(less);
                let to = scroll.offset() + page.max(1);
                scroll.scroll_to(cx, to);
            });
            return;
        }
        self.next_unread(ui);
    }

    /// The next post in the list that hasn't been read, opened (1.6, 1.9). With none
    /// left and more pages to fetch, the next page is fetched; with nothing left at all
    /// the status line says so and nothing else happens.
    fn next_unread<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let wanted = self.model.list.as_ref().and_then(|list| {
            let open = self.open_id();
            let shown = list.visible(&self.model.read, open);
            let after = list
                .selected_row(&self.model.read, open)
                .map_or(0, |at| at + 1);
            shown
                .into_iter()
                .skip(after)
                .find(|at| !self.model.read.is_read(&list.posts[*at].id))
        });
        match wanted {
            Some(at) => {
                if let Some(id) = self
                    .model
                    .list
                    .as_ref()
                    .map(|list| list.posts[at].id.clone())
                {
                    self.open_post(ui, &id);
                }
            }
            None => {
                let more = self
                    .model
                    .list
                    .as_mut()
                    .is_some_and(|list| list.after.is_some());
                if more {
                    let asking = self.model.list.as_mut().and_then(model::List::more);
                    self.asking_for(asking);
                    self.refresh(ui);
                    return;
                }
                self.say(ui, ui.intl().format(&m::no_more_unread()));
            }
        }
    }

    /// `N` and `P`: the next and previous post, opened (1.9).
    fn step_post<B: Backend>(&mut self, ui: &mut Ui<B>, on: isize) {
        let wanted = self.model.list.as_ref().and_then(|list| {
            let open = self.open_id();
            let shown = list.visible(&self.model.read, open);
            let here = list.selected_row(&self.model.read, open)?;
            let at = here as isize + on;
            if at < 0 {
                return None;
            }
            shown.get(at as usize).copied()
        });
        let wanted = wanted.and_then(|at| {
            self.model
                .list
                .as_ref()
                .map(|list| list.posts[at].id.clone())
        });
        if let Some(id) = wanted {
            self.open_post(ui, &id);
        }
    }

    /// Opens a post in the reading pane, which marks it read (1.5, 1.6). One read earlier
    /// this session comes back from memory, at the place it was left; nothing else is
    /// asked for by itself (1.6).
    fn open_post<B: Backend>(&mut self, ui: &mut Ui<B>, id: &str) {
        // Where the post is, which is what a thread is addressed by (1.9). A row of the
        // list always says.
        let where_it_is = self
            .model
            .list
            .as_ref()
            .and_then(|list| list.posts.iter().find(|post| post.id == id))
            .map(|post| (post.sub.clone(), post.link_id.clone()));
        // A row of the list always says where its post is; nothing else calls this
        // without knowing.
        if let Some((group, link)) = where_it_is {
            self.open_at(ui, &group, &link);
        }
    }

    /// Opening a thread by where it is (1.9): out of the list if it's in the list, out
    /// of memory if it was read this session, and out of the server if neither — which
    /// is what a pasted address or a place from the history has to fall back to.
    fn open_at<B: Backend>(&mut self, ui: &mut Ui<B>, group: &str, link: &str) {
        let id = full(link);
        if self.open_id() == Some(id.as_str()) {
            return;
        }
        // The list comes to it as a click would have: what's open is what's selected (1.5).
        if self.model.list.as_ref().is_some_and(|list| list.has(&id)) {
            self.select_id(ui, &id);
        }
        self.leave_reading(ui);
        // On a phone, opening a post is going to its thread (1.13).
        self.walk_to(ui, page::Page::Thread);
        // A thread is a place too (1.9).
        if !self.revisiting {
            self.history.visit(Place::Thread {
                group: group.to_string(),
                link: link.to_string(),
            });
        }
        if let Some(known) = self.memory.get(&id).cloned() {
            self.model.thread = Some(known);
            self.to_restore = Some(id);
            self.refresh(ui);
            return;
        }
        let here = self
            .model
            .list
            .as_ref()
            .and_then(|list| list.posts.iter().find(|post| post.id == id).cloned());
        self.to_restore = Some(id);
        let asking = match here {
            // Without a clock there's no time to mark it read at; nothing is then new,
            // which is what a window that says no ages does (2.5).
            Some(post) => {
                let at = self.now.unwrap_or(i64::MAX);
                self.model.open_post(&post, at, CommentSort::Best)
            }
            // Nothing here has the post: it comes with the answer (1.9).
            None => self.model.open_link(group, link, CommentSort::Best),
        };
        self.asking_for(Some(asking));
        self.refresh(ui);
    }

    /// Moves the list's selection to a post, by its name (1.5).
    fn select_id<B: Backend>(&mut self, ui: &mut Ui<B>, id: &str) {
        let here = self.open_id().map(str::to_string);
        let wanted = self.model.list.as_ref().and_then(|list| {
            let at = list.posts.iter().position(|post| post.id == id)?;
            let shown = list.visible(&self.model.read, here.as_deref());
            shown.iter().position(|post| *post == at)
        });
        let Some(row) = wanted else { return };
        let changed = self
            .model
            .list
            .as_mut()
            .is_some_and(|list| list.select(row, &self.model.read, here.as_deref()));
        if changed {
            self.show_posts(ui);
            // What's landed on is what's going to be read (1.5). A row that is already
            // the one open isn't a new thing to read, and asking again would throw away
            // what's on the screen.
            if self.open_id() != Some(id) {
                self.preview = Some((id.to_string(), 0));
            }
        }
    }

    /// The quiet of a moment after a row is chosen has gone by: that post is opened
    /// (1.5). A row that has left the list, or that is open already, asks for nothing.
    fn read_chosen<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let Some((id, waited)) = self.preview.take() else {
            return;
        };
        if self.open_id() == Some(id.as_str()) {
            return;
        }
        if waited + 1 < READING_AFTER {
            self.preview = Some((id, waited + 1));
            return;
        }
        self.open_post(ui, &id);
    }

    /// The row a list is sitting on, landed on in the same way a key or a pointer lands
    /// on one (1.5). What's open already isn't a new thing to read.
    fn read_landing(&mut self) {
        let here = self.open_id().map(str::to_string);
        let wanted = self.model.list.as_ref().and_then(|list| {
            let at = list.selected?;
            let shown = list.visible(&self.model.read, here.as_deref());
            let post = *shown.get(at)?;
            Some(list.posts[post].id.clone())
        });
        let Some(id) = wanted else { return };
        if self.open_id() != Some(id.as_str()) {
            self.preview = Some((id, 0));
        }
    }

    /// The reading pane is being left: where it was, and what was read, are kept (1.6).
    fn leave_reading<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let Some(id) = self.open_id().map(str::to_string) else {
            return;
        };
        let at_end = ui.get(self.ids.reading_scroll).is_some_and(Scroll::at_end);
        let place = ui
            .get(self.ids.reading)
            .and_then(Document::first_visible)
            .filter(|_| !at_end);
        match place {
            Some(place) => {
                self.places.insert(id.clone(), place);
            }
            None => {
                self.places.remove(&id);
            }
        }
        if let Some(thread) = self.model.thread.as_ref() {
            self.memory.insert(id, thread.clone());
        }
        self.visible.clear();
    }

    /// The current comment, what `C` and the commands act on (1.6).
    fn current(&self) -> Option<&str> {
        self.model.thread.as_ref()?.current.as_deref()
    }

    fn current_set<B: Backend>(&mut self, ui: &mut Ui<B>, id: &str) {
        if let Some(thread) = self.model.thread.as_mut() {
            thread.set_current(Some(id));
        }
        self.show_reading(ui);
    }

    /// The post in the reading pane, which is the one the list marks as open (1.5).
    fn open_id(&self) -> Option<&str> {
        self.model
            .thread
            .as_ref()
            .map(|thread| thread.post.id.as_str())
    }

    fn view(&self) -> Option<&View> {
        self.model.list.as_ref().map(|list| &list.view)
    }

    /// The list of groups is what says how many are unread, and only among what was
    /// loaded this session: nothing is fetched for a group that hasn't been opened (1.4).
    fn unread(&self) -> impl Fn(&Target) -> Option<u64> {
        let here = self.view().and_then(View::target);
        let read = &self.model.read;
        let posts = self
            .model
            .list
            .as_ref()
            .map(|list| list.posts.as_slice())
            .unwrap_or(&[]);
        move |target| {
            if here.as_ref() != Some(target) || posts.is_empty() {
                return None;
            }
            let new = posts.iter().filter(|post| !read.is_read(&post.id)).count();
            (new > 0).then_some(new as u64)
        }
    }

    /// Opens what a row of the groups pane points at (1.4).
    fn open_target<B: Backend>(&mut self, ui: &mut Ui<B>, target: Option<Target>) {
        let Some(target) = target else { return };
        // The same group again is not a reason to start its list again. A row that is
        // not a group — Try again — is handled where it is said.
        if self.view().and_then(View::target).as_ref() == Some(&target) {
            return;
        }
        let mut view = target.view();
        // A group is read the way it was when it was last left (2.6).
        if let View::Group { name, sort, t } = &mut view
            && let Some((was, was_t)) = self.remembered.get(name.as_str()).copied()
        {
            *sort = was;
            *t = was_t;
        }
        // A place the person chose is one the window has been (1.9); going back to a
        // place isn't, or back would never get anywhere.
        if !self.revisiting {
            self.history.visit(Place::List(view.clone()));
        }
        self.show_view(ui, view);
    }

    /// Opens a list: a group, a person's posts, or what a search found (1.4, 1.10).
    /// What a search is isn't a place a row points at, so it's opened by its view.
    fn show_view<B: Backend>(&mut self, ui: &mut Ui<B>, view: View) {
        let asking = self.model.open_view(view);
        // A list that comes up is hidden the way the window is set (1.9).
        if let Some(list) = self.model.list.as_mut() {
            list.hide_read = self.hide_read;
        }
        self.asking_for(asking);
        // On a phone, opening a group is going to its posts (1.13).
        self.walk_to(ui, page::Page::Posts);
        self.refresh(ui);
    }

    /// The first group to open, once there's an account or the lack of one is known:
    /// Front page when signed in, `r/all` otherwise (1.4). Once, and no more.
    fn open_first<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if self.opened {
            return;
        }
        self.opened = true;
        let target = if self.model.groups.signed_in {
            Target::Front
        } else {
            Target::All
        };
        // Where the window opened is the first place of the session: back from
        // somewhere else comes here (1.9).
        self.history.visit(Place::List(target.view()));
        self.show_view(ui, target.view());
    }

    /// Trying again (1.11). It is always the user's choice; Rag retried nothing to get
    /// here. A `retry_after` is waited out here, not by asking twice.
    fn retry_list<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if self.waiting() {
            return;
        }
        let view = self.view().cloned();
        if let Some(view) = view {
            self.show_view(ui, view);
        }
    }

    /// The same for the groups pane, which is asked for by two requests at once.
    fn retry_groups<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if self.waiting() {
            return;
        }
        self.groups_error = None;
        // The same three the pane is built from: who is signed in, what they're
        // subscribed to, and which accounts there are (1.4, 1.11).
        self.start();
        self.refresh(ui);
    }

    /// Whether a `retry_after` hasn't passed yet, so Try again has to wait (1.11).
    /// Without a clock there is no waiting, and the click is taken at once.
    fn waiting(&self) -> bool {
        match (&self.error, self.failed_at, self.now) {
            (Some(Failure::Api(why)), Some(at), Some(now)) => {
                why.retry_after.is_some_and(|after| now < at + after as i64)
            }
            _ => false,
        }
    }

    /// Choosing a post. It is not read until it is opened (1.5), and nothing is asked.
    fn select<B: Backend>(&mut self, ui: &mut Ui<B>, key: Option<&str>) {
        if let Some(key) = key {
            self.select_id(ui, key);
        }
    }

    fn key_of<B: Backend>(&self, ui: &Ui<B>, pane: Id<Pane>, row: usize) -> Option<String> {
        ui.get(pane)
            .and_then(|pane| pane.key_of(row))
            .map(str::to_string)
    }

    fn target_at(&self, row: usize) -> Option<Target> {
        self.targets.get(row).cloned().flatten()
    }

    /// Whether the pane's selection came from a key rather than the pointer (1.4, 1.5).
    fn by_key<B: Backend>(&self, ui: &mut Ui<B>, pane: Id<Pane>) -> bool {
        ui.get(pane).is_some_and(Pane::chosen_by_key)
    }

    /// What the sort row offers for what's being looked at (1.5). Only a group's list
    /// has a sort; a person's posts and a search are shown as the server gives them.
    /// Front page starts at Best, which nothing else offers.
    fn offered(&self, intl: &Intl) -> Vec<(Sort, String)> {
        let Some(View::Group { name, .. }) = self.view() else {
            return Vec::new();
        };
        let mut words = Vec::new();
        if name == "front" {
            words.push((Sort::Best, intl.format(&m::sort_best())));
        }
        words.extend([
            (Sort::Hot, intl.format(&m::sort_hot())),
            (Sort::New, intl.format(&m::sort_new())),
            (Sort::Top, intl.format(&m::sort_top())),
            (Sort::Rising, intl.format(&m::sort_rising())),
        ]);
        words
    }

    /// Fills the sort row, and shows it only where there is a sort to choose (1.5).
    fn show_sorts<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let offered = self.offered(ui.intl());
        let words: Vec<String> = offered.iter().map(|(_, words)| words.clone()).collect();
        let (sort, t) = self.view().map(View::sort).unwrap_or((Sort::Hot, Top::All));
        let chosen = offered
            .iter()
            .position(|(offered, _)| *offered == sort)
            .unwrap_or(0);
        if self.shown_sort.as_deref() != Some(words.as_slice()) {
            let ranges = ranges(ui.intl())
                .into_iter()
                .map(|(_, words)| words)
                .collect();
            ui.update(self.ids.sort, |choose, _| {
                choose.set_options(words.clone());
                choose.set_chosen(Some(chosen));
            });
            ui.update(self.ids.top, |choose, _| {
                choose.set_options(ranges);
                choose.set_chosen(Some(t as usize));
            });
            self.shown_sort = Some(words);
        } else {
            ui.update(self.ids.sort, |choose, _| choose.set_chosen(Some(chosen)));
            ui.update(self.ids.top, |choose, _| {
                choose.set_chosen(Some(t as usize))
            });
        }
        let has_sort = matches!(self.view(), Some(View::Group { .. })) && !self.zoom;
        ui.set_visible(self.ids.sorts, has_sort);
        ui.set_visible(self.ids.top, has_sort && sort == Sort::Top);
    }

    /// Says the state of everything again (1.3).
    fn refresh<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let theme = *ui.theme();
        let cut = self.cut_titles(ui, &theme);
        let cut = |title: &str| cut.contains(title);
        self.show_groups(ui, &theme, &cut);
        self.show_posts(ui);
        self.show_sorts(ui);
        self.show_reading(ui);
        self.status_line(ui);
        self.sync_menus(ui);
        // And to the page that's showing, whose bars carry the same commands (1.13).
        self.show_page(ui);
        let title = self.title(ui);
        let _ = ui.set_title(&title);
    }

    /// Says to the menu bar what is and isn't to be used now (1.9). A line that has
    /// nothing to act on is drawn so rather than doing nothing when used. The Group menu
    /// is rebuilt only when the word for it changes, because rebuilding it would close a
    /// menu a person has open.
    fn sync_menus<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let target = self.view().and_then(View::target);
        let wanted = menus::Labels {
            subscribed: target
                .as_ref()
                .is_some_and(|target| self.model.groups.subscribed(target.name())),
            read: self.marked().is_some_and(|id| self.model.read.is_read(id)),
        };
        let bar = self.ids.menu;
        if wanted != self.menu_labels {
            // Only the menus with a line whose name depends on the state are rebuilt.
            for menu in [Menu::Group, Menu::Post] {
                let at = keys::MENUS
                    .iter()
                    .position(|at| *at == menu)
                    .unwrap_or_default();
                let Some(bar) = bar else { continue };
                ui.update(bar, |bar, cx| {
                    bar.set_entries(cx, at, menus::entries(menu, wanted))
                });
            }
            self.menu_labels = wanted;
        }
        let open = self.open_state();
        if let Some(bar) = bar {
            menus::sync(ui, bar, &open);
        }
        // The same state, said to the toolbar: a button is usable exactly when the line
        // in the menu that does the same thing is (1.3, 1.9).
        for tool in self.tools.clone() {
            ui.set_enabled(tool.id, menus::allowed(tool.command, &open));
        }
        // The accounts are what the server said, and the only menu line that is (1.11).
        // Said only when they change, because a menu a person is reading isn't closed on
        // them by an answer arriving. A small window asks for them when its menu is
        // opened instead, which is as current and needs nothing kept up to date (1.13).
        let accounts = (
            self.model.groups.accounts.clone(),
            self.model.groups.chosen(),
        );
        if accounts != self.menu_accounts {
            let (names, chosen) = accounts.clone();
            let signed_in = self.model.groups.signed_in;
            if let Some(bar) = bar {
                ui.update(bar, |bar, cx| {
                    bar.set_submenu(
                        cx,
                        keys::ACCOUNT_FIRST,
                        menus::accounts(&names, chosen, signed_in),
                    )
                });
            }
            self.menu_accounts = accounts;
        }
    }

    fn show_groups<B: Backend>(
        &mut self,
        ui: &mut Ui<B>,
        theme: &Theme,
        cut: &dyn Fn(&str) -> bool,
    ) {
        let rows = match &self.groups_error {
            Some(why) => rows::failed(why, ui.intl()),
            None => {
                let ctx = rows::Ctx {
                    read: &self.model.read,
                    now: self.now,
                    intl: ui.intl(),
                    theme,
                    cut,
                };
                let unread = self.unread();
                rows::groups(&self.model.groups, &unread, &ctx)
            }
        };
        self.targets = rows.iter().map(|row| rows::target(&row.key)).collect();
        let selected = self.view().and_then(View::target).as_ref().map(rows::key);
        ui.update(self.ids.groups, |pane, cx| {
            pane.set_rows(cx, rows);
            if let Some(key) = selected {
                pane.select_key(&key);
            }
        });
    }

    fn show_posts<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let theme = *ui.theme();
        let cut = self.cut_titles(ui, &theme);
        let cut = |title: &str| cut.contains(title);
        let ctx = rows::Ctx {
            read: &self.model.read,
            now: self.now,
            intl: ui.intl(),
            theme: &theme,
            cut: &cut,
        };
        let here = self.open_id().map(str::to_string);
        let Some(list) = self.model.list.as_ref() else {
            ui.update(self.ids.posts, |pane, cx| {
                pane.set_rows(cx, Vec::new());
                pane.clear_selection();
            });
            return;
        };
        let rows = rows::posts(list, here.as_deref(), &ctx);
        let selected = list
            .selected_row(&self.model.read, here.as_deref())
            .and_then(|at| rows.get(at))
            .map(|row| row.key.clone());
        ui.update(self.ids.posts, |pane, cx| {
            pane.set_rows(cx, rows);
            match selected {
                Some(key) => pane.select_key(&key),
                None => pane.clear_selection(),
            }
        });
    }

    /// The reading pane (1.6): the post and its comments, or the words that say there's
    /// nothing to read.
    /// What the reading pane shows (1.6): a thread's words as sections. `thread` is the
    /// one being read, or a copy of it with every comment open, which is what Find in
    /// Thread looks through so a match inside a collapsed comment isn't missed (1.9).
    ///
    /// This is an associated function rather than a method because it reads the model and
    /// the picture cache while the thread being looked at is a borrow out of that same
    /// model.
    fn sections_of<B: Backend>(
        cache: &mut picture::Cache,
        model: &Model,
        now: Option<i64>,
        reading: AnyId,
        ui: &mut Ui<B>,
        thread: &model::Thread,
    ) -> Vec<Section> {
        let theme = *ui.theme();
        // How wide the reading pane's text is, which is what a picture is scaled to fit and
        // what the room kept for one that hasn't arrived is measured against (1.7). Before
        // the first frame there's nothing to measure, so the width the text is kept to is
        // asked for instead.
        let measured = ui
            .describe()
            .iter()
            .find(|info| info.id == reading)
            .map(|info| info.rect.w);
        let cut = Self::cut_links(ui, thread, &theme, measured);
        let cut = |address: &str| {
            cut.get(address)
                .cloned()
                .unwrap_or_else(|| address.to_string())
        };
        let text_width = measured
            .unwrap_or_else(|| em_width(&theme))
            .min(em_width(&theme))
            .saturating_sub(2 * thread_doc::PADDING);
        let pictures = &model.pictures;
        let spoilers = &model.spoilers;
        // What's already decoded for this post, looked up once: the document only reads
        // what's here, and the pictures being shown are the last to leave the cache (1.7).
        let mut kept = BTreeMap::new();
        for offered in thread.post.media.shown() {
            if let Some(address) = offered.preview
                && let Some(picture) = cache.get(&address.src)
            {
                kept.insert(address.src.clone(), picture);
            }
        }
        let ctx = thread_doc::Ctx {
            read: &model.read,
            now,
            intl: ui.intl(),
            theme: &theme,
            cut: &cut,
            text_width,
            media: thread_doc::Media {
                asked: pictures,
                decoded: &kept,
            },
            spoilers,
        };
        thread_doc::sections(thread, &ctx)
    }

    fn show_reading<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let theme = *ui.theme();
        let Some(thread) = self.model.thread.as_ref() else {
            self.visible.clear();
            let said = ui.intl().format(&m::read_none());
            let block = Block {
                color: Some(theme.detail_ink),
                align: Align::Center,
                ..Block::plain(said)
            };
            ui.update(self.ids.reading, |document, _| {
                document.set_sections(vec![Section {
                    key: String::from(thread_doc::none_key()),
                    blocks: vec![block],
                }])
            });
            return;
        };
        let pictures = &self.model.pictures;
        let sections = Self::sections_of(
            &mut self.cache,
            &self.model,
            self.now,
            self.ids.reading.into(),
            ui,
            thread,
        );
        let id = thread.post.id.clone();
        // A picture is fetched for the post being read, and for nothing else (1.7).
        let wanted = first_picture(&thread.post, pictures);
        // What `J` and `K` move along is what's on the page, in its order (1.6).
        self.visible = rows_of_comments(&sections);
        if let Some(address) = wanted {
            // Once each: what's on its way, or came, or failed, isn't asked for again.
            if self.model.pictures.ask(&address) {
                self.ask(Request::Picture { url: address });
            }
        }
        ui.update(self.ids.reading, |document, _| {
            document.set_sections(sections)
        });
        // A thread that was left somewhere comes back there (1.6).
        if self.to_restore.as_deref() == Some(id.as_str()) {
            self.to_restore = None;
            if let Some(place) = self.places.get(&id) {
                let place = place.clone();
                ui.update(self.ids.reading, |document, cx| {
                    document.scroll_to_place(cx, &place)
                });
            }
        }
    }

    /// The titles the post list would have to cut (1.5's tooltip). The list cuts a title
    /// at its own width, less its marks and its trailing age; this asks the same question
    /// of the same width, so a tooltip is offered only where it would say something the
    /// row couldn't.
    fn cut_titles<B: Backend>(&self, ui: &mut Ui<B>, theme: &Theme) -> BTreeSet<String> {
        let mut cut = BTreeSet::new();
        let Some(width) = self.pane_width(ui, self.ids.posts.into()) else {
            return cut;
        };
        let room = width.saturating_sub(ROW_INSET);
        if room < 40 {
            return cut;
        }
        let style = text_style(theme);
        let text = ui.text_system();
        let posts = self
            .model
            .list
            .as_ref()
            .map(|list| list.posts.as_slice())
            .unwrap_or(&[]);
        for post in posts {
            // The same text the list draws, got the same way it gets it.
            let said = clean::display(&post.title);
            if text.layout(&said, &style, Some(room * 4)).lines() > TITLE_LINES {
                cut.insert(post.title.clone());
            }
        }
        cut
    }

    /// The addresses of what's open, cut to the reading pane's width (1.6). The window is
    /// the only thing that knows that width, so it answers the question the reading pane
    /// asks; what's copied stays the whole address.
    fn cut_links<B: Backend>(
        ui: &mut Ui<B>,
        thread: &model::Thread,
        theme: &Theme,
        width: Option<u32>,
    ) -> BTreeMap<String, String> {
        let mut cut = BTreeMap::new();
        let Some(url) = thread.post.url.as_deref() else {
            return cut;
        };
        let Some(width) = width else { return cut };
        let room = width.saturating_sub(2 * thread_doc::PADDING + ROW_INSET);
        let label = ui.intl().format(&m::head_link());
        let room = room.saturating_sub(label.len() as u32 + 1);
        if room < 20 {
            return cut;
        }
        let style = text_style(theme);
        let text = ui.text_system();
        if let Some(said) = cut_middle(url, room, &style, text) {
            cut.insert(url.to_string(), said);
        }
        cut
    }

    /// How wide a control is, as the last frame laid it out. Before the first there is
    /// nothing to measure against, and no title is known to be cut.
    fn pane_size<B: Backend>(&self, ui: &mut Ui<B>, pane: AnyId) -> Option<(u32, u32)> {
        ui.describe()
            .iter()
            .find(|info| info.id == pane)
            .map(|info| (info.rect.w, info.rect.h))
    }

    fn pane_width<B: Backend>(&self, ui: &mut Ui<B>, pane: AnyId) -> Option<u32> {
        ui.describe()
            .iter()
            .find(|info| info.id == pane)
            .map(|info| info.rect.w)
            .filter(|width| *width > 0)
    }

    /// Where in the window a point inside a control is, for a menu that opens there.
    fn where_in<B: Backend>(&self, ui: &mut Ui<B>, control: AnyId, at: (i32, i32)) -> (i32, i32) {
        ui.describe()
            .iter()
            .find(|info| info.id == control)
            .map(|info| (info.rect.x + at.0, info.rect.y + at.1))
            .unwrap_or((at.0, at.1))
    }

    /// The status line (1.3): what's in the list, or what is loading, or the last thing
    /// that went wrong, held there until an action succeeds (1.11).
    fn status_line<B: Backend>(&self, ui: &mut Ui<B>) {
        let group = self.group_name(ui.intl());
        let list = self.model.list.as_ref();
        let state = list.map(|list| &list.state);
        // A list on its way and nothing to show yet say the same thing (1.3).
        let loading = matches!(state, Some(model::State::Loading | model::State::More))
            || (list.is_none() && !self.asking.is_empty());
        let words = match state {
            Some(model::State::Failed(why)) => rows::words(why, ui.intl()),
            _ if loading => ui.intl().format(&m::status_loading(group)),
            _ => match (&self.error, &self.notice) {
                (Some(why), _) => rows::words(why, ui.intl()),
                (None, Some(said)) => alloc::borrow::ToOwned::to_owned(said),
                (None, None) => {
                    let intl = ui.intl();
                    let posts = list.map(|list| list.posts.as_slice()).unwrap_or(&[]);
                    match list.map(|list| &list.view) {
                        // A search says what it was for and how many it found (1.10);
                        // a group says how many are there and how many are unread.
                        Some(View::Search { query, .. }) => {
                            intl.format(&m::search_status(query, posts.len() as i64))
                        }
                        _ => {
                            let unread = posts
                                .iter()
                                .filter(|post| !self.model.read.is_read(&post.id))
                                .count();
                            intl.format(&m::status_count(
                                group.clone(),
                                intl.format(&m::status_posts(posts.len() as i64)),
                                intl.format(&m::status_unread(unread as i64)),
                            ))
                        }
                    }
                }
            },
        };
        let words = words.to_string();
        ui.update(self.ids.status, |line, _| line.set_plain(&words));
        // A small window has no status line (1.13). What went wrong is said under its
        // top bar instead, with the one thing to do about it; what a status line would
        // have said about how many posts there are has no place there and is not said.
        if let Some(own) = &self.small {
            let wrong = matches!(state, Some(model::State::Failed(_))) || self.error.is_some();
            // Try again answers a list or a group list that came back wrong, and nothing
            // else: a write that was refused isn't the same thing as a network that was.
            let again =
                matches!(state, Some(model::State::Failed(_))) || self.groups_error.is_some();
            let (line, said, retry) = (own.line, own.words, own.retry);
            ui.set_visible(line, wrong);
            ui.update(said, |line, _| line.set_plain(words));
            ui.set_visible(retry, again);
        }
    }

    /// Something the status line is to say that isn't an error (1.6). The next thing
    /// that works takes it back.
    fn say<B: Backend>(&mut self, ui: &mut Ui<B>, said: String) {
        self.notice = Some(said);
        self.status_line(ui);
    }

    /// The window's title: the group, then the program (1.3).
    fn title<B: Backend>(&self, ui: &mut Ui<B>) -> String {
        let group = self.group_name(ui.intl());
        ui.intl().format(&m::window_title(group))
    }

    /// What the window is looking at, as the title and the status line say it. The two
    /// places every account has are named as the rows are named, never by what qoi
    /// calls them; every other group is named as Reddit spells it (1.3, 1.4).
    fn group_name(&self, intl: &oscar_intl::Intl) -> String {
        match self.view() {
            Some(View::Group { name, .. }) | Some(View::User { name, .. }) => {
                rows::display(name, intl)
            }
            Some(View::Search { query, .. }) => query.clone(),
            None => String::new(),
        }
    }

    /// Records an ask so that its answer can be recognised, and queues it for the thread.
    fn ask(&mut self, request: Request) {
        self.asking_for(Some(request));
    }

    fn asking_for(&mut self, asking: Option<Request>) {
        let Some(request) = asking else { return };
        let id = self.next_id;
        self.next_id += 1;
        let generation = self.generation_for(&request);
        self.asking.insert(id, request.clone());
        self.out.push_back(Job {
            id,
            generation,
            request,
        });
    }

    /// The generation a request belongs to: the one the pane that asked for it carries
    /// (2.4). What comes back is matched against it, so an answer to a list or a thread
    /// the user has left changes nothing. What the groups pane asks for has no generation
    /// of its own, and isn't dropped by one.
    fn generation_for(&self, request: &Request) -> u64 {
        match request {
            // Every list is asked for by the generation of the list that's showing,
            // whether it's a group's, a person's or a search's (1.5, 1.10).
            Request::Listing { .. } | Request::User { .. } | Request::Search { .. } => {
                self.model.list.as_ref().map_or(0, |list| list.generation)
            }
            Request::Comments { .. } | Request::More { .. } => self
                .model
                .thread
                .as_ref()
                .map_or(0, |thread| thread.generation),
            _ => 0,
        }
    }
}

/// The words a sort is named with.
fn named(intl: &Intl, sort: CommentSort) -> String {
    intl.format(&thread_doc::words(sort))
}

/// A menu label that says its words and nothing else: a menu takes an `&` as the mark on
/// the letter that opens it, so one that is part of a word is said twice.
fn marked(words: &str) -> String {
    words.replace('&', "&&")
}

/// An address too long for the line, cut in the middle so that the host at the front and
/// the end of it both stay (1.6). The same shape the toolkit cuts a line with, asked of
/// the text system the reading pane draws with, and cut only between graphemes. Nothing
/// when the address fits as it is.
fn cut_middle(address: &str, room: u32, style: &Style, text: &mut TextSystem) -> Option<String> {
    let edges = graphemes(address);
    let whole = edges.len().saturating_sub(1);
    if whole < 3 || text.layout(address, style, None).width() <= room {
        return None;
    }
    // Fewer graphemes each end until what's left fits. The front is kept longer, since
    // that's the part that says where the address is.
    let mut best = None;
    let (mut keep, mut high) = (0, whole);
    while keep < high {
        let middle = keep + (high - keep).div_ceil(2);
        let said = piece(address, &edges, middle);
        if text.layout(&said, style, None).width() <= room {
            keep = middle;
            best = Some(said);
        } else {
            high = middle - 1;
        }
    }
    // A window too narrow for anything still shows what it leads to.
    Some(best.unwrap_or_else(|| piece(address, &edges, 2)))
}

/// Where one grapheme of `text` ends and the next begins, by byte.
fn graphemes(text: &str) -> Vec<usize> {
    let mut edges = vec![0];
    let mut at = 0;
    while at < text.len() {
        let next = clean::next_grapheme(text, at);
        if next <= at {
            break;
        }
        edges.push(next);
        at = next;
    }
    edges
}

/// The first and last `keep` graphemes of `text`, with an ellipsis where the rest was.
fn piece(text: &str, edges: &[usize], keep: usize) -> String {
    let head = keep.div_ceil(2).min(edges.len() - 1);
    let tail = (keep / 2).min(edges.len() - 1);
    format!(
        "{}\u{2026}{}",
        &text[..edges[head]],
        &text[edges[edges.len() - 1 - tail]..]
    )
}

/// A line of the reading pane is 68 em at most (1.6).
fn em_width(theme: &Theme) -> u32 {
    EM_WIDTH * theme.text_size
}

/// The text a title or an address is set in.
fn text_style(theme: &Theme) -> Style<'_> {
    Style {
        size: theme.text_size,
        family: Family::Sans,
        ..Default::default()
    }
}

/// The picture to fetch for a post being read: the first one it offers, and not that
/// either while it's marked and a person hasn't asked yet (1.7).
fn first_picture(post: &api::Post, pictures: &model::Pictures) -> Option<String> {
    if post.over18 && !pictures.revealed(&post.id) {
        return None;
    }
    post.media
        .shown()
        .into_iter()
        .next()?
        .preview
        .map(|preview| preview.src.clone())
}

/// The comments in the order the reading pane shows them, from the rows it made. A
/// collapsed comment's line is there and its replies aren't, which is what `J` and `K`
/// are asked to respect (1.6).
fn rows_of_comments(sections: &[Section]) -> Vec<String> {
    let mut out = Vec::new();
    for section in sections {
        for block in &section.blocks {
            let Some(row) = block.row.as_ref() else {
                continue;
            };
            if row.key.starts_with("t1_") {
                out.push(row.key.clone());
            }
        }
    }
    out
}

/// A post's full name, which is what the list and the read marks are keyed by.
fn full(link: &str) -> String {
    if link.starts_with("t3_") {
        return link.to_string();
    }
    format!("t3_{link}")
}

/// Over what period Top counts (1.5), in the order the row shows them.
fn ranges(intl: &Intl) -> Vec<(Top, String)> {
    [
        (Top::Hour, m::top_hour()),
        (Top::Day, m::top_day()),
        (Top::Week, m::top_week()),
        (Top::Month, m::top_month()),
        (Top::Year, m::top_year()),
        (Top::All, m::top_all()),
    ]
    .into_iter()
    .map(|(t, words)| (t, intl.format(&words)))
    .collect()
}

/// Where the window can be (1.9). A place is one of the two things a person can be at
/// here: a list — a group, a person, what a search found — or a thread in one. Go to
/// Group says one of these from what a person typed, and the history is a list of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    List(View),
    /// A thread, by where it is: the group it's in and its own id. That's what its
    /// address says, and what the list says, and so the one thing that can be asked for.
    Thread {
        group: String,
        link: String,
    },
}

/// The places the window has been, with a pointer at the one it's at (1.9). Alt-Left and
/// Alt-Right move the pointer; choosing something new is what adds to the end, and it
/// drops what was ahead — going back and then somewhere else doesn't keep the branch
/// that was left.
#[derive(Default)]
struct History {
    visits: Vec<Place>,
    /// Which of them is where the window is now.
    at: usize,
}

impl History {
    /// That the person went somewhere new (1.9). The same place twice in a row is one
    /// visit: reading the same post twice isn't two places.
    fn visit(&mut self, place: Place) {
        if self.visits.last() == Some(&place) {
            return;
        }
        self.visits.truncate(self.at + 1);
        self.visits.push(place);
        self.at = self.visits.len() - 1;
    }

    /// The place before this one, and the pointer moves there. Nothing is the first's
    /// before: back from where you started stays where you started (1.9).
    fn back(&mut self) -> Option<Place> {
        if self.at == 0 {
            return None;
        }
        self.at -= 1;
        self.visits.get(self.at).cloned()
    }

    /// The place after this one, if there was one ahead.
    fn forward(&mut self) -> Option<Place> {
        let next = self.visits.get(self.at + 1).cloned()?;
        self.at += 1;
        Some(next)
    }
}
