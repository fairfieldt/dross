//! The window: the groups pane, the post list, the reading pane, and what is said about
//! them (1.3).
//!
//! Nothing here holds a socket or a clock of its own. An event becomes a call on
//! [`model`], and an answer becomes rows and sections. What the network is asked for is
//! collected by [`App::take_jobs`] for the program to carry, and comes back through
//! [`App::news`]; the words all come from `locale/en.mf2`.

use crate::{
    api, external, m,
    model::{self, Model, Target, View},
    net::Job,
    reddit::{self, Link},
    request::{Answer, CommentSort, Failure, Reply, Request, Sort, Top},
    rows, thread_doc,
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
        Activated, Block, Column, Document, DocumentPlace, Frame, Label, List as Pane, MenuEntry,
        MenuItem, Row, Scroll, Section, Select, Split, open_context_menu,
    },
};

pub mod picture;

/// As 1.3 draws it.
pub const WIDTH: u32 = 960;
pub const HEIGHT: u32 = 680;
/// The smallest the user can make it.
pub const MIN_WIDTH: u32 = 640;
pub const MIN_HEIGHT: u32 = 420;

/// The groups pane's width to start, and what its bar leaves it (1.3).
const GROUPS_WIDTH: u32 = 170;
const GROUPS_LEAST: u32 = 120;
const GROUPS_MOST: u32 = 320;
/// The post list starts 220 px tall, over the reading pane (1.3).
const LIST_HEIGHT: u32 = 220;
/// The row above the list, the status line, and the room between them: what the window
/// spends before the list and the reading pane divide the rest (1.3). The bar is where a
/// person corrects the estimate.
const CHROME: u32 = 90;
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
/// The command number the first item of the sort menu carries; the rest follow the order
/// 1.6 names them in. A window's own menu, and the test of one, ask by these.
pub const SORT_FIRST: u32 = 0x2000;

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
    ids: Ids,
    pub closed: bool,
}

struct Ids {
    groups: Id<Pane>,
    posts: Id<Pane>,
    reading: Id<Document>,
    reading_scroll: Id<Scroll>,
    sorts: Id<Row>,
    sort: Id<Select>,
    top: Id<Select>,
    status: Id<Label>,
}

