//! What the task list and the Inbox mean, as pure functions on what the server said: the rules of
//! `windows/Webb.Core/Rules.cs` and `TaskHierarchy.cs`, and `web/src/`, set out in PARITY.md section 5. Nothing here uses
//! the UI or the network. Rules that say something for the user return a value, and `words` says it.
use alloc::{
    collections::{BTreeMap, BTreeSet},
    format,
    string::{String, ToString},
    vec::Vec,
};
use crate::api::{InboxItem, Permission, Session};
use serde_json::Value;

/// A week, for what counts as older.
const OLDER_AFTER: i64 = 7 * 24 * 3600 * 1000;

/// Which tasks a list is of.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Tasks,
    Agents,
    Archived,
}

/// What a list of tasks is narrowed to. An empty `machine` or `harness` means any.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskFilter {
    pub mode: Mode,
    pub query: String,
    pub machine: String,
    pub harness: String,
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Bool(flag) => *flag,
        Value::String(text) => !text.is_empty(),
        Value::Number(number) => number.as_f64() != Some(0.0),
        Value::Object(_) | Value::Array(_) => true,
        Value::Null => false,
    }
}

impl Session {
    /// A resident agent, not one of the user's tasks.
    pub fn is_agent(&self) -> bool {
        self.ext.get("agent").is_some_and(truthy)
    }
    /// An agent started it for itself, not because the user asked.
    pub fn agent_made(&self) -> bool {
        self.launched_by.is_some() || (self.spawned_by_agent && self.user_asked == Some(false))
    }
    pub fn needs_user(&self) -> bool {
        self.pending_permissions > 0 || self.open_asks > 0 || self.awaiting()
    }
    fn awaiting(&self) -> bool {
        matches!(self.state.as_str(), "awaitingApproval" | "awaitingInput")
    }
    /// When a running task said it would wake, in milliseconds since 1970.
    pub fn waiting_until(&self) -> Option<i64> {
        if self.state != "running" {
            return None;
        }
        let until = self.ext.get("waitingUntil")?;
        until.as_i64().or_else(|| until.as_f64().map(|n| n as i64))
    }
    pub fn is_working(&self) -> bool {
        self.working_with(self.subagents_running)
    }
    fn working_with(&self, subagents: i64) -> bool {
        (self.state == "running" && self.waiting_until().is_none()) || subagents > 0 || self.background_tasks_running > 0
    }
    /// How many tasks it started are still going.
    pub fn waiting_on_tasks(&self) -> i64 {
        self.tasks_running + self.tasks_waiting
    }
    pub fn is_busy(&self) -> bool {
        self.busy_with(self.subagents_running)
    }
    fn busy_with(&self, subagents: i64) -> bool {
        self.working_with(subagents) || self.awaiting() || self.waiting_on_tasks() > 0
    }
}

/// Curly quotes and straight ones find each other, as phones type one and keyboards the other.
pub fn fold_quotes(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\u{2018}' | '\u{2019}' => '\'',
            '\u{201c}' | '\u{201d}' => '"',
            c => c,
        })
        .collect()
}

/// A plain Unicode fold. `oscar-intl` does this by language, for text that's shown; this only compares.
pub(crate) fn folded(text: &str) -> String {
    text.chars().flat_map(char::to_lowercase).collect()
}

/// `"1327"` or `"#1327"`: a task's number. No more than 9 digits, and only ASCII ones.
pub fn task_number(query: &str) -> Option<i64> {
    let query = query.trim();
    let digits = query.trim_start_matches('#');
    if query.len() - digits.len() > 1 || digits.is_empty() || digits.len() > 9 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// A session as the hierarchy sees it, without copying it: a parent counts as doing what the tasks under it do.
#[derive(Clone, Copy)]
struct Projected<'a> {
    session: &'a Session,
    /// It's listed at the top as its parent isn't here.
    orphaned: bool,
    pending_permissions: i64,
    subagents_running: i64,
}
impl<'a> Projected<'a> {
    fn plain(session: &'a Session) -> Self {
        Self { session, orphaned: false, pending_permissions: session.pending_permissions, subagents_running: session.subagents_running }
    }
    fn needs_user(&self) -> bool {
        self.pending_permissions > 0 || self.session.open_asks > 0 || self.session.awaiting()
    }
    fn is_busy(&self) -> bool {
        self.session.busy_with(self.subagents_running)
    }
}

