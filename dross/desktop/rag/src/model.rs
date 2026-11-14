//! All of Rag's state that isn't a control (2.3): the groups pane, the post list, the
//! thread being read, and the votes that have been asked for.
//!
//! It is deliberately plain. Nothing here knows about sockets, windows or the clock: a
//! request is made by a method that returns one, an answer is taken by a method that
//! accepts one, and the time is an argument. The window turns events into calls here and
//! state into rows; the tests are what check this behaves.

use crate::{
    api::{self, Node, Post, Thing},
    read::Read,
    request::{self, Answer, CommentSort, Failure, Reply, SearchSort, Sort, Top, UserSort, Vote},
};
use alloc::{
    boxed::Box,
    collections::{BTreeMap, BTreeSet},
    format,
    string::{String, ToString},
    vec,
    vec::Vec,
};

/// What the groups pane points at (1.4). A target is what a row is; a [`View`] is what
/// the list does with it, which includes how it's sorted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// The account's own front page, which is a row only when signed in.
    Front,
    /// `r/all`.
    All,
    /// A group, a `+` group, or `all` or `front` typed as itself.
    Group(String),
    /// What someone posted.
    User(String),
}
impl Target {
    /// Where to look at it, starting as it starts. Front page starts at Best (1.5).
    pub fn view(&self) -> View {
        match self {
            Target::Front => View::Group {
                name: "front".into(),
                sort: Sort::Best,
                t: Top::All,
            },
            Target::All => View::Group {
                name: "all".into(),
                sort: Sort::Hot,
                t: Top::All,
            },
            Target::Group(name) => View::Group {
                name: name.clone(),
                sort: if name == "front" {
                    Sort::Best
                } else {
                    Sort::Hot
                },
                t: Top::All,
            },
            Target::User(name) => View::User {
                name: name.clone(),
                sort: UserSort::Hot,
            },
        }
    }

    /// The group or person as its row says it, without an `r/` or a `u/` (1.4).
    pub fn name(&self) -> &str {
        match self {
            Target::Front => "front",
            Target::All => "all",
            Target::Group(name) | Target::User(name) => name,
        }
    }

    /// Whether it is a person's posts.
    pub fn is_user(&self) -> bool {
        matches!(self, Target::User(_))
    }

    /// A group that can be subscribed to. `front`, `all` and a `+` group can't (1.8).
    pub fn subscribable(&self) -> bool {
        matches!(self, Target::Group(name)
            if api::single_ok(name).is_some() && name != "all" && name != "front")
    }
}

/// The groups pane (1.4).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Groups {
    /// Whether there's an account, which is what says whether Front page is a row.
    pub signed_in: bool,
    /// The accounts qoi has, in the order the menu shows them, and which one it's using
    /// (1.11). Nothing else reads these: the menu is what they're for.
    pub accounts: Vec<String>,
    pub current: Option<String>,
    /// What the account is subscribed to, in the order the pane shows them.
    pub subscribed: Vec<String>,
    /// `Other`: groups and people opened this session that aren't subscribed, in the
    /// order they were opened. A row leaves when it's closed or the program ends.
    pub other: Vec<Target>,
}
impl Groups {
    /// The account's subscriptions, as they came. Sorted here, by name without regard to
    /// case, so that the pane's order is decided once rather than at every row (1.4).
    pub fn set_subscribed(&mut self, mut subs: Vec<String>) {
        // Without regard to case (1.4). A group name is ASCII (2.2), so this is the
        // whole of it, and it allocates nothing per comparison.
        subs.sort_by(|a, b| {
            a.as_bytes()
                .iter()
                .map(|c| c.to_ascii_lowercase())
                .cmp(b.as_bytes().iter().map(|c| c.to_ascii_lowercase()))
        });
        subs.dedup();
        self.subscribed = subs;
    }

    /// What the account list says now (1.11). A list with nothing in it is what says
    /// nobody is signed in, and it's also what switching to an account that isn't there
    /// looks like from here.
    pub fn set_accounts(&mut self, list: api::Accounts) {
        self.signed_in = !list.names.is_empty();
        self.accounts = list.names;
        self.current = list.current;
    }

    /// Which account is the one in use, counted the way the menu counts them. Nothing
    /// when the account being used isn't in the list, which is what an account that was
    /// signed out of looks like (1.11).
    pub fn chosen(&self) -> Option<usize> {
        let at = self.current.as_ref()?;
        self.accounts.iter().position(|name| name == at)
    }

    /// The name of the account the menu's line at `at` stands for.
    pub fn account(&self, at: usize) -> Option<&str> {
        self.accounts.get(at).map(String::as_str)
    }

    /// What the Subscribed heading is over. An account's subscriptions, and nothing at
    /// all when there's no account to be subscribed (1.4).
    pub fn following(&self) -> &[String] {
        if self.signed_in {
            &self.subscribed
        } else {
            &[]
        }
    }

    /// The rows, top to bottom: Front page, All, Subscribed, Other. Whether the first
    /// two are there is decided here, so that nothing else has to know why.
    pub fn targets(&self) -> Vec<Target> {
        let mut all = Vec::new();
        if self.signed_in {
            all.push(Target::Front);
        }
        all.push(Target::All);
        all.extend(
            self.following()
                .iter()
                .map(|name| Target::Group(name.clone())),
        );
        all.extend(self.other.iter().cloned());
        all
    }

    /// That a group or a person was opened, which is what puts it in `Other` unless the
    /// account is subscribed to it (1.4). Opening one again moves it to where it already
    /// is, which is nowhere new.
    pub fn opened(&mut self, target: &Target) {
        if !matches!(target, Target::Group(_) | Target::User(_)) || self.subscribed(target.name()) {
            return;
        }
        self.other.retain(|other| other != target);
        self.other.insert(0, target.clone());
    }

    /// That a row in `Other` was closed (1.4).
    pub fn close(&mut self, target: &Target) {
        self.other.retain(|other| other != target);
    }

    /// Whether a group is subscribed, which is what says Subscribe or Unsubscribe in the
    /// context menu (1.4).
    pub fn subscribed(&self, name: &str) -> bool {
        self.subscribed.iter().any(|sub| sub == name)
    }

    /// That the account signed in or out, which adds or takes away Front page and the
    /// subscriptions.
    pub fn signed_in(&mut self, yes: bool) {
        self.signed_in = yes;
        if !yes {
            self.subscribed.clear();
        }
        self.other
            .retain(|target| !(target.name() == "front" && !yes));
    }

