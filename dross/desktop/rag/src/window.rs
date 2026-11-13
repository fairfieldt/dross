//! The window: the groups pane, the post list, and what is said about them (1.3).
//!
//! Nothing here holds a socket or a clock of its own. An event becomes a call on
//! [`model`], and an answer becomes rows. What the network is asked for is collected by
//! [`App::take_jobs`] for the program to carry, and comes back through [`App::news`];
//! the words all come from `locale/en.mf2`.

use crate::{
    m,
    model::{self, Groups, List, Target, View},
    net::Job,
    read::Read,
    request::{Answer, Failure, Reply, Request, Sort, Top},
    rows,
};
use alloc::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    string::{String, ToString},
    vec::Vec,
};
use oscar_intl::Intl;
use oscar_text::{Family, Style, Truncate, clean};
use oscar_ui::{
    AnyId, Backend, Event, Id, Theme, Ui,
    widgets::{Column, Frame, Label, List as Pane, Row, Scroll, Select, Split},
};

/// As 1.3 draws it.
pub const WIDTH: u32 = 960;
pub const HEIGHT: u32 = 680;
/// The smallest the user can make it.
pub const MIN_WIDTH: u32 = 640;
pub const MIN_HEIGHT: u32 = 420;

/// The groups pane, and the post list over the reading pane, until the bars are moved.
const GROUPS_WIDTH: u32 = 170;
const GROUPS_LEAST: u32 = 120;
const GROUPS_MOST: u32 = 320;
/// What a row's own marks and its trailing age take off a title (1.5). `List` uses the
/// same room when it cuts one; asking it the same question is what says whether a
/// tooltip would add anything.
const ROW_INSET: u32 = 34;
/// A title is shown over two lines (1.5). More than that means it was cut.
const TITLE_LINES: usize = 2;

/// The window's state and its controls.
pub struct App {
    groups: Groups,
    list: List,
    read: Read,
    /// The post in the reading pane. Nothing else marks a post read (1.5), and the
    /// reading pane itself is the next milestone.
    open: Option<String>,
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
    ids: Ids,
    pub closed: bool,
}

struct Ids {
    groups: Id<Pane>,
    posts: Id<Pane>,
    sorts: Id<Row>,
    sort: Id<Select>,
    top: Id<Select>,
    status: Id<Label>,
}