fn matches_projected(view: Projected, filter: &TaskFilter) -> bool {
    let s = view.session;
    let query = fold_quotes(filter.query.trim());
    let has_query = !query.is_empty();
    (s.parent_id.is_none() || view.orphaned || (s.spawned_by_agent && filter.mode != Mode::Agents))
        && s.archived == (filter.mode == Mode::Archived)
        && s.head_seq > 0
        && (filter.machine.is_empty() || s.machine_id.as_deref() == Some(filter.machine.as_str()))
        && match filter.mode {
            Mode::Agents => s.is_agent(),
            Mode::Archived => true,
            Mode::Tasks => !s.is_agent() || has_query,
        }
        && (!filter.machine.is_empty() || has_query || filter.mode == Mode::Agents || !s.machine_default_hidden)
        && (filter.harness.is_empty() || s.harness.as_deref() == Some(filter.harness.as_str()))
        && (!has_query
            || folded(&fold_quotes(&format!("{} {} {}", s.title, s.cwd, s.project))).contains(&folded(&query))
            || task_number(&query).is_some_and(|number| s.number == number))
}

/// Whether a task belongs in this list. A row can come from anywhere: every live event carries one.
pub fn matches(session: &Session, filter: &TaskFilter) -> bool {
    matches_projected(Projected::plain(session), filter)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    NeedsYou,
    Working,
    Stopped,
    Done,
    Older,
    AgentCreated,
}

fn group_of_projected(view: Projected, filter: &TaskFilter, now: i64) -> Group {
    let s = view.session;
    if filter.mode != Mode::Agents && s.agent_made() && !view.needs_user() && !s.reply_stopped {
        Group::AgentCreated
    } else if view.needs_user() {
        Group::NeedsYou
    } else if view.is_busy() {
        Group::Working
    } else if s.reply_owed && s.reply_stopped {
        Group::Stopped
    } else if s.reply_owed {
        Group::Working
    } else if filter.query.trim().is_empty() && !s.is_agent() && now - s.order().max(s.last_activity_at.unwrap_or(0)) > OLDER_AFTER {
        Group::Older
    } else {
        Group::Done
    }
}

/// Which group a task is in, on its own. `now` is milliseconds since 1970. Only `Older` needs it: without a clock, pass 0.
pub fn group_of(session: &Session, filter: &TaskFilter, now: i64) -> Group {
    group_of_projected(Projected::plain(session), filter, now)
}

/// The tasks of a list, each with the newest prompted first. An unseen final reply doesn't hold a task back from Done:
/// see `unread`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskGroups<'a> {
    pub needs_you: Vec<&'a Session>,
    pub working: Vec<&'a Session>,
    pub stopped: Vec<&'a Session>,
    pub done: Vec<&'a Session>,
    pub older: Vec<&'a Session>,
    pub agent_created: Vec<&'a Session>,
}
impl<'a> TaskGroups<'a> {
    pub fn of(&self, group: Group) -> &[&'a Session] {
        match group {
            Group::NeedsYou => &self.needs_you,
            Group::Working => &self.working,
            Group::Stopped => &self.stopped,
            Group::Done => &self.done,
            Group::Older => &self.older,
            Group::AgentCreated => &self.agent_created,
        }
    }
    fn add(&mut self, group: Group, session: &'a Session) {
        match group {
            Group::NeedsYou => self.needs_you.push(session),
            Group::Working => self.working.push(session),
            Group::Stopped => self.stopped.push(session),
            Group::Done => self.done.push(session),
            Group::Older => self.older.push(session),
            Group::AgentCreated => self.agent_created.push(session),
        }
    }
}

/// The groups, in the order they show.
pub const GROUPS: [Group; 6] = [Group::NeedsYou, Group::Working, Group::Stopped, Group::Done, Group::Older, Group::AgentCreated];

fn grouped<'a>(mut views: Vec<Projected<'a>>, filter: &TaskFilter, now: i64) -> TaskGroups<'a> {
    views.retain(|view| matches_projected(*view, filter));
    // A stable sort, so that a tie stays as it came.
    views.sort_by_key(|view| core::cmp::Reverse(view.session.order()));
    let mut groups = TaskGroups::default();
    for view in views {
        groups.add(group_of_projected(view, filter, now), view.session);
    }
    groups
}

/// The tasks in their groups, taking each on its own. `Hierarchy::group` is what a list wants.
pub fn group<'a>(sessions: &'a [Session], filter: &TaskFilter, now: i64) -> TaskGroups<'a> {
    grouped(sessions.iter().map(Projected::plain).collect(), filter, now)
}