    /// That a subscription was made or undone (1.8), which moves the row between the
    /// headings without waiting for the server to say it again.
    pub fn set_subscribed_to(&mut self, name: &str, yes: bool) -> bool {
        // Only a group that is a group can be subscribed to (1.8).
        if !Target::Group(name.to_string()).subscribable() {
            return false;
        }
        let name = name.to_string();
        match (yes, self.subscribed.iter().position(|sub| *sub == name)) {
            (true, None) => {
                self.set_subscribed([self.subscribed.clone(), vec![name]].concat());
                true
            }
            (false, Some(at)) => {
                self.subscribed.remove(at);
                true
            }
            _ => false,
        }
    }
}

/// Where the list is looking, and how. One type, because a search, a person's posts and
/// a group's are the same list with different questions asked of them (2.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum View {
    Group {
        name: String,
        sort: Sort,
        t: Top,
    },
    User {
        name: String,
        sort: UserSort,
    },
    /// A search. `group` is none when it is over all (1.10).
    Search {
        query: String,
        group: Option<String>,
        sort: SearchSort,
        t: Top,
    },
}
impl View {
    /// What to ask for this, from `after`. A name that isn't one asks for nothing, and
    /// is a thing the window never gets as far as asking (2.2).
    pub fn request(&self, after: Option<String>) -> Option<request::Request> {
        Some(match self {
            View::Group { name, sort, t } => {
                api::group_ok(name)?;
                request::Request::Listing {
                    group: name.clone(),
                    sort: *sort,
                    t: *t,
                    after,
                }
            }
            View::User { name, sort } => {
                api::user_ok(name)?;
                request::Request::User {
                    name: name.clone(),
                    sort: *sort,
                    after,
                }
            }
            View::Search {
                query,
                group,
                sort,
                t,
            } => {
                if query.is_empty() || query.len() > 512 {
                    return None;
                }
                if let Some(group) = group {
                    api::group_ok(group)?;
                }
                request::Request::Search {
                    query: query.clone(),
                    group: group.clone(),
                    sort: *sort,
                    t: *t,
                    after,
                }
            }
        })
    }

    /// Whether a post's group belongs on its detail line here: Front page, All, a `+`
    /// group, a search over all and a person's posts all mix groups (1.5).
    pub fn mixes(&self) -> bool {
        match self {
            View::Group { name, .. } => name.contains('+') || name == "all" || name == "front",
            View::User { .. } => true,
            View::Search { group, .. } => group.is_none(),
        }
    }

    /// The group or person being looked at, which is what its sort is remembered under
    /// (1.5). A search isn't.
    pub fn target(&self) -> Option<Target> {
        match self {
            View::Group { name, .. } => Some(match name.as_str() {
                "front" => Target::Front,
                "all" => Target::All,
                name => Target::Group(name.to_string()),
            }),
            View::User { name, .. } => Some(Target::User(name.clone())),
            View::Search { .. } => None,
        }
    }

    /// How it's sorted, as the row shows it and the settings remember it.
    pub fn sort(&self) -> (Sort, Top) {
        match self {
            View::Group { sort, t, .. } => (*sort, *t),
            View::User { .. } | View::Search { .. } => (Sort::Hot, Top::All),
        }
    }

    /// That the person chose another sort, or another range for Top. Only a group's list
    /// has both to choose, and nothing changes if the same one was chosen again.
    pub fn set_sort(&mut self, sort: Sort, t: Top) -> bool {
        let View::Group {
            sort: at, t: at_t, ..
        } = self
        else {
            return false;
        };
        if (*at, *at_t) == (sort, t) {
            return false;
        }
        (*at, *at_t) = (sort, t);
        true
    }
}

/// What the list is doing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum State {
    /// It's there, and nothing is being asked.
    #[default]
    Ready,
    /// The first page is on its way. The list is empty and says it's loading.
    Loading,
    /// Another page is on its way. What's there stays.
    More,
    /// It didn't work, and the list says so in its own place (1.11).
    Failed(Failure),
}

/// What the page on its way is for: the difference between an answer that replaces the
/// list, one that adds to it, and one that merges with it (1.5).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Wanted {
    #[default]
    First,
    More,
    New,
}

/// The post list (1.5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct List {
    pub view: View,
    pub posts: Vec<Post>,
    /// Where the next page starts. Nothing means there is no more, and no last row.
    pub after: Option<String>,
    pub state: State,
    /// Bumped when the user goes elsewhere; a reply from an older one is dropped (2.4).
    pub generation: u64,
    /// The row that's selected, as an index into `posts`.
    pub selected: Option<usize>,
    /// Hide read posts (1.5). The window remembers it in its settings.
    pub hide_read: bool,
    /// What the answer on its way is expected to be.
    wanted: Wanted,
    /// Votes asked for and not confirmed, with what was said before each.
    votes: Vec<Pending>,
}

/// A vote that has been asked for and not confirmed.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Pending {
    id: String,
    /// What was said before it, which is what a vote that didn't work goes back to (1.8).
    was: (i64, Option<bool>),
}

/// What an answer did, which the window needs in order to know what to rebuild.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Changed {
    /// The post list.
    pub list: bool,
    /// The reading pane.
    pub thread: bool,
    /// The groups pane.
    pub groups: bool,
    /// The post that was open is gone, and the reading pane has nothing in it.
    pub closed: bool,
}

impl List {
    /// A list of somewhere nobody has looked yet.
    pub fn new(view: View, generation: u64) -> Self {
        Self {
            view,
            posts: Vec::new(),
            after: None,
            state: State::Loading,
            generation,
            selected: None,
            hide_read: false,
            wanted: Wanted::First,
            votes: Vec::new(),
        }
    }

    /// That the user went somewhere else. What was here goes with where it was, and any
    /// answer on its way is too old to show (1.4, 2.4).
    pub fn open(&mut self, view: View) -> Option<request::Request> {
        // A view that asks for nothing isn't a view to open.
        let asking = view.request(None);
        asking.as_ref()?;
        self.view = view;
        self.generation += 1;
        self.posts.clear();
        self.after = None;
        self.selected = None;
        self.state = State::Loading;
        self.wanted = Wanted::First;
        self.votes.clear();
        asking
    }

    /// Load more posts (1.5): the next page, added in place. Without a cursor there is
    /// no next page, and no row to ask for it.
    pub fn more(&mut self) -> Option<request::Request> {
        if self.after.is_none() || !matches!(self.state, State::Ready | State::Failed(_)) {
            return None;
        }
        let asking = self.view.request(self.after.clone());
        if asking.is_some() {
            self.state = State::More;
            self.wanted = Wanted::More;
        }
        asking
    }