impl App {
    /// The window: groups on the left, the sort row and the posts over the reading pane
    /// on the right, and a line at the bottom saying what state they're in (1.3).
    /// `height` is what the window opens at, which is where the list's 220 px come from.
    pub fn build<B: Backend>(ui: &mut Ui<B>, height: u32) -> Self {
        let body = ui.add(ui.root(), Column::new().padding(6).gap(6));
        ui.set_flex(body, 1);
        let panes = ui.add(
            body,
            Split::side_by_side(GROUPS_WIDTH)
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
        let sort = ui.add(
            sorts,
            Select::new(m::sort(), Vec::new()).width_between(90, 180),
        );
        let top = ui.add(
            sorts,
            Select::new(m::top_all(), Vec::new()).width_between(90, 180),
        );
        ui.set_visible(sorts, false);
        // The list over the reading pane (1.3). The bar's first place is where the list
        // is the height 1.3 starts it at.
        let parts = ui.add(
            side,
            Split::new(height.saturating_sub(LIST_HEIGHT + CHROME)).limits(READING_LEAST, u32::MAX),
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

        let read_frame = ui.add(parts, Frame::sunken());
        let reading_scroll = ui.add(read_frame, Scroll::new());
        let reading = ui.add(
            reading_scroll,
            Document::new()
                .padding(thread_doc::PADDING)
                .most_width(em_width(ui.theme())),
        );

        let status = ui.add(body, Label::plain("").truncate(Truncate::End));
        ui.focus(groups);

        let mut app = Self {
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
            ids: Ids {
                groups,
                posts,
                reading,
                reading_scroll,
                sorts,
                sort,
                top,
                status,
            },
            closed: false,
        };
        app.refresh(ui);
        app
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

    /// What to ask at start: who is signed in, and what they read (1.4).
    pub fn start(&mut self) {
        self.ask(Request::Me);
        self.ask(Request::Subs);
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
        match event {
            Event::CloseRequested => self.closed = true,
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
            // The arrows move the selection without loading (1.5).
            Event::RowChosen(id, row)
                if id == self.ids.posts && !self.by_key(ui, self.ids.posts) =>
            {
                let key = self.key_of(ui, self.ids.posts, row);
                self.select(ui, key.as_deref());
            }
            // Enter, a click: the post is opened (1.5).
            Event::RowActivated(id, row) if id == self.ids.posts => {
                let key = self.key_of(ui, self.ids.posts, row);
                match key.as_deref() {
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
            Event::RowChosen(id, at) if id == self.ids.sort => {
                let chosen = self.offered(ui.intl()).get(at).map(|(sort, _)| *sort);
                if let Some(sort) = chosen {
                    let t = self.view().and_then(|view| match view {
                        View::Group { t, .. } => Some(*t),
                        _ => None,
                    });
                    if let (Some(list), Some(t)) = (self.model.list.as_mut(), t) {
                        let asking = list.set_sort(sort, t);
                        self.asking_for(asking);
                        self.refresh(ui);
                    }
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
            Event::Command(command) => self.sort_menu(ui, command),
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
        let groups_lane = matches!(
            asked,
            Request::Me | Request::Accounts | Request::Subs | Request::SelectAccount { .. }
        );
        let failed = matches!(reply.answer, Answer::Failed(_));
        if groups_lane {
            // The groups pane is asked for by two requests at once and has no generation
            // of its own, so its answer is taken here and not by the model (1.4).
            match reply.answer {
                Answer::Me(who) => self.model.groups.signed_in(who.signed_in()),
                Answer::Accounts(list) => {
                    self.model.groups.signed_in(!list.names.is_empty());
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
                self.open_first(ui);
            }
            self.refresh(ui);
            return;
        }
        // Everything else is the model's to route: which pane it is for, and whether the
        // generation says the user has moved on (2.4).
        // `closed` says the answer was for a thread the user has left; the model took
        // nothing from it, so there is nothing here to undo (2.4).
        let changed = self.model.got(&reply);
        if !failed {
            self.error = None;
            self.failed_at = None;
            self.notice = None;
        } else if let Answer::Failed(why) = &reply.answer {
            self.error = Some(why.clone());
            self.failed_at = self.now;
        }
        if changed.list {
            self.show_sorts(ui);
        }
        if changed.thread || changed.list || changed.groups {
            self.refresh(ui);
        } else {
            self.status_line(ui);
        }
    }

    /// The single keys (1.9). They work when a list or the reading pane has focus, which
    /// is what `Event::UnhandledKey` says: no control wanted the key.
    fn key<B: Backend>(&mut self, ui: &mut Ui<B>, key: Key, mods: Mods) {
        let shift = mods.has(Mods::SHIFT);
        match key {
            // Reading on (1.6): a page less two lines, and at the bottom the next
            // unread post.
            Key::Character(' ') if !shift => self.read_on(ui),
            // Shift-Space and `B` go back up a page (1.6). Plain Space was the arm
            // above, so what reaches here is Shift-Space or the letter.
            Key::Character(' ' | 'b') => {
                ui.update(self.ids.reading_scroll, |scroll, cx| scroll.page(cx, -1));
            }
            Key::Character('n') if shift => self.next_unread(ui),
            Key::Character('n') => self.step_post(ui, 1),
            Key::Character('p') => self.step_post(ui, -1),
            Key::Character('j') => self.step_comment(ui, 1),
            Key::Character('k') => self.step_comment(ui, -1),
            Key::Character('c') if !shift => {
                if let Some(id) = self.current().map(str::to_string) {
                    self.collapse(ui, &id);
                }
            }
            _ => {}
        }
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
        if self.open_id() == Some(id) || self.model.list.as_ref().is_none_or(|list| !list.has(id)) {
            return;
        }
        // The list comes to it as a click would have: what's open is what's selected (1.5).
        self.select_id(ui, id);
        self.leave_reading(ui);
        if let Some(known) = self.memory.get(id).cloned() {
            self.model.thread = Some(known);
            self.to_restore = Some(id.to_string());
            self.refresh(ui);
            return;
        }
        let post = self
            .model
            .list
            .as_ref()
            .and_then(|list| list.posts.iter().find(|post| post.id == id).cloned());
        let Some(post) = post else { return };
        // Without a clock there's no time to mark it read at; nothing is then new, which
        // is what a window that says no ages does (2.5).
        let at = self.now.unwrap_or(i64::MAX);
        let asking = self.model.open_post(&post, at, CommentSort::Best);
        self.to_restore = Some(id.to_string());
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
        let asking = self.model.open(&target);
        self.asking_for(asking);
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
        let asking = self.model.open(&target);
        self.asking_for(asking);
        self.status_line(ui);
    }

    /// Trying again (1.11). It is always the user's choice; Rag retried nothing to get
    /// here. A `retry_after` is waited out here, not by asking twice.
    fn retry_list<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if self.waiting() {
            return;
        }
        let view = self.view().cloned();
        let asking = match view {
            Some(view) => match view.target() {
                Some(target) => self.model.open(&target),
                None => self.model.search(view),
            },
            None => None,
        };
        self.asking_for(asking);
        self.refresh(ui);
    }

    /// The same for the groups pane, which is asked for by two requests at once.
    fn retry_groups<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if self.waiting() {
            return;
        }
        self.groups_error = None;
        self.ask(Request::Me);
        self.ask(Request::Subs);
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
        let has_sort = matches!(self.view(), Some(View::Group { .. }));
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
        let title = self.title(ui);
        let _ = ui.set_title(&title);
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
        let cut = self.cut_links(ui, thread, &theme);
        let cut = |address: &str| {
            cut.get(address)
                .cloned()
                .unwrap_or_else(|| address.to_string())
        };
        // How wide the reading pane's text is, which is what a picture is scaled to fit and
        // what the room kept for one that hasn't arrived is measured against (1.7). Before
        // the first frame there's nothing to measure, so the width the text is kept to is
        // asked for instead.
        let text_width = self
            .pane_width(ui, self.ids.reading.into())
            .unwrap_or_else(|| em_width(&theme))
            .min(em_width(&theme))
            .saturating_sub(2 * thread_doc::PADDING);
        let pictures = &self.model.pictures;
        let spoilers = &self.model.spoilers;
        // What's already decoded for this post, looked up once: the document only reads
        // what's here, and the pictures being shown are the last to leave the cache (1.7).
        let mut kept = BTreeMap::new();
        for offered in thread.post.media.shown() {
            if let Some(address) = offered.preview
                && let Some(picture) = self.cache.get(&address.src)
            {
                kept.insert(address.src.clone(), picture);
            }
        }
        let ctx = thread_doc::Ctx {
            read: &self.model.read,
            now: self.now,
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
        let sections = thread_doc::sections(thread, &ctx);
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
        &self,
        ui: &mut Ui<B>,
        thread: &model::Thread,
        theme: &Theme,
    ) -> BTreeMap<String, String> {
        let mut cut = BTreeMap::new();
        let Some(url) = thread.post.url.as_deref() else {
            return cut;
        };
        let Some(width) = self.pane_width(ui, self.ids.reading.into()) else {
            return cut;
        };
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
        let group = self.group_name();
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
            },
        };
        let words = words.to_string();
        ui.update(self.ids.status, |line, _| line.set_plain(words));
    }

    /// Something the status line is to say that isn't an error (1.6). The next thing
    /// that works takes it back.
    fn say<B: Backend>(&mut self, ui: &mut Ui<B>, said: String) {
        self.notice = Some(said);
        self.status_line(ui);
    }

    /// The window's title: the group, then the program (1.3).
    fn title<B: Backend>(&self, ui: &mut Ui<B>) -> String {
        ui.intl().format(&m::window_title(self.group_name()))
    }

    /// What the window is looking at, as the title and the status line say it.
    fn group_name(&self) -> String {
        match self.view() {
            Some(View::Group { name, .. }) | Some(View::User { name, .. }) => name.clone(),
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
            Request::Listing { .. } => self.model.list.as_ref().map_or(0, |list| list.generation),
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