pub fn is_current_child(session: &Session, selected: Option<&str>) -> bool {
    session.is_busy() || session.needs_user() || session.reply_stopped || session.state == "error" || Some(session.id.as_str()) == selected
}

/// What a row says a task is doing. `words::status` says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskStatus {
    None,
    NeedsApproval,
    WaitingForYou,
    Error,
    /// Until this time, in milliseconds since 1970. It isn't said as how long from now.
    WaitingUntil(i64),
    Thinking,
    Responding,
    WaitingForTask,
    Compacting,
    Working,
    WaitingOnTasks(i64),
    BackgroundTasks(i64),
    SubagentsRunning(i64),
    /// An agent that's idle.
    Waiting,
    /// A task under it needs the user.
    SubagentNeedsYou,
    /// A task under it is busy.
    SubagentsWorking,
}

/// What a task itself is doing, the first of these that fits.
pub fn task_status(s: &Session) -> TaskStatus {
    if s.pending_permissions > 0 || s.state == "awaitingApproval" {
        return TaskStatus::NeedsApproval;
    }
    if s.state == "awaitingInput" {
        return TaskStatus::WaitingForYou;
    }
    if s.state == "error" {
        return TaskStatus::Error;
    }
    if let Some(until) = s.waiting_until() {
        return TaskStatus::WaitingUntil(until);
    }
    if s.state == "running" {
        return match s.activity.as_deref() {
            Some("thinking") => TaskStatus::Thinking,
            Some("responding") => TaskStatus::Responding,
            Some("waiting") => TaskStatus::WaitingForTask,
            Some("compacting") => TaskStatus::Compacting,
            _ => TaskStatus::Working,
        };
    }
    if s.waiting_on_tasks() > 0 {
        return TaskStatus::WaitingOnTasks(s.waiting_on_tasks());
    }
    if s.background_tasks_running > 0 {
        return TaskStatus::BackgroundTasks(s.background_tasks_running);
    }
    if s.subagents_running > 0 {
        return TaskStatus::SubagentsRunning(s.subagents_running);
    }
    if s.is_agent() && s.state == "idle" {
        return TaskStatus::Waiting;
    }
    TaskStatus::None
}

const AMBER: u32 = 0xa16207;
const RED: u32 = 0xb91c1c;
const GREEN: u32 = 0x15803d;
const SLATE: u32 = 0x5b6370;

/// The color of a row's status, given what `Hierarchy::status` said of it.
pub fn status_color(session: &Session, status: TaskStatus) -> u32 {
    if session.needs_user() || status == TaskStatus::SubagentNeedsYou {
        AMBER
    } else if session.state == "error" {
        RED
    } else if session.is_working() || status == TaskStatus::SubagentsWorking {
        GREEN
    } else {
        SLATE
    }
}

/// A machine's color: a name from the server's palette or `#rrggbb`, and anything else is grey.
pub fn machine_color(color: Option<&str>) -> u32 {
    match color {
        Some("blue") => 0x1d4ed8,
        Some("green") => GREEN,
        Some("red") => RED,
        Some("purple") => 0x7e22ce,
        Some("amber") => AMBER,
        Some("pink") => 0xbe185d,
        Some("teal") => 0x0f766e,
        Some("indigo") => 0x4338ca,
        Some("brown") => 0x7c4a1e,
        Some("olive") => 0x4d7c0f,
        Some(hex) => hex
            .strip_prefix('#')
            .filter(|digits| digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit()))
            .and_then(|digits| u32::from_str_radix(digits, 16).ok())
            .unwrap_or(SLATE),
        None => SLATE,
    }
}

/// How bright a color looks, for working out contrast: the usual formula, with a cubic that's within a fraction of a
/// percent of its power, which needs no standard library.
fn luminance(color: u32) -> f32 {
    let channel = |shift: u32| {
        let c = ((color >> shift) & 0xff) as f32 / 255.0;
        c * (c * (c * 0.305_306 + 0.682_171) + 0.012_523)
    };
    0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
}

/// A color from the server, darkened or lightened until it can be read on this surface.
pub fn readable_on(color: u32, surface: u32) -> u32 {
    let contrast = |color: u32| {
        let (a, b) = (luminance(color), luminance(surface));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    };
    let target: u32 = if luminance(surface) > 0.18 { 0 } else { 0xffffff };
    let mut color = color & 0xffffff;
    // An eighth of the way at a time, which keeps as much of the color as can be kept, and reaches the target in the end.
    for _ in 0..64 {
        if contrast(color) >= 4.5 {
            break;
        }
        let toward = |shift: u32| (((color >> shift) & 0xff) * 7 + ((target >> shift) & 0xff)) / 8;
        color = toward(16) << 16 | toward(8) << 8 | toward(0);
    }
    color
}