    /// Get new posts (1.5): the first page again, and a merge when it comes back. What's
    /// there stays until it does.
    pub fn get_new(&mut self) -> Option<request::Request> {
        let asking = self.view.request(None);
        if asking.is_some() {
            self.state = State::Loading;
            self.wanted = Wanted::New;
        }
        asking
    }

    /// That the sort or the range changed (1.5). The list starts again at the top.
    pub fn set_sort(&mut self, sort: Sort, t: Top) -> Option<request::Request> {
        if !self.view.set_sort(sort, t) {
            return None;
        }
        self.posts.clear();
        self.selected = None;
        self.get_new()
    }

    /// A page, if it's still for where the user is (2.4). Anything from an older
    /// generation is dropped here, and nowhere else.
    pub fn got(&mut self, generation: u64, page: &api::Listing) -> bool {
        if generation != self.generation {
            return false;
        }
        match core::mem::take(&mut self.wanted) {
            Wanted::First => {
                self.posts = page.posts.clone();
                self.selected = (!self.posts.is_empty()).then_some(0);
            }
            Wanted::More => {
                // In place, with the selection and the scroll position untouched (1.5).
                self.posts.extend(page.posts.iter().cloned());
            }
            Wanted::New => self.merge(page),
        }
        self.after = page.after.clone().filter(|after| !after.is_empty());
        self.state = State::Ready;
        true
    }

    /// That the list didn't work (1.11). What was already there stays: the words about
    /// what went wrong are what change.
    pub fn failed(&mut self, generation: u64, why: &Failure) -> bool {
        if generation != self.generation {
            return false;
        }
        self.state = State::Failed(why.clone());
        true
    }

    /// Get new posts, as 1.5 says it: what wasn't there is added at the top as unread;
    /// what was keeps its place, with its points and its comment count updated. The
    /// selected post stays selected if it's still there. Read state isn't touched — it
    /// follows a post's id, which doesn't move.
    fn merge(&mut self, page: &api::Listing) {
        let open = self
            .selected
            .and_then(|at| self.posts.get(at))
            .map(|post| post.id.clone());
        let mut fresh = Vec::new();
        for post in &page.posts {
            match self.posts.iter().position(|have| have.id == post.id) {
                Some(at) => self.posts[at] = post.clone(),
                None => fresh.push(post.clone()),
            }
        }
        // In the order the server gave them, which is the order the sort says they go.
        self.posts.splice(0..0, fresh);
        let was = self.selected;
        self.selected = open
            .and_then(|id| self.posts.iter().position(|post| post.id == id))
            // The selected post is gone from the server's page. It stays where it is in
            // what's still here: 1.5 leaves a post that was open open, and a list that
            // had nothing selected at all takes its first.
            .or(was.filter(|at| *at < self.posts.len()))
            .or((!self.posts.is_empty() && was.is_none()).then_some(0));
    }

    /// The posts that show, as indexes into `posts`: with Hide read posts on, only the
    /// unread ones and the one that's open (1.5).
    pub fn visible(&self, read: &Read, open: Option<&str>) -> Vec<usize> {
        (0..self.posts.len())
            .filter(|at| {
                let post = &self.posts[*at];
                !self.hide_read || !read.is_read(&post.id) || open == Some(post.id.as_str())
            })
            .collect()
    }

    /// The post that's selected.
    pub fn selected(&self) -> Option<&Post> {
        self.selected.and_then(|at| self.posts.get(at))
    }

    /// That the pointer or a key chose a row. This never asks for anything: arrowing past
    /// ten posts must not make ten requests (1.4, 1.5). `at` counts the rows that show.
    pub fn select(&mut self, at: usize, read: &Read, open: Option<&str>) -> bool {
        let Some(at) = self.visible(read, open).get(at).copied() else {
            return false;
        };
        self.selected = Some(at);
        true
    }

    /// The row number of the selection, among the rows that show.
    pub fn selected_row(&self, read: &Read, open: Option<&str>) -> Option<usize> {
        self.visible(read, open)
            .iter()
            .position(|at| Some(*at) == self.selected)
    }

    /// Whether the last row that shows is the last post there is, which is what says
    /// whether Space has to load more before it can move on (1.6).
    pub fn at_end(&self, read: &Read, open: Option<&str>) -> bool {
        self.after.is_none()
            || !self
                .selected_row(read, open)
                .is_some_and(|at| self.visible(read, open).len() > at + 1)
    }

    /// That a vote on one of these posts was asked for (1.8). It shows at once, and is
    /// taken back if the answer says it didn't happen.
    pub fn vote(&mut self, id: &str, dir: Vote) -> Option<request::Request> {
        let post = self.posts.iter_mut().find(|post| post.id == id)?;
        let was = (post.score, post.likes);
        (post.score, post.likes) = voted(post.score, post.likes, dir);
        self.votes.push(Pending {
            id: id.to_string(),
            was,
        });
        Some(request::Request::Vote {
            id: id.to_string(),
            dir,
        })
    }

    /// That a vote came back. One that didn't is put back as it was said (1.8).
    pub fn voted(&mut self, id: &str, ok: bool) {
        let Some(at) = self.votes.iter().position(|pending| pending.id == id) else {
            return;
        };
        let pending = self.votes.remove(at);
        if ok {
            return;
        }
        if let Some(post) = self.posts.iter_mut().find(|post| post.id == pending.id) {
            (post.score, post.likes) = pending.was;
        }
    }

    /// Whether the post that was open is still in the list, which is what says whether
    /// the reading pane can stay as it is (1.5).
    pub fn has(&self, id: &str) -> bool {
        self.posts.iter().any(|post| post.id == id)
    }
}

/// What a comment's or a post's numbers are, with a vote asked for (1.8): the count
/// moves by one, and the same vote again takes it back.
fn voted(score: i64, likes: Option<bool>, dir: Vote) -> (i64, Option<bool>) {
    let was = match likes {
        Some(true) => 1,
        Some(false) => -1,
        None => 0,
    };
    let now = match dir {
        Vote::Up => 1,
        Vote::Down => -1,
        Vote::None => 0,
    };
    (
        score - was + now,
        if now == 0 { None } else { Some(now > 0) },
    )
}

/// The keys of the groups pane's rows, in the order they show (1.4). The rows themselves
/// are `rows`, which is a milestone on its own; this is the order, which is what the
/// pane and any test of it need to agree on.
pub fn rows_of(groups: &Groups) -> Vec<String> {
    groups.targets().iter().map(crate::rows::key).collect()
}

/// Where a `more` row is, so that its answer can be put back where it came from. It is a
/// path of child positions to walk, because a marker has no name of its own and its
/// position is the one thing that doesn't change while it's being fetched.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Path(pub Vec<usize>);
impl Path {
    /// A row key, for a window that has to name its rows.
    pub fn key(&self) -> String {
        format!(
            "more/{}",
            self.0
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("/")
        )
    }
}