impl App {
    /// The window: groups on the left, the sort row and the posts on the right, and a
    /// line at the bottom saying what state they're in (1.3).
    pub fn build<B: Backend>(ui: &mut Ui<B>) -> Self {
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
        let list_frame = ui.add(side, Frame::sunken());
        ui.set_flex(list_frame, 1);
        let list_scroll = ui.add(list_frame, Scroll::new());
        let posts = ui.add(
            list_scroll,
            // J and K and the rest belong to the window, not to finding a row by its
            // first letter (1.9).
            Pane::new().label(m::list_posts()).without_type_ahead(),
        );

        let status = ui.add(body, Label::plain("").truncate(Truncate::End));
        ui.focus(groups);

        let mut app = Self {
            groups: Groups::default(),
            // Where the list looks before anything is known says nothing: it is replaced
            // by the first answer (1.4), and asks for nothing on its own.
            list: List::new(
                View::Group {
                    name: String::new(),
                    sort: Sort::Hot,
                    t: Top::All,
                },
                0,
            ),
            read: Read::default(),
            open: None,
            now: None,
            asking: BTreeMap::new(),
            groups_error: None,
            error: None,
            failed_at: None,
            out: VecDeque::new(),
            next_id: 1 << 48,
            targets: Vec::new(),
            shown_sort: None,
            opened: false,
            ids: Ids {
                groups,
                posts,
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
            Event::RowChosen(id, row)
                if id == self.ids.posts && !self.by_key(ui, self.ids.posts) =>
            {
                let key = self.key_of(ui, self.ids.posts, row);
                self.select(ui, key.as_deref());
            }
            Event::RowActivated(id, row) if id == self.ids.posts => {
                let key = self.key_of(ui, self.ids.posts, row);
                match key.as_deref() {
                    Some("load-more") => {
                        let asking = self.list.more();
                        self.asking_for(asking);
                        self.status_line(ui);
                    }
                    Some("try-again") => self.retry_list(ui),
                    _ => self.select(ui, key.as_deref()),
                }
            }
            Event::RowChosen(id, at) if id == self.ids.sort => {
                let chosen = self.offered(ui.intl()).get(at).map(|(sort, _)| *sort);
                if let Some(sort) = chosen {
                    let t = self.list.view.sort().1;
                    let asking = self.list.set_sort(sort, t);
                    self.asking_for(asking);
                    self.refresh(ui);
                }
            }
            Event::RowChosen(id, at) if id == self.ids.top => {
                let chosen = ranges(ui.intl()).get(at).map(|(t, _)| *t);
                if let Some(t) = chosen {
                    let sort = self.list.view.sort().0;
                    let asking = self.list.set_sort(sort, t);
                    self.asking_for(asking);
                    self.refresh(ui);
                }
            }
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
        let groups_lane = matches!(
            asked,
            Request::Me | Request::Accounts | Request::Subs | Request::SelectAccount { .. }
        );
        let failed = matches!(reply.answer, Answer::Failed(_));
        match reply.answer {
            Answer::Me(who) => self.groups.signed_in(who.signed_in()),
            Answer::Accounts(list) => self.groups.signed_in(!list.names.is_empty()),
            Answer::Subs(names) => self.groups.set_subscribed(names),
            Answer::Listing(page) => {
                self.list.got(reply.generation, &page);
            }
            Answer::Failed(why) => {
                if groups_lane {
                    self.groups_error = Some(why.clone());
                } else {
                    self.list.failed(reply.generation, &why);
                }
                // What went wrong is the status line's to say, and stays said until
                // something else succeeds (1.11).
                self.error = Some(why);
                self.failed_at = self.now;
            }
            // Nothing else is asked for yet: the reading pane, the pictures and the
            // writes are the milestones after this one.
            _ => {}
        }
        if !failed {
            self.error = None;
            self.failed_at = None;
            if groups_lane {
                self.groups_error = None;
            }
        }
        // What the groups should be is only known from an answer that came. A pane that
        // failed says so in its own place; nothing is opened on a guess (1.4, 1.11).
        if groups_lane && !failed {
            self.open_first(ui);
        }
        self.refresh(ui);
    }

    /// The list of groups is what says how many are unread, and only among what was
    /// loaded this session: nothing is fetched for a group that hasn't been opened (1.4).
    fn unread(&self) -> impl Fn(&Target) -> Option<u64> {
        let here = self.list.view.target();
        let read = &self.read;
        let posts = &self.list.posts;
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
        if self.list.view.target().as_ref() == Some(&target) {
            return;
        }
        self.groups.opened(&target);
        self.opened = true;
        let asking = self.list.open(target.view());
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
        let target = if self.groups.signed_in {
            Target::Front
        } else {
            Target::All
        };
        self.groups.opened(&target);
        let asking = self.list.open(target.view());
        self.asking_for(asking);
        self.status_line(ui);
    }

    /// Trying again (1.11). It is always the user's choice; Rag retried nothing to get
    /// here. A `retry_after` is waited out here, not by asking twice.
    fn retry_list<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if self.waiting() {
            return;
        }
        let asking = self.list.open(self.list.view.clone());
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
        let Some(key) = key else { return };
        let Some(at) = self.list.posts.iter().position(|post| post.id == key) else {
            return;
        };
        // The model counts the rows that show, not the posts there are.
        let shown = self.list.visible(&self.read, self.open.as_deref());
        let Some(row) = shown.iter().position(|post| *post == at) else {
            return;
        };
        if self.list.select(row, &self.read, self.open.as_deref()) {
            self.refresh(ui);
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
        let View::Group { name, .. } = &self.list.view else {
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
        let (sort, t) = self.list.view.sort();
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
        let has_sort = matches!(self.list.view, View::Group { .. });
        ui.set_visible(self.ids.sorts, has_sort);
        ui.set_visible(self.ids.top, has_sort && sort == Sort::Top);
    }

    /// Says the state of both panes again (1.3).
    fn refresh<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let theme = *ui.theme();
        let cut = self.cut_titles(ui, &theme);
        let cut = |title: &str| cut.contains(title);
        self.show_groups(ui, &theme, &cut);
        self.show_posts(ui, &theme, &cut);
        self.show_sorts(ui);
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
                    read: &self.read,
                    now: self.now,
                    intl: ui.intl(),
                    theme,
                    cut,
                };
                let unread = self.unread();
                rows::groups(&self.groups, &unread, &ctx)
            }
        };
        self.targets = rows.iter().map(|row| rows::target(&row.key)).collect();
        let selected = self.list.view.target().as_ref().map(rows::key);
        ui.update(self.ids.groups, |pane, cx| {
            pane.set_rows(cx, rows);
            if let Some(key) = selected {
                pane.select_key(&key);
            }
        });
    }

    fn show_posts<B: Backend>(&self, ui: &mut Ui<B>, theme: &Theme, cut: &dyn Fn(&str) -> bool) {
        let ctx = rows::Ctx {
            read: &self.read,
            now: self.now,
            intl: ui.intl(),
            theme,
            cut,
        };
        let rows = rows::posts(&self.list, self.open.as_deref(), &ctx);
        let selected = self
            .list
            .selected_row(&self.read, self.open.as_deref())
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

    /// The titles the post list would have to cut (1.5's tooltip). The list cuts a title
    /// at its own width, less its marks and its trailing age; this asks the same question
    /// of the same width, so a tooltip is offered only where it would say something the
    /// row couldn't.
    fn cut_titles<B: Backend>(&self, ui: &mut Ui<B>, theme: &Theme) -> BTreeSet<String> {
        let mut cut = BTreeSet::new();
        let Some(width) = self.pane_width(ui, self.ids.posts) else {
            return cut;
        };
        let room = width.saturating_sub(ROW_INSET);
        if room < 40 {
            return cut;
        }
        let style = Style {
            size: theme.text_size,
            family: Family::Sans,
            ..Default::default()
        };
        let text = ui.text_system();
        for post in &self.list.posts {
            // The same text the list draws, got the same way it gets it.
            let said = clean::display(&post.title);
            if text.layout(&said, &style, Some(room * 4)).lines() > TITLE_LINES {
                cut.insert(post.title.clone());
            }
        }
        cut
    }

    /// How wide a pane is, as the last frame laid it out. Before the first there is
    /// nothing to measure against, and no title is known to be cut.
    fn pane_width<B: Backend>(&self, ui: &mut Ui<B>, pane: Id<Pane>) -> Option<u32> {
        let id: AnyId = pane.into();
        ui.describe()
            .iter()
            .find(|info| info.id == id)
            .map(|info| info.rect.w)
            .filter(|width| *width > 0)
    }

    /// The status line (1.3): what's in the list, or what is loading, or the last thing
    /// that went wrong, held there until an action succeeds (1.11).
    fn status_line<B: Backend>(&self, ui: &mut Ui<B>) {
        let group = self.group_name();
        let words = match (&self.list.state, &self.error) {
            (model::State::Failed(why), _) => rows::words(why, ui.intl()),
            (_, Some(why)) if !matches!(self.list.state, model::State::Loading) => {
                rows::words(why, ui.intl())
            }
            (model::State::Loading | model::State::More, _) => {
                ui.intl().format(&m::status_loading(group))
            }
            _ => {
                let intl = ui.intl();
                let unread = self
                    .list
                    .posts
                    .iter()
                    .filter(|post| !self.read.is_read(&post.id))
                    .count();
                intl.format(&m::status_count(
                    group.clone(),
                    intl.format(&m::status_posts(self.list.posts.len() as i64)),
                    intl.format(&m::status_unread(unread as i64)),
                ))
            }
        };
        let words = words.to_string();
        ui.update(self.ids.status, |line, _| line.set_plain(words));
    }

    /// The window's title: the group, then the program (1.3).
    fn title<B: Backend>(&self, ui: &mut Ui<B>) -> String {
        ui.intl().format(&m::window_title(self.group_name()))
    }

    /// What the window is looking at, as the title and the status line say it.
    fn group_name(&self) -> String {
        match &self.list.view {
            View::Group { name, .. } | View::User { name, .. } => name.clone(),
            View::Search { query, .. } => query.clone(),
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
        let generation = self.list.generation;
        self.asking.insert(id, request.clone());
        self.out.push_back(Job {
            id,
            generation,
            request,
        });
    }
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