/// What a row of the task list has before its title.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowMark {
    /// A dot in this color, as what's happening to the task matters most.
    Status(u32),
    /// There's something new to see.
    Unread,
    None,
}

/// A task that wants the user, has failed or is working says so; otherwise a dot means what's new.
pub fn row_mark(session: &Session, status: TaskStatus, unread: bool) -> RowMark {
    let color = status_color(session, status);
    if color != SLATE {
        RowMark::Status(color)
    } else if unread {
        RowMark::Unread
    } else if status != TaskStatus::None {
        RowMark::Status(SLATE)
    } else {
        RowMark::None
    }
}

/// Whether a row has the unread dot. `seen` is the task's last activity when it was last opened here, and `seen_since`
/// when this client first ran, so that an install doesn't start with everything unread.
pub fn unread(session: &Session, seen: Option<i64>, seen_since: i64) -> bool {
    !session.is_working() && (session.last_activity_at.unwrap_or(0) > seen.unwrap_or(seen_since) || !session.reviewed)
}

/// One row of the tree under a top-level task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeRow<'a> {
    /// `None` for the "Completed" disclosure of what's under `parent`.
    pub session: Option<&'a Session>,
    pub parent: String,
    pub depth: usize,
    /// The tasks under it, or those it folds if it's "Completed".
    pub child_count: usize,
    pub expanded: bool,
    pub status: TaskStatus,
    /// The ancestors, URL-encoded and joined with `/`.
    pub trail: String,
}
impl TreeRow<'_> {
    /// What it's known by, across changes to the list.
    pub fn key(&self) -> String {
        match self.session {
            Some(session) if self.trail.is_empty() => format!("s:{}", session.id),
            Some(session) => format!("s:{}|under:{}", session.id, self.trail),
            None => format!("past:{}", self.trail),
        }
    }
}

/// The tasks and the tasks under them. Parents come from server ids and from asking the server, never from titles. The
/// tree stays flat, as rows of a list.
pub struct Hierarchy<'a> {
    nodes: BTreeMap<&'a str, &'a Session>,
    children: BTreeMap<&'a str, Vec<&'a Session>>,
    loaded: BTreeSet<&'a str>,
}

impl<'a> Hierarchy<'a> {
    /// `list` is what the list has, and `loaded` the answers to `GET /api/sessions?parent=`, by parent. The list's copy of a
    /// task wins, being the one the live stream keeps.
    pub fn new(list: &'a [Session], loaded: &'a BTreeMap<String, Vec<Session>>) -> Self {
        let mut nodes: BTreeMap<&str, &Session> = BTreeMap::new();
        for session in loaded.values().flatten().chain(list) {
            nodes.insert(&session.id, session);
        }
        let parents: BTreeSet<&str> = loaded.keys().map(String::as_str).collect();
        let mut edges: BTreeSet<(&str, &str)> = BTreeSet::new();
        for (parent, children) in loaded {
            edges.extend(children.iter().map(|child| (parent.as_str(), child.id.as_str())));
        }
        for session in nodes.values() {
            // A parent the server has answered for is taken at its word.
            let parent = session.parent_id.as_deref().or(session.launched_by.as_deref());
            if let Some(parent) = parent.filter(|parent| !parents.contains(parent)) {
                edges.insert((parent, session.id.as_str()));
            }
        }
        let mut children: BTreeMap<&str, Vec<&Session>> = BTreeMap::new();
        for (parent, child) in edges {
            if parent != child
                && let Some(session) = nodes.get(child).filter(|session| session.head_seq > 0)
            {
                children.entry(parent).or_default().push(session);
            }
        }
        for list in children.values_mut() {
            list.sort_by(|a, b| a.created_at.unwrap_or(0).cmp(&b.created_at.unwrap_or(0)).then_with(|| a.id.cmp(&b.id)));
        }
        Self { nodes, children, loaded: parents }
    }

    pub fn children(&self, parent: &str) -> &[&'a Session] {
        self.children.get(parent).map_or(&[], Vec::as_slice)
    }