/// What the thread is doing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ThreadState {
    /// Only the post, from what the list already had, with "Loading comments…" (1.6).
    #[default]
    Part,
    /// The post and its comments are both on their way: the thread was opened from an
    /// address the person pasted, not from a list that had the post (1.9). What the
    /// answer brings is the post too, which is what `got` already takes from it.
    Seeking,
    Ready,
    /// The comments are being asked for again, with nothing in the way.
    Loading,
    /// One `more` row is being fetched, by its key. The rest stays as it is.
    More(String),
    /// One `more` row failed, and can be used again (1.6).
    Failed(String),
}

/// A post and its comments, as the reading pane shows them (1.6).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thread {
    pub post: Post,
    /// The top-level comments and the markers between them, in reading order.
    pub comments: Vec<Thing>,
    pub sort: CommentSort,
    pub state: ThreadState,
    /// Bumped when the user opens another post (2.4).
    pub generation: u64,
    /// Which comments are collapsed, kept for the session (1.6). By id, because that is
    /// what survives a `more` being filled in.
    pub collapsed: Vec<String>,
    /// The comment commands act on (1.6). None when nothing is current, which is how a
    /// thread starts.
    pub current: Option<String>,
    /// What a `more` row was asked for, by path, so its answer can be merged right.
    asked: Vec<(Path, Vec<String>)>,
    /// Votes asked for and not confirmed, with what was said before each.
    votes: Vec<Pending>,
}

impl Thread {
    /// A thread that is only its post, which is what shows while its comments are on
    /// their way (1.6).
    pub fn new(post: Post, sort: CommentSort, generation: u64) -> Self {
        Self {
            post,
            comments: Vec::new(),
            sort,
            state: ThreadState::Part,
            generation,
            collapsed: Vec::new(),
            current: None,
            asked: Vec::new(),
            votes: Vec::new(),
        }
    }

    /// A thread opened from an address (1.9), where nothing of the post is known yet.
    /// The request it makes is the one an answer brings the whole post with, so this is
    /// enough to ask with and to say "on its way" with.
    pub fn seeking(group: &str, link: &str, sort: CommentSort, generation: u64) -> Self {
        let mut thread = Self::new(unknown(group, link), sort, generation);
        thread.state = ThreadState::Seeking;
        thread
    }

    /// What to ask for this thread's comments.
    pub fn request(&self) -> request::Request {
        request::Request::Comments {
            group: self.post.sub.clone(),
            link: self.post.link_id.clone(),
            sort: self.sort,
        }
    }

    /// A thread, if it's still for this one (2.4).
    pub fn got(&mut self, reply: &Reply) -> bool {
        if reply.generation != self.generation {
            return false;
        }
        match &reply.answer {
            Answer::Thread(thread) => {
                // The post is what the thread says it is now: it may have been voted or
                // edited since the list saw it.
                self.post = thread.post.clone();
                self.comments = thread.comments.clone();
                self.state = ThreadState::Ready;
                true
            }
            _ => false,
        }
    }

    /// That asking didn't work. The post stays and the words go under it; a row that was
    /// fetching says so on its own, where it is (1.6, 1.11).
    pub fn failed(&mut self, generation: u64) -> bool {
        if generation != self.generation {
            return false;
        }
        self.state = match &self.state {
            ThreadState::More(key) => ThreadState::Failed(key.clone()),
            _ => ThreadState::Part,
        };
        true
    }

    /// Whether this thread is waiting for something it asked for, which is what says
    /// whether a failure is about it or about the list.
    fn waiting(&self) -> bool {
        !matches!(self.state, ThreadState::Ready)
    }

    /// That another sort of the comments was chosen (1.6). The thread is asked for again.
    pub fn set_sort(&mut self, sort: CommentSort) -> bool {
        if self.sort == sort {
            return false;
        }
        self.sort = sort;
        self.comments.clear();
        self.current = None;
        self.state = ThreadState::Part;
        true
    }

    /// A comment that was just written, put under what it answers (1.8). Where it goes is
    /// what Reddit said rather than what was asked for: it is the one that knows where it
    /// put it. A comment whose parent isn't here at all — a thread that has moved on, a
    /// parent that was never fetched — is not shown, and the caller says nothing about it.
    pub fn added(&mut self, made: &api::Made, at: i64) -> bool {
        let parent = made.parent.clone().unwrap_or_else(|| self.post.id.clone());
        let node = api::Node {
            id: made.id.clone(),
            author: made.author.clone().unwrap_or_default(),
            // A comment that was just made has one point and no vote on it, which is
            // what it will have when it's read back (1.8).
            score: 1,
            likes: None,
            created: made.created.unwrap_or(at),
            body: made.body.clone().unwrap_or_default(),
            stickied: false,
            distinguished: api::Distinguished::None,
            is_op: made.author.is_some()
                && made.author.as_deref() == Some(self.post.author.as_str()),
            children: Vec::new(),
            more: None,
            parent: parent.clone(),
        };
        let here = if parent == self.post.id {
            self.comments.push(Thing::Comment(Box::new(node)));
            true
        } else {
            put_under(&mut self.comments, &parent, node)
        };
        // What was just written is what commands act on, and what the reading pane
        // scrolls to (1.8).
        if here {
            self.current = Some(made.id.clone());
        }
        here
    }

    /// That the row at `path` was used: one click, one request (1.6).
    pub fn more(&mut self, path: &Path) -> Option<request::Request> {
        let marker = self.marker(path)?;
        let held = marker.ids.clone();
        let asking = if path.0.len() == 1 {
            // The top level asks for the ids it was given, and nothing else (2.2).
            request::Request::More {
                link: self.post.link_id.clone(),
                parent: None,
                ids: held.clone(),
                sort: self.sort,
            }
        } else {
            // Under a comment, it asks for that comment, and the answer is the branch.
            request::Request::More {
                link: self.post.link_id.clone(),
                parent: Some(marker.parent.clone()),
                ids: Vec::new(),
                sort: self.sort,
            }
        };
        self.state = ThreadState::More(path.key());
        self.asked.push((path.clone(), held));
        Some(asking)
    }

    /// That a `more` row was used, by the key its row had.
    pub fn more_by_key(&mut self, key: &str) -> Option<request::Request> {
        let at = self
            .asked
            .iter()
            .find_map(|(path, _)| (path.key() == key).then_some(path.clone()))
            // The row wasn't asked for yet, so it's one of the ones that are there.
            .or_else(|| self.paths().into_iter().find(|path| path.key() == key))?;
        self.more(&at)
    }