    /// How many are under it. Once the server has been asked, its answer beats a stale count.
    pub fn child_count(&self, session: &Session) -> usize {
        let known = self.children(&session.id).len();
        if self.loaded.contains(session.id.as_str()) { known } else { (session.children.max(0) as usize).max(known) }
    }

    /// Whether anything under it fits. A malformed cycle ends.
    fn descendant(&self, id: &str, wanted: &dyn Fn(&Session) -> bool, path: &mut BTreeSet<String>) -> bool {
        if !path.insert(id.to_string()) {
            return false;
        }
        let found = self.children(id).iter().any(|s| !path.contains(&s.id) && (wanted(s) || self.descendant(&s.id, wanted, path)));
        path.remove(id);
        found
    }
    fn any_under(&self, id: &str, wanted: &dyn Fn(&Session) -> bool) -> bool {
        self.descendant(id, wanted, &mut BTreeSet::new())
    }

    /// What its row says: a parent mustn't look finished while something under it isn't.
    pub fn status(&self, session: &Session) -> TaskStatus {
        if session.needs_user() {
            task_status(session)
        } else if self.any_under(&session.id, &Session::needs_user) {
            TaskStatus::SubagentNeedsYou
        } else if session.is_busy() {
            task_status(session)
        } else if self.any_under(&session.id, &Session::is_busy) {
            TaskStatus::SubagentsWorking
        } else {
            task_status(session)
        }
    }

    /// The tasks of a list in their groups. A parent counts as needing the user if something under it does, and as
    /// working if something under it is busy; `selected` and what needs the user show even if their parent isn't loaded.
    pub fn group(&self, filter: &TaskFilter, selected: Option<&str>, now: i64) -> TaskGroups<'a> {
        let views = self
            .nodes
            .values()
            .map(|session| {
                let session: &'a Session = session;
                let orphaned = session.parent_id.as_deref().is_some_and(|parent| !self.nodes.contains_key(parent))
                    && (session.needs_user() || Some(session.id.as_str()) == selected);
                let stays = |count: i64, below: &dyn Fn(&Session) -> bool| {
                    if count > 0 || self.any_under(&session.id, below) { count.max(1) } else { 0 }
                };
                Projected {
                    session,
                    orphaned,
                    pending_permissions: stays(session.pending_permissions, &Session::needs_user),
                    subagents_running: stays(session.subagents_running, &Session::is_busy),
                }
            })
            .collect();
        grouped(views, filter, now)
    }

    /// The rows of a top-level task and what's open under it. Rows open for attention or the selection, unless they've
    /// been explicitly closed: an explicit collapse wins until something intentional clears it from `collapsed`. `expanded`
    /// are the rows opened by hand, and `completed` the tasks whose "Completed" disclosure is open.
    pub fn rows(
        &self,
        root: &'a Session,
        expanded: &BTreeSet<String>,
        completed: &BTreeSet<String>,
        selected: Option<&str>,
        collapsed: &BTreeSet<String>,
    ) -> Vec<TreeRow<'a>> {
        let mut rows = Vec::new();
        let mut path = BTreeSet::new();
        self.walk(root, String::new(), 0, String::new(), expanded, completed, selected, collapsed, &mut path, &mut rows);
        rows
    }

    #[allow(clippy::too_many_arguments)]
    fn walk(
        &self,
        session: &'a Session,
        parent: String,
        depth: usize,
        trail: String,
        expanded: &BTreeSet<String>,
        completed: &BTreeSet<String>,
        selected: Option<&str>,
        collapsed: &BTreeSet<String>,
        path: &mut BTreeSet<String>,
        rows: &mut Vec<TreeRow<'a>>,
    ) {
        if !path.insert(session.id.clone()) {
            return;
        }
        let is_selected = |s: &Session| Some(s.id.as_str()) == selected;
        let open = expanded.contains(&session.id)
            || (!collapsed.contains(&session.id) && (self.any_under(&session.id, &Session::needs_user) || self.any_under(&session.id, &is_selected)));
        let location = format!("{trail}/{}", crate::route::encoded(&session.id));
        rows.push(TreeRow {
            session: Some(session),
            parent,
            depth,
            child_count: self.child_count(session),
            expanded: open,
            status: self.status(session),
            trail,
        });
        if open {
            let list: Vec<&'a Session> = self.children(&session.id).iter().copied().filter(|child| !path.contains(&child.id)).collect();
            let current = |child: &Session| {
                is_current_child(child, selected) || self.any_under(&child.id, &|s: &Session| s.is_busy() || s.needs_user() || is_selected(s))
            };
            let (now, past): (Vec<&'a Session>, Vec<&'a Session>) = list.into_iter().partition(|child| current(child));
            for child in now {
                self.walk(child, session.id.clone(), depth + 1, location.clone(), expanded, completed, selected, collapsed, path, rows);
            }
            if !past.is_empty() {
                let folded_open = completed.contains(&session.id);
                rows.push(TreeRow {
                    session: None,
                    parent: session.id.clone(),
                    depth: depth + 1,
                    child_count: past.len(),
                    expanded: folded_open,
                    status: TaskStatus::None,
                    trail: location.clone(),
                });
                if folded_open {
                    for child in past {
                        self.walk(child, session.id.clone(), depth + 1, location.clone(), expanded, completed, selected, collapsed, path, rows);
                    }
                }
            }
        }
        path.remove(&session.id);
    }
}