    /// What to put back where a `more` row was (2.2), by the path it was asked for.
    pub fn filled(&mut self, path: &Path, things: &[Thing]) -> bool {
        let Some(at) = self.asked.iter().position(|(asked, _)| asked == path) else {
            return false;
        };
        let held = self.asked.remove(at).1;
        self.state = ThreadState::Ready;
        if path.0.len() == 1 {
            self.top(path, &held, things);
        } else {
            self.branch(path, things);
        }
        true
    }

    /// An answer to the `more` row that is being fetched, wherever it is.
    pub fn filled_where(&mut self, things: &[Thing]) -> bool {
        let Some((path, _)) = self.asked.first().cloned() else {
            return false;
        };
        self.filled(&path, things)
    }

    /// Under a comment: the answer is that whole branch, so the comment's children become
    /// it — each thing under the node whose id is its `parent_id`, in order, and a
    /// marker under its own parent's node (2.2).
    fn branch(&mut self, path: &Path, things: &[Thing]) {
        let Some(node) = walk_mut(&mut self.comments, &path.0[..path.0.len() - 1]) else {
            return;
        };
        node.children = under(things, &node.id);
        // What's still held back is whatever the answer left behind it, not what was
        // there before the branch was fetched.
        node.more = node.children.iter().rev().find_map(|child| match child {
            Thing::More(marked) => Some(marked.clone()),
            Thing::Comment(_) => None,
        });
    }

    /// At the top level: what comes back goes before the row, the ids that came back as
    /// comments are taken out of it — and the first id goes regardless, because qoi reads
    /// the thread at the first id and that comment is never in the answer. The row stays
    /// while ids remain (2.2).
    fn top(&mut self, path: &Path, asked: &[String], things: &[Thing]) {
        let at = path.0[0];
        let Some(Thing::More(marker)) = self.comments.get(at) else {
            return;
        };
        let mut kept = marker.ids.clone();
        for thing in things {
            if let Thing::Comment(node) = thing {
                kept.retain(|id| !same(id, &node.id));
            }
        }
        if let Some(first) = asked.first() {
            kept.retain(|id| !same(id, first));
        }
        let gone = things
            .iter()
            .filter(|thing| matches!(thing, Thing::Comment(_)))
            .count() as u64;
        let mut rows: Vec<Thing> = things.to_vec();
        if !kept.is_empty() {
            let mut rest = marker.clone();
            rest.ids = kept.clone();
            rest.count = rest.count.saturating_sub(gone);
            rows.push(Thing::More(rest));
        }
        self.comments.splice(at..at + 1, rows);
    }

    /// The marker at a path.
    pub fn marker(&self, path: &Path) -> Option<&api::More> {
        let (last, above) = path.0.split_last()?;
        let things = if above.is_empty() {
            &self.comments
        } else {
            &walk(&self.comments, above)?.children
        };
        match things.get(*last)? {
            Thing::More(marker) => Some(marker),
            Thing::Comment(_) => None,
        }
    }

    /// Where a row key names a marker. A key that names nothing is none, which is what
    /// says a stale row can be left alone.
    pub fn path_of(&self, key: &str) -> Option<Path> {
        self.paths().into_iter().find(|path| path.key() == key)
    }

    /// Where the markers are, in reading order, for a window building its rows.
    pub fn paths(&self) -> Vec<Path> {
        let mut found = Vec::new();
        let mut at = Vec::new();
        for index in 0..self.comments.len() {
            at.push(index);
            match &self.comments[index] {
                Thing::More(_) => found.push(Path(at.clone())),
                Thing::Comment(node) => deeper(node, &mut at, &mut found),
            }
            at.pop();
        }
        found
    }

    /// Every comment's words are shown again (1.9). Find in Thread reads a thread this
    /// way, so that a match inside a collapsed comment isn't missed; the window opens
    /// only the comments a match it goes to is inside of.
    pub fn show_all(&mut self) {
        self.collapsed.clear();
    }

    /// The comment and every comment its words are inside of, outermost first (1.9).
    /// A match in a reply is hidden by any of them being collapsed, so all of them are
    /// opened before the page is taken there.
    pub fn lineage(&self, id: &str) -> Option<Vec<String>> {
        let mut path = Vec::new();
        below(&self.comments, id, &mut path).then_some(path)
    }

    /// That an author line was used: the comment's words and its replies go, and the line
    /// says how many replies there were (1.6).
    pub fn collapse(&mut self, id: &str) {
        match self.collapsed.iter().position(|at| at == id) {
            Some(at) => {
                self.collapsed.remove(at);
            }
            None => self.collapsed.push(id.to_string()),
        }
    }

    /// Whether a comment's words are hidden. Its replies go with it, which is the reading
    /// pane's doing, not a list of every id below it.
    pub fn collapsed(&self, id: &str) -> bool {
        self.collapsed.iter().any(|at| at == id)
    }

    /// Every comment with replies is hidden, so that the shape of a long thread can be seen
    /// at a glance (1.9). Once they all are, the same key opens them again: nothing else
    /// would, since a hidden comment's own line is the only way to its words. Says whether
    /// the thread is collapsed when this is done.
    pub fn collapse_all(&mut self) -> bool {
        let every = with_replies(&self.comments);
        let hiding = every
            .iter()
            .any(|id| !self.collapsed.iter().any(|at| at == id));
        self.collapsed.clear();
        if hiding {
            self.collapsed = every;
        }
        hiding
    }

    /// That a comment became the current one (1.6). An id that isn't in the thread isn't
    /// a comment, and leaves what was current alone.
    pub fn set_current(&mut self, id: Option<&str>) -> bool {
        let named = id.filter(|id| self.has(id));
        if id.is_some() && named.is_none() {
            return false;
        }
        self.current = named.map(ToString::to_string);
        true
    }

    /// A comment, by its fullname, wherever it is in the tree.
    pub fn comment(&self, id: &str) -> Option<&Node> {
        self.comments.iter().find_map(|thing| match thing {
            Thing::Comment(node) => found(node, id),
            Thing::More(_) => None,
        })
    }

    /// Whether a comment is in this thread.
    pub fn has(&self, id: &str) -> bool {
        self.comments.iter().any(|thing| match thing {
            Thing::Comment(node) => has(node, id),
            Thing::More(_) => false,
        })
    }

    /// That a vote on a comment, or on the post of this thread, was asked for (1.8),
    /// shown at once and taken back if the answer says it didn't happen. The post is in
    /// here because it's what `U` means when nothing is current (1.8), and the reading
    /// pane says its points too.
    pub fn vote(&mut self, id: &str, dir: Vote) -> Option<request::Request> {
        if id == self.post.id {
            let was = (self.post.score, self.post.likes);
            self.votes.push(Pending {
                id: id.to_string(),
                was,
            });
            (self.post.score, self.post.likes) = voted(self.post.score, self.post.likes, dir);
            return Some(request::Request::Vote {
                id: id.to_string(),
                dir,
            });
        }
        let (score, likes) = {
            let node = self.node(id)?;
            (node.score, node.likes)
        };
        self.votes.push(Pending {
            id: id.to_string(),
            was: (score, likes),
        });
        let (score, likes) = voted(score, likes, dir);
        // Asking again, because the borrow above has ended.
        let node = self.node(id)?;
        (node.score, node.likes) = (score, likes);
        Some(request::Request::Vote {
            id: id.to_string(),
            dir,
        })
    }

    /// That a vote came back. One that didn't is put back as it was said (1.8).
    pub fn voted(&mut self, id: &str, ok: bool) {
        let Some(at) = self.votes.iter().position(|pending| pending.id == id) else {
            return;
        };
        let pending = self.votes.remove(at);
        if ok {
            return;
        }
        if pending.id == self.post.id {
            (self.post.score, self.post.likes) = pending.was;
            return;
        }
        if let Some(node) = self.node(&pending.id) {
            (node.score, node.likes) = pending.was;
        }
    }

    /// How many replies a collapsed comment is hiding, which its line ends with (1.6).
    pub fn replies(&self, id: &str) -> Option<u64> {
        let node = self.comments.iter().find_map(|thing| match thing {
            Thing::Comment(node) if node.id == id => Some(node.as_ref()),
            _ => None,
        })?;
        Some(count_replies(node))
    }

    fn node(&mut self, id: &str) -> Option<&mut Node> {
        self.comments.iter_mut().find_map(|thing| match thing {
            Thing::Comment(node) => find(node, id),
            Thing::More(_) => None,
        })
    }
}

/// The paths of the markers below a comment.
fn deeper(node: &Node, at: &mut Vec<usize>, found: &mut Vec<Path>) {
    for child in 0..node.children.len() {
        at.push(child);
        match &node.children[child] {
            Thing::More(_) => found.push(Path(at.clone())),
            Thing::Comment(node) => deeper(node, at, found),
        }
        at.pop();
    }
}

/// A post known only by where it is: a thread opened from an address has nothing else
/// to say about it until the answer comes (1.9).
fn unknown(group: &str, link: &str) -> Post {
    Post {
        id: format!("t3_{link}"),
        link_id: link.to_string(),
        title: String::new(),
        author: String::new(),
        sub: group.to_string(),
        score: 0,
        likes: None,
        comments: 0,
        created: 0,
        permalink: String::new(),
        url: None,
        domain: String::new(),
        over18: false,
        stickied: false,
        distinguished: api::Distinguished::None,
        kind: api::Kind::Text,
        media: api::Media {
            kind: api::Kind::Text,
            src: None,
            preview: None,
            items: Vec::new(),
        },
        selftext: String::new(),
    }
}

/// Every comment that has something under it, at any depth. Those are the ones collapsing
/// hides: a leaf comment's own line is all there is of it.
/// `path` ends with the comments `id` is inside of, outermost first. Says whether it is
/// a comment at all.
fn below(things: &[Thing], id: &str, path: &mut Vec<String>) -> bool {
    for thing in things {
        if let Thing::Comment(node) = thing {
            path.push(node.id.clone());
            if node.id == id || below(&node.children, id, path) {
                return true;
            }
            path.pop();
        }
    }
    false
}

fn with_replies(things: &[Thing]) -> Vec<String> {
    let mut found = Vec::new();
    for thing in things {
        if let Thing::Comment(node) = thing {
            if !node.children.is_empty() {
                found.push(node.id.clone());
            }
            found.extend(with_replies(&node.children));
        }
    }
    found
}

/// The node at a path of children.
fn walk<'a>(things: &'a [Thing], steps: &[usize]) -> Option<&'a Node> {
    let (first, rest) = steps.split_first()?;
    let Thing::Comment(node) = things.get(*first)? else {
        return None;
    };
    if rest.is_empty() {
        return Some(node);
    }
    walk(&node.children, rest)
}

/// The node at a path of children, to change.
fn walk_mut<'a>(things: &'a mut [Thing], steps: &[usize]) -> Option<&'a mut Node> {
    let (first, rest) = steps.split_first()?;
    let Thing::Comment(node) = things.get_mut(*first)? else {
        return None;
    };
    if rest.is_empty() {
        return Some(node);
    }
    walk_mut(&mut node.children, rest)
}

/// The things that answer a node, each with the things that answer it (2.2). The answer
/// from `/api/more` is flat, so the branch is built from it here, in the order it came.
fn under(things: &[Thing], parent: &str) -> Vec<Thing> {
    things
        .iter()
        .filter(|thing| answered(thing, parent))
        .map(|thing| match thing {
            Thing::Comment(node) => {
                let mut built = node.as_ref().clone();
                built.children = under(things, &node.id);
                Thing::Comment(Box::new(built))
            }
            Thing::More(marker) => Thing::More(marker.clone()),
        })
        .collect()
}

/// Whether a thing says it answers this node. A marker answers the node its own
/// `parent_id` names, which is not always the one it was asked under (2.2).
fn answered(thing: &Thing, parent: &str) -> bool {
    match thing {
        Thing::Comment(node) => node.parent == parent,
        Thing::More(marker) => marker.parent == parent,
    }
}

/// Whether an id a `more` row holds is a comment's. Reddit's rows hold them without their
/// `t1_`, and everything else in a thread holds them with it.
fn same(held: &str, id: &str) -> bool {
    held == id || id.strip_prefix("t1_") == Some(held)
}

/// A comment, or the one below it that is.
fn found<'a>(node: &'a Node, id: &str) -> Option<&'a Node> {
    if node.id == id {
        return Some(node);
    }
    node.children.iter().find_map(|child| match child {
        Thing::Comment(below) => found(below, id),
        Thing::More(_) => None,
    })
}

/// Whether a comment, or any of its replies, is this one.
fn has(node: &Node, id: &str) -> bool {
    node.id == id
        || node.children.iter().any(|child| match child {
            Thing::Comment(below) => has(below, id),
            Thing::More(_) => false,
        })
}

/// A comment, or any of its replies, to change.
fn find<'a>(node: &'a mut Box<Node>, id: &str) -> Option<&'a mut Node> {
    if node.id == id {
        return Some(node);
    }
    node.children.iter_mut().find_map(|child| match child {
        Thing::Comment(below) => find(below, id),
        Thing::More(_) => None,
    })
}