/// Whether a live row is one of a parent's loaded children.
pub fn belongs_under(session: &Session, parent: &str) -> bool {
    session.parent_id.as_deref() == Some(parent) || (session.parent_id.is_none() && session.launched_by.as_deref() == Some(parent))
}

/// A list fetched, with what the live stream has said of any task since the fetch began, which is newer.
pub fn merge_fetched(fetched: Vec<Session>, mut changed: Vec<Session>) -> Vec<Session> {
    let mut merged = Vec::with_capacity(fetched.len() + changed.len());
    for session in fetched {
        match changed.iter().position(|newer| newer.id == session.id) {
            Some(at) => merged.push(changed.swap_remove(at)),
            None => merged.push(session),
        }
    }
    merged.append(&mut changed);
    merged
}

/// What the message box can do for a task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ComposerRules {
    /// An ended task resumes with the message. A subagent can't on its own.
    pub resume: bool,
    pub can_send: bool,
    /// It takes changes of model and so on: a running one if its daemon can, and an ended one when it resumes.
    /// It needs to know what the machine offers.
    pub configurable: bool,
    pub fast_mode_available: bool,
    pub can_interrupt: bool,
}

/// `has_models` is whether the machine has said what its harness offers.
pub fn composer(session: &Session, has_models: bool) -> ComposerRules {
    let can = session.control.can;
    let resume = !session.live && session.harness.is_some() && session.relation.as_deref() != Some("subagent");
    ComposerRules {
        resume,
        can_send: resume || can.send,
        configurable: has_models && (resume || can.configure),
        fast_mode_available: resume || can.configure_fast_mode,
        can_interrupt: can.interrupt && matches!(session.state.as_str(), "running" | "awaitingApproval" | "awaitingInput"),
    }
}

/// An open item that waits on the user, not just one to read.
pub fn waits_on_user(item: &InboxItem) -> bool {
    item.state == "open"
        && (item.requires_response
            || item.kind != "message"
            || item.needs.as_deref().is_some_and(|needs| !needs.is_empty())
            || item.proposal.is_some() && !item.run.as_ref().is_some_and(|run| run.landed()))
}

/// The number on the Inbox.
pub fn badge_count(items: &[InboxItem], permissions: &[Permission]) -> usize {
    let items = items.iter().filter(|i| (i.state == "open" && (i.seen_at.is_none() || waits_on_user(i))) || (i.state == "notified" && i.seen_at.is_none()));
    items.count() + permissions.iter().filter(|p| p.state == "pending").count()
}

pub fn shows_unread_dot(item: &InboxItem) -> bool {
    matches!(item.state.as_str(), "open" | "notified") && item.seen_at.is_none()
}

/// What's newly on screen, to mark as seen. Only while the Inbox is showing with the window active.
pub fn unseen_shown_ids(shown: &[InboxItem], inbox_on_screen: bool, active: bool) -> Vec<String> {
    if !inbox_on_screen || !active {
        return Vec::new();
    }
    let mut ids: Vec<String> = Vec::new();
    for item in shown.iter().filter(|i| i.state == "open" && i.seen_at.is_none()) {
        if !ids.contains(&item.id) {
            ids.push(item.id.clone());
        }
    }
    ids
}

/// The key of an Inbox row: `i:ID` for a need, `c:ID` once it's closed, and `p:ID` for a permission.
pub fn inbox_key(item: &InboxItem) -> String {
    let open = item.state == "open" || (item.state == "notified" && item.seen_at.is_none());
    format!("{}{}", if open { "i:" } else { "c:" }, item.id)
}