/// How many comments are below one, which is what a collapsed line counts (1.6). Markers
/// count as what they say they hold, so that the number is what opening it would find.
fn count_replies(node: &Node) -> u64 {
    node.children
        .iter()
        .map(|child| match child {
            Thing::Comment(below) => 1 + count_replies(below),
            Thing::More(marker) => marker.count,
        })
        .sum()
}

/// Where one picture got to (1.7).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asked {
    /// Its bytes are on their way.
    Asking,
    /// They came. Whether they make a picture is for the window to find out; this only says
    /// there is nothing more to ask.
    Got,
    /// Asking didn't work. Its words are 1.11's.
    Failed(Failure),
}

/// What has been asked about the pictures posts offer (1.7).
///
/// It is keyed by the address qoi is asked for rather than by the post, because the same
/// picture is reached from a thread and from its own picture window and the ask is the same
/// one either way. Nothing is retried here: a picture that failed stays failed, and asking
/// again is the person's doing, not Rag's (2.4).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pictures {
    asked: BTreeMap<String, Asked>,
    /// The posts whose picture a person asked to see, which holds for the session (1.7).
    revealed: BTreeSet<String>,
}
impl Pictures {
    /// Where one got to, when anything is known about it.
    pub fn state(&self, url: &str) -> Option<Asked> {
        self.asked.get(url).cloned()
    }

    /// Whether qoi should be asked for it: only what nothing is known about, and never the
    /// same address twice. Says whether it should, so the caller doesn't ask twice.
    pub fn ask(&mut self, url: &str) -> bool {
        match self.asked.get(url) {
            Some(_) => false,
            None => {
                self.asked.insert(url.into(), Asked::Asking);
                true
            }
        }
    }

    /// Its bytes came.
    pub fn got(&mut self, url: &str) {
        self.asked.insert(url.into(), Asked::Got);
    }

    /// Asking didn't work.
    pub fn failed(&mut self, url: &str, why: Failure) {
        self.asked.insert(url.into(), Asked::Failed(why));
    }

    /// That a person asked to see a marked post's picture, for the rest of the session (1.7).
    pub fn reveal(&mut self, post: &str) {
        self.revealed.insert(post.into());
    }

    /// Whether its picture may be fetched and shown.
    pub fn revealed(&self, post: &str) -> bool {
        self.revealed.contains(post)
    }
}

/// The passages a post or comment hides behind a `Spoiler`, opened by a person (1.7).
///
/// It is keyed by the thing the words belong to and which hidden passage of it this is, as
/// `reddit` numbers them when it writes the link — the same pair the address carries.
/// Opening one is for the session: a passage that was read doesn't hide itself again.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Spoilers {
    open: BTreeSet<(String, usize)>,
}
impl Spoilers {
    /// That a person opened one. Says whether that was new, so that nothing is rebuilt for
    /// a passage that was already showing.
    pub fn open(&mut self, id: &str, at: usize) -> bool {
        self.open.insert((id.into(), at))
    }

    /// Whether its words are showing.
    pub fn shown(&self, id: &str, at: usize) -> bool {
        self.open.contains(&(id.into(), at))
    }
}

/// What is shown, and what is remembered: the whole of it that isn't a control.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Model {
    pub groups: Groups,
    pub list: Option<List>,
    pub thread: Option<Thread>,
    pub read: Read,
    /// What has been asked about the pictures of the posts read this session (1.7).
    pub pictures: Pictures,
    /// The hidden passages a person has opened (1.7).
    pub spoilers: Spoilers,
    /// The next generation for either pane. Each bumps it when the user moves, so that
    /// an answer to where they were is dropped (2.4).
    generation: u64,
}

impl Model {
    /// That a group, a person or a search was opened: the list starts again, and the row
    /// goes into `Other` if it belongs there (1.4). The thread is left as it is —
    /// 1.5 says nothing about closing it when the list moves on.
    pub fn open(&mut self, target: &Target) -> Option<request::Request> {
        self.open_view(target.view())
    }

    /// That the user went somewhere, said as the view rather than the place: a group is
    /// read the way it was last left (2.6), which is only in the view. A search is a
    /// list like any other, and comes here the same way (1.10).
    pub fn open_view(&mut self, view: View) -> Option<request::Request> {
        let asking = view.request(None)?;
        if let Some(target) = view.target() {
            self.groups.opened(&target);
        }
        self.generation += 1;
        self.list = Some(List::new(view, self.generation));
        Some(asking)
    }

    /// That a search was started (1.10), which is a list like any other and replaces
    /// what was there.
    pub fn search(&mut self, view: View) -> Option<request::Request> {
        let asking = view.request(None)?;
        self.generation += 1;
        self.list = Some(List::new(view, self.generation));
        Some(asking)
    }

    /// That a post was opened (1.5, 1.6). The thread starts as the post alone; the post
    /// is marked read with the numbers it had before it was opened, as 2.6 says. `at` is
    /// the time, which the window knows and a test passes.
    pub fn open_post(&mut self, post: &Post, at: i64, sort: CommentSort) -> request::Request {
        self.generation += 1;
        let asking = Thread::new(post.clone(), sort, self.generation);
        let request = asking.request();
        // Built with the old values first, then marked.
        self.read.opened(&post.id, at, post.comments);
        self.thread = Some(asking);
        request
    }

    /// That a thread was opened from an address the person pasted (1.9). Nothing is
    /// marked read by it yet: what the post is, and how many comments it has, comes with
    /// the answer, and that is what marks it (2.6).
    pub fn open_link(&mut self, group: &str, link: &str, sort: CommentSort) -> request::Request {
        self.generation += 1;
        let thread = Thread::seeking(group, link, sort, self.generation);
        let asking = thread.request();
        self.thread = Some(thread);
        asking
    }

    /// That the reading pane has nothing in it.
    pub fn close_thread(&mut self) -> Option<Thread> {
        self.current_thread_clear();
        self.thread.take()
    }