/// What the Inbox opens on when the user goes to it: only then, never on a decision or a live event. If what was open
/// has closed, it's the newest need, and any other row stays as it is.
pub fn entry_selection(chosen: Option<&str>, items: &[InboxItem], permissions: &[Permission]) -> Option<String> {
    let mut needs: Vec<(String, i64)> = items
        .iter()
        .filter(|i| i.state == "open" || (i.state == "notified" && i.seen_at.is_none()))
        .map(|i| (format!("i:{}", i.id), i.created_at))
        .collect();
    needs.extend(permissions.iter().filter(|p| p.state == "pending").map(|p| (format!("p:{}", p.id), p.created_at)));
    let has = |key: &str| needs.iter().any(|(need, _)| need == key);
    if let Some(id) = chosen.and_then(|c| c.strip_prefix("c:")) {
        let reopened = format!("i:{id}");
        if has(&reopened) {
            return Some(reopened);
        }
    }
    match chosen {
        None => return None,
        Some(key) if has(key) || !(key.starts_with("i:") || key.starts_with("c:") || key.starts_with("p:")) => return Some(key.to_string()),
        _ => {}
    }
    needs.into_iter().max_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0))).map(|(key, _)| key)
}

/// What a row of the Inbox says of something: `heading` is `None` if it says nothing itself, and `words::item_kind` names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InboxContent {
    pub heading: Option<String>,
    pub preview: String,
}

/// Openings that say nothing about what's in a message.
const BOILERPLATE: [&str; 16] = [
    "summary", "update", "status update", "progress update", "report", "message", "context", "details", "question", "questions", "approval",
    "action required", "result", "completed", "done", "needs you",
];
const HEADING_LIMIT: usize = 160;
const PREVIEW_LIMIT: usize = 280;
/// Rows need a bounded preview, not a second reading of the whole document.
const READ_LIMIT: usize = 16 << 10;

fn trimmed_end(line: &str) -> &str {
    line.trim_end_matches([':', '.', ' '])
}

fn meaningful(line: &str) -> bool {
    let starts = |prefix: &str| line.get(..prefix.len()).is_some_and(|start| start.eq_ignore_ascii_case(prefix));
    let bare_address = (starts("http://") || starts("https://") || starts("mailto:") || starts("www.")) && !line.chars().any(char::is_whitespace);
    !line.is_empty()
        && !BOILERPLATE.iter().any(|word| word.eq_ignore_ascii_case(trimmed_end(line)))
        && !bare_address
        && !line.chars().all(|c| matches!(c, '-' | '=' | '|') || c.is_whitespace())
}

fn plain_lines(source: &str) -> Vec<String> {
    let mut end = source.len().min(READ_LIMIT);
    while !source.is_char_boundary(end) {
        end -= 1;
    }
    crate::markdown::plain_lines(&source[..end])
}

/// The start of a text, of at most this many graphemes, with an ellipsis if there was more.
pub fn clipped(text: &str, most: usize) -> String {
    let mut end = 0;
    for count in 0.. {
        if end >= text.len() {
            return text.to_string();
        }
        if count == most {
            break;
        }
        end = oscar_text::clean::next_grapheme(text, end);
    }
    format!("{}…", text[..end].trim_end())
}

fn first_meaningful(source: &str) -> Option<String> {
    plain_lines(source).into_iter().find(|line| meaningful(line))
}

/// `preferred` says what it's about if it can, and then the text does, and then `fallback`.
fn content(text: &str, preferred: Option<&str>, fallback: Option<String>) -> InboxContent {
    let lines = plain_lines(text);
    let heading = preferred.and_then(first_meaningful).or_else(|| lines.iter().find(|line| meaningful(line)).cloned()).or(fallback);
    let same = |line: &str| heading.as_deref().is_some_and(|heading| folded(trimmed_end(line)) == folded(trimmed_end(heading)));
    let start = lines.iter().position(|line| meaningful(line) && !same(line)).unwrap_or(lines.len());
    InboxContent { heading: heading.as_deref().map(|heading| clipped(heading, HEADING_LIMIT)), preview: clipped(&lines[start..].join(" "), PREVIEW_LIMIT) }
}

fn first_question(questions: &[crate::api::Question]) -> Option<&str> {
    questions.iter().map(|question| question.text.as_str()).find(|text| !text.trim().is_empty())
}

pub fn inbox_content(item: &InboxItem) -> InboxContent {
    let preferred = first_question(&item.questions).or(item.needs.as_deref());
    let tool = item.held.as_ref().and_then(|held| held.tool.as_deref()).filter(|tool| !tool.trim().is_empty());
    let fallback = match (tool, &item.proposal) {
        (Some(tool), _) => Some(plain_lines(tool).join(" ")),
        (None, Some(proposal)) if !proposal.prompt.trim().is_empty() => proposal.title.as_deref().and_then(first_meaningful),
        _ => None,
    };
    content(&item.text, preferred, fallback)
}

/// The same for a permission, whose fallback is its tool, if it has one.
pub fn permission_content(permission: &Permission) -> InboxContent {
    let tool = (!permission.tool.trim().is_empty()).then(|| plain_lines(&permission.tool).join(" "));
    content(&permission.summary, first_question(&permission.questions), tool)
}

/// What an item is, as its row says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InboxKind {
    Notification,
    Question,
    Approval,
    Need,
    Message,
}

pub fn inbox_kind(item: &InboxItem) -> InboxKind {
    if !item.notification.is_null() {
        InboxKind::Notification
    } else if item.kind == "question" {
        InboxKind::Question
    } else if item.kind == "approval" {
        InboxKind::Approval
    } else if item.needs.as_deref().is_some_and(|needs| !needs.is_empty()) {
        InboxKind::Need
    } else {
        InboxKind::Message
    }
}

/// How telling the task about something completed went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Told {
    Telling,
    Queued,
    Blocked,
    Delivered,
    Failed,
}

/// How an item ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    AnsweredInTask,
    Unread,
    Read,
    CallDelivered,
    Withdrawn,
    CompletedByTask,
    Completed(Option<Told>),
    Replied(Option<Told>),
    Answered,
    Skipped,
    Allowed,
    Denied,
    Open,
}

pub fn outcome(item: &InboxItem) -> Outcome {
    let told = || match item.handoff.as_ref().and_then(|handoff| handoff.state.as_deref()) {
        Some("pending" | "sent") => Some(Told::Telling),
        Some("accepted") => Some(Told::Queued),
        Some("blocked") => Some(Told::Blocked),
        Some("delivered") => Some(Told::Delivered),
        Some("failed" | "undeliverable") => Some(Told::Failed),
        _ => None,
    };
    let via = item.answered_via.as_deref();
    if via == Some("thread") {
        return Outcome::AnsweredInTask;
    }
    match item.state.as_str() {
        "notified" if item.seen_at.is_none() => Outcome::Unread,
        "notified" => Outcome::Read,
        "settled" if via == Some("system") => Outcome::CallDelivered,
        "dismissed" if via == Some("withdrawn") => Outcome::Withdrawn,
        "dismissed" if via == Some("agent") => Outcome::CompletedByTask,
        "dismissed" => Outcome::Completed(told()),
        "answered" if item.kind == "message" => Outcome::Replied(told()),
        "answered" => Outcome::Answered,
        "skipped" => Outcome::Skipped,
        "approved" => Outcome::Allowed,
        "denied" => Outcome::Denied,
        _ => Outcome::Open,
    }
}

/// How long ago something was. `words::age` says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Age {
    Now,
    Minutes(i64),
    Hours(i64),
    Days(i64),
    /// Too long ago for that: its date, in UTC.
    On(UtcTime),
}

/// `at` and `now` are milliseconds since 1970. `now` is `None` where the client has no clock, and then there's no age.
pub fn age(at: Option<i64>, now: Option<i64>) -> Option<Age> {
    let (at, now) = (at.filter(|at| *at != 0)?, now?);
    let round = |value: i64, by: i64| (value + by / 2) / by;
    let seconds = round((now - at).max(0), 1000);
    if seconds < 60 {
        return Some(Age::Now);
    }
    let minutes = round(seconds, 60);
    if minutes < 60 {
        return Some(Age::Minutes(minutes));
    }
    let hours = round(minutes, 60);
    if hours < 48 {
        return Some(Age::Hours(hours));
    }
    let days = round(hours, 24);
    if days < 60 {
        return Some(Age::Days(days));
    }
    Some(Age::On(utc_time(at)))
}

/// A time of day and date, in UTC: this client has no time zones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UtcTime {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
}

/// Milliseconds since 1970 as a date and time.
pub fn utc_time(ms: i64) -> UtcTime {
    let (days, ms) = (ms.div_euclid(86_400_000), ms.rem_euclid(86_400_000));
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    UtcTime { year, month, day, hour: (ms / 3_600_000) as u32, minute: (ms / 60_000 % 60) as u32 }
}