    /// An answer, sent to whichever pane it belongs to, and dropped if it is from a
    /// generation the user has left (2.4).
    pub fn got(&mut self, reply: &Reply) -> Changed {
        let mut changed = Changed::default();
        match &reply.answer {
            Answer::Listing(page) => {
                if let Some(list) = self.list.as_mut() {
                    changed.list = list.got(reply.generation, page);
                }
            }
            Answer::Thread(_) => {
                if let Some(thread) = self.thread.as_mut() {
                    changed.thread = thread.got(reply);
                    changed.closed = thread.generation != reply.generation;
                }
            }
            // A failure is for the reading pane when a thread is open and waiting, and
            // for the list otherwise: the window asks for one or the other, and this is
            // which one was waiting.
            Answer::Failed(why) => {
                let waiting = self.thread.as_ref().is_some_and(|thread| thread.waiting());
                let mut took = false;
                if let (true, Some(thread)) = (waiting, self.thread.as_mut()) {
                    took = thread.failed(reply.generation);
                }
                if took {
                    changed.thread = true;
                } else if let Some(list) = self.list.as_mut() {
                    changed.list = list.failed(reply.generation, why);
                }
            }
            Answer::More(things) => {
                if let Some(thread) = self.thread.as_mut() {
                    changed.thread = thread.filled_where(things);
                }
            }
            Answer::Subs(subs) => {
                self.groups.set_subscribed(subs.clone());
                changed.groups = true;
            }
            Answer::Me(me) => {
                self.groups.signed_in(me.signed_in());
                changed.groups = true;
            }
            Answer::Wrote(wrote) => {
                changed = self.wrote(wrote);
            }
            Answer::Health | Answer::Accounts(_) | Answer::About(_) | Answer::Picture(_) => {}
        }
        changed
    }

    /// Asking for the open thread's comments again: another sort, or new comments (1.6).
    /// The generation goes with the ask, so the answer that comes back is this one's,
    /// and anything still on its way from the last is too old (2.4).
    pub fn refresh_thread(&mut self) -> Option<request::Request> {
        let thread = self.thread.as_mut()?;
        self.generation += 1;
        thread.generation = self.generation;
        Some(thread.request())
    }

    /// That a `more` row's answer came back for a path the window kept.
    pub fn filled(&mut self, path: &Path, things: &[Thing]) -> bool {
        self.thread
            .as_mut()
            .is_some_and(|thread| thread.filled(path, things))
    }

    /// That a vote was asked for (1.8). A comment is only in the thread; a post is in the
    /// list, and the one being read is in the reading pane as well. Both say its points,
    /// so both change at once — and one thing is asked of the server for both.
    pub fn vote(&mut self, id: &str, dir: Vote) -> Option<request::Request> {
        let in_thread = self
            .thread
            .as_ref()
            .is_some_and(|thread| thread.has(id) || thread.post.id == id);
        let asking = if in_thread {
            self.thread.as_mut().and_then(|thread| thread.vote(id, dir))
        } else {
            None
        };
        let in_list = self.list.as_ref().is_some_and(|list| list.has(id));
        let asked = if in_list {
            self.list.as_mut().and_then(|list| list.vote(id, dir))
        } else {
            None
        };
        asking.or(asked)
    }

    /// What a thing says it was voted as (1.8), which is what says whether the next vote
    /// adds one or takes it back. Nothing here is `None` twice over by accident: the
    /// outer `None` is a thing this window doesn't have, and the inner one is a thing
    /// nobody has voted on.
    pub fn likes(&self, id: &str) -> Option<Option<bool>> {
        if let Some(thread) = self.thread.as_ref() {
            if thread.post.id == id {
                return Some(thread.post.likes);
            }
            if let Some(node) = thread.comment(id) {
                return Some(node.likes);
            }
        }
        self.list.as_ref().and_then(|list| {
            list.posts
                .iter()
                .find(|post| post.id == id)
                .map(|post| post.likes)
        })
    }

    /// That a vote didn't work, which is where a vote is taken back (1.8). The window
    /// says this for any write that failed, and it is only the votes that remember.
    pub fn failed_write(&mut self, id: &str) {
        if let Some(thread) = self.thread.as_mut() {
            thread.voted(id, false);
        }
        if let Some(list) = self.list.as_mut() {
            list.voted(id, false);
        }
    }

    /// That a write worked, which is what keeps a vote's new numbers.
    pub fn wrote_ok(&mut self, id: &str) {
        if let Some(thread) = self.thread.as_mut() {
            thread.voted(id, true);
        }
        if let Some(list) = self.list.as_mut() {
            list.voted(id, true);
        }
    }

    /// A comment that was just written (1.8). It goes under its parent and becomes the
    /// current one; a thread that isn't open, or a comment that arrived where nothing
    /// is, changes nothing.
    pub fn added(&mut self, made: &api::Made, at: i64) -> Changed {
        let shown = self
            .thread
            .as_mut()
            .is_some_and(|thread| thread.added(made, at));
        Changed {
            thread: shown,
            ..Changed::default()
        }
    }

    /// A post that was just written (1.8). Nothing is shown of it here: the window opens
    /// the group by New and reads the new post from there, which is the only way its
    /// own words and its place in the list are the server's rather than a guess.
    pub fn posted(&mut self) -> Changed {
        Changed::default()
    }

    /// What a write did to the state that isn't a vote.
    fn wrote(&mut self, wrote: &api::Write) -> Changed {
        match wrote {
            // A subscribe is a row moving between the headings (1.8).
            api::Write::Done { .. } => Changed::default(),
            api::Write::Refused(_) => Changed::default(),
        }
    }

    fn current_thread_clear(&mut self) {
        if let Some(thread) = self.thread.as_mut() {
            thread.current = None;
        }
    }

    /// The generation the next thing asked for belongs to.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// That a post was marked read, or unread again (1.9), with the list rebuilt for it.
    pub fn mark_read(&mut self, id: &str, read: bool, at: i64) -> Changed {
        match read {
            true => {
                let Some(post) = self
                    .list
                    .as_ref()
                    .and_then(|list| list.posts.iter().find(|p| p.id == id))
                    .cloned()
                else {
                    self.read.mark_unread(id);
                    return Changed {
                        list: true,
                        ..Changed::default()
                    };
                };
                self.read.mark_read(&post, at);
            }
            false => self.read.mark_unread(id),
        }
        Changed {
            list: true,
            ..Changed::default()
        }
    }

    /// Mark all read (1.9): everything loaded, as it is now. How many it marked, because
    /// the status line says so.
    pub fn mark_all_read(&mut self, at: i64) -> usize {
        let posts = self
            .list
            .as_ref()
            .map(|list| list.posts.clone())
            .unwrap_or_default();
        self.read.mark_all_read(&posts, at)
    }
}

/// Puts a comment among the replies of the comment with this id, however deep it is (1.8).
fn put_under(things: &mut [Thing], id: &str, node: api::Node) -> bool {
    for child in things.iter_mut() {
        let Thing::Comment(here) = child else {
            continue;
        };
        if here.id == id {
            here.children.push(Thing::Comment(Box::new(node)));
            return true;
        }
        if put_under(&mut here.children, id, node.clone()) {
            return true;
        }
    }
    false
}
