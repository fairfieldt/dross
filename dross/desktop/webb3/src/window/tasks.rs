//! The Tasks section's list and what narrows it. What's in it comes from `rules`, whatever the server sent, so a live row
//! that isn't one of the user's tasks doesn't show.
use alloc::{collections::{BTreeMap, BTreeSet}, format, string::{String, ToString}, vec, vec::Vec};
use super::{Shared, list::Row};
use crate::{
    api::{Machine, Session},
    endpoints::{Answer, Api},
    m,
    net::{News, Request},
    route::Route,
    rules::{self, GROUPS, Group, Hierarchy, Mode, RowMark, TreeRow},
    words,
};
use oscar_ui::{
    Alert, Answer as Answered, Backend, Dir, Event, Id, Key, Mods, Msg, OpenDialog, Ui,
    widgets::{Align, Button, Column, List, ListRow, Mark, MenuEntry, MenuItem, RichLine, Row as Line, RowKind, Scroll, Select, TextArea, open_context_menu},
};

/// How long after a key to ask the server for what's been typed, in nanoseconds.
const FILTER_DELAY: u64 = 200_000_000;
/// How often the ages on the rows are brought up to date, in nanoseconds.
const AGES_EVERY: u64 = 30_000_000_000;
const MAX_FILTER: usize = 256;
/// The dot on what's new.
pub(super) const UNREAD: u32 = 0x1d4ed8;

// The marks that keep a row's detail in order.
const RIGHT_TO_LEFT: char = '\u{200f}';
const ISOLATE: char = '\u{2068}';
const END_ISOLATE: char = '\u{2069}';

// The commands of a row's menu.
const COPY_LINK: u32 = 0x5441;
const SHOW_SUBAGENTS: u32 = 0x5442;
const HIDE_SUBAGENTS: u32 = 0x5443;
const ARCHIVE: u32 = 0x5444;
const UNARCHIVE: u32 = 0x5445;

const MODES: [Mode; 3] = [Mode::Tasks, Mode::Agents, Mode::Archived];
const HARNESSES: [&str; 3] = ["claude", "codex", "pi"];
/// How far in from a row's edge its menu opens when the keyboard asks for it.
const MENU_INSET: i32 = 32;

/// What a row of the list is, by the same index as the list's.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Entry {
    /// Nothing can be done with it.
    Plain,
    Group(Group),
    Task(String),
    /// The "Completed" under this task.
    Completed(String),
    ShowMore,
    TryAgain,
}

/// What the list remembers. The disclosures start closed and aren't kept.
pub(super) struct Tasks {
    head: Id<Column>,
    filter: Id<TextArea>,
    new_button: Id<Button>,
    mode: Id<Select>,
    machine: Id<Select>,
    harness: Id<Select>,
    /// The machine of each option but the first.
    machine_ids: Vec<String>,
    /// The server's answers to what's under a task, by task.
    loaded: BTreeMap<String, Vec<Session>>,
    /// Those on their way, and those that failed, which aren't asked again until the next refresh.
    loading: BTreeSet<String>,
    failed: BTreeSet<String>,
    /// Tasks opened by hand, and closed by hand, which beats opening for attention.
    expanded: BTreeSet<String>,
    collapsed: BTreeSet<String>,
    /// Tasks whose "Completed" is open.
    completed: BTreeSet<String>,
    older_open: bool,
    agent_made_open: bool,
    entries: Vec<Entry>,
    /// A task to show, once what's known of its ancestors has come.
    revealing: Option<String>,
    /// The task whose menu is open, and the one asked about before it's archived.
    menu_task: Option<String>,
    confirming: Option<(OpenDialog, String)>,
    /// Whether more of the list is on its way, for this filter.
    more_for: Option<rules::TaskFilter>,
    /// How far down each mode's list was, and the place to go once the rows of this one have come.
    offsets: [u32; 3],
    going_to: Option<u32>,
    /// When to ask the server about the text, and to bring the ages up to date.
    refresh_at: Option<u64>,
    ages_at: Option<u64>,
    showing: bool,
    filter_focused: bool,
    /// The list is showing because of the filter, in a window that shows one pane at a time.
    finding: bool,
    /// The filter is to have the keyboard, when it has room.
    to_filter: bool,
}

fn mode_index(mode: Mode) -> usize {
    MODES.iter().position(|m| *m == mode).unwrap_or(0)
}

impl Tasks {
    pub(super) fn build<B: Backend>(ui: &mut Ui<B>, parent: Id<Column>) -> Self {
        let words = |ui: &Ui<B>, message: Msg| ui.intl().format(&message);
        let modes = vec![words(ui, m::tasks()), words(ui, m::tasks_agents()), words(ui, m::tasks_archived())];
        let machines = vec![words(ui, m::tasks_all_machines())];
        let mut harnesses = vec![words(ui, m::tasks_all_harnesses())];
        harnesses.extend(HARNESSES.iter().filter_map(|harness| words::harness(harness)).map(|name| words(ui, name)));
        let head = ui.add(parent, Column::new().gap(4));
        ui.set_visible(head, false);
        let top = ui.add(head, Line::new().gap(4).align(Align::Center));
        let filter = ui.add(top, TextArea::field().label(m::tasks_filter()).placeholder(m::tasks_filter()).max_bytes(MAX_FILTER));
        ui.set_flex(filter, 1);
        ui.report_focus(filter);
        let new_button = ui.add(top, Button::new(m::new_task()));
        let selects = ui.add(head, Line::new().gap(4));
        let mode = ui.add(selects, Select::new(m::tasks_mode(), modes).width_between(72, 120));
        ui.update(mode, |mode, _| mode.set_chosen(Some(0)));
        let machine = ui.add(selects, Select::new(m::machine(), machines).width_between(72, 160));
        ui.update(machine, |machine, _| machine.set_chosen(Some(0)));
        ui.set_flex(machine, 1);
        let harness = ui.add(selects, Select::new(m::tasks_harness_filter(), harnesses).width_between(72, 140));
        ui.update(harness, |harness, _| harness.set_chosen(Some(0)));
        ui.set_flex(harness, 1);
        Self {
            head,
            filter,
            new_button,
            mode,
            machine,
            harness,
            machine_ids: Vec::new(),
            loaded: BTreeMap::new(),
            loading: BTreeSet::new(),
            failed: BTreeSet::new(),
            expanded: BTreeSet::new(),
            collapsed: BTreeSet::new(),
            completed: BTreeSet::new(),
            older_open: false,
            agent_made_open: false,
            entries: Vec::new(),
            revealing: None,
            menu_task: None,
            confirming: None,
            more_for: None,
            offsets: [0; 3],
            going_to: None,
            refresh_at: None,
            ages_at: None,
            showing: false,
            filter_focused: false,
            finding: false,
            to_filter: false,
        }
    }

    /// Shows what narrows the list when the section is on show.
    pub(super) fn set_showing<B: Backend>(&mut self, ui: &mut Ui<B>, showing: bool) {
        self.showing = showing;
        ui.set_visible(self.head, showing);
    }

    /// The filter controls, for tests.
    pub(super) fn selects(&self) -> [Id<Select>; 3] {
        [self.mode, self.machine, self.harness]
    }

    /// Whether the list has been called up over an open task, in a window that has room for one or the other.
    pub(super) fn finding(&self) -> bool {
        self.finding
    }

    pub(super) fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        if let Some((dialog, task)) = &self.confirming
            && let Some(answer) = dialog.handle(&event)
        {
            if answer == Answered::Confirm {
                shared.ask(Request::Api(Api::Archive { session: task.clone(), archived: true }));
            }
            self.confirming = None;
            return true;
        }
        match event {
            Event::Activated(id) if id == self.new_button => shared.go_to(Route::NewTask),
            Event::Changed(id) if id == self.filter => self.filter_changed(ui, shared),
            Event::FocusChanged(id, focused) if id == self.filter => self.filter_focused = focused,
            Event::RowChosen(id, row) if id == self.mode => {
                if let Some(mode) = MODES.get(row).copied() {
                    ui.update(self.mode, |select, _| select.set_chosen(Some(row)));
                    self.set_mode(ui, shared, mode);
                }
            }
            Event::RowChosen(id, row) if id == self.machine => {
                ui.update(self.machine, |select, _| select.set_chosen(Some(row)));
                shared.filter.machine = row.checked_sub(1).and_then(|at| self.machine_ids.get(at)).cloned().unwrap_or_default();
                self.scope_changed(shared);
            }
            Event::RowChosen(id, row) if id == self.harness => {
                ui.update(self.harness, |select, _| select.set_chosen(Some(row)));
                shared.filter.harness = row.checked_sub(1).and_then(|at| HARNESSES.get(at)).map_or(String::new(), |name| name.to_string());
                self.scope_changed(shared);
            }
            Event::RowToggled(id, row) if id == shared.list && self.showing => self.toggle(ui, shared, row),
            Event::RowActivated(id, row) if id == shared.list && self.showing => self.use_row(shared, row),
            Event::ContextMenu { id, row: Some(row), x, y } if id == shared.list && self.showing => self.open_menu(ui, shared, row, x, y, false),
            Event::UnhandledKey { key: Key::Menu, .. } if self.showing => self.open_selected_menu(ui, shared),
            Event::UnhandledKey { key: Key::Function(10), mods } if self.showing && mods.has(Mods::SHIFT) => self.open_selected_menu(ui, shared),
            Event::Command(command) => return self.command(ui, shared, command),
            Event::UnhandledKey { key: Key::Character('f' | 'F'), mods } if mods.shortcut() && self.showing => self.find(shared),
            Event::UnhandledKey { key: Key::Escape, .. } if self.filter_focused => self.escape(ui, shared),
            _ => return false,
        }
        true
    }

    /// Ctrl+F: over an open task if need be, the filter's text is ready to be replaced.
    pub(super) fn find(&mut self, shared: &mut Shared) {
        self.finding = true;
        self.to_filter = true;
        shared.layout_stale = true;
    }

    /// Takes the keyboard, now that the panes have room for the filter.
    pub(super) fn laid_out<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if core::mem::take(&mut self.to_filter) {
            ui.focus(self.filter);
            ui.update(self.filter, |filter, cx| filter.select_all(cx));
        }
    }

    /// The window has gone somewhere, which is what the filter was for.
    pub(super) fn stop_finding(&mut self) {
        self.finding = false;
    }

    /// Escape in the filter takes away its text, and then the keyboard.
    fn escape<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let empty = ui.get(self.filter).is_none_or(|filter| filter.text().is_empty());
        if empty {
            self.finding = false;
            shared.layout_stale = true;
            shared.leaving_filter = true;
        } else {
            ui.update(self.filter, |filter, cx| filter.set_text(cx, ""));
            self.filter_changed(ui, shared);
        }
    }

    /// What's typed narrows the list at once. The server's asked once the typing stops.
    fn filter_changed<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let text = ui.get(self.filter).map_or(String::new(), TextArea::text);
        shared.filter.query = text;
        shared.scope_changed();
        self.more_for = None;
        self.refresh_at = Some(ui.backend().now().saturating_add(FILTER_DELAY));
    }

    fn scope_changed(&mut self, shared: &mut Shared) {
        self.more_for = None;
        self.refresh_at = None;
        shared.scope_changed();
        shared.refresh();
    }

    /// Goes to another mode's list, at the place it was left.
    fn set_mode<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, mode: Mode) {
        if shared.filter.mode == mode {
            return;
        }
        let offset = ui.get(shared.list_scroll).map_or(0, Scroll::offset);
        self.offsets[mode_index(shared.filter.mode)] = offset;
        self.going_to = Some(self.offsets[mode_index(mode)]);
        shared.filter.mode = mode;
        self.scope_changed(shared);
    }

    fn entry(&self, row: usize) -> Entry {
        self.entries.get(row).cloned().unwrap_or(Entry::Plain)
    }

    /// A row's chevron was used, or its keys.
    fn toggle<B: Backend>(&mut self, ui: &Ui<B>, shared: &mut Shared, row: usize) {
        let open = ui.get(shared.list).and_then(|list| list.row(row)).is_some_and(|row| matches!(row.kind, RowKind::Disclosure { open: true, .. }));
        match self.entry(row) {
            Entry::Group(Group::Older) => self.older_open = !open,
            Entry::Group(_) => self.agent_made_open = !open,
            Entry::Task(id) => self.set_expanded(shared, &id, !open),
            Entry::Completed(parent) if open => {
                self.completed.remove(&parent);
            }
            Entry::Completed(parent) => {
                self.completed.insert(parent);
            }
            _ => return,
        }
        shared.list_stale = true;
    }

    fn set_expanded(&mut self, shared: &mut Shared, id: &str, open: bool) {
        if open {
            self.expanded.insert(id.to_string());
            self.collapsed.remove(id);
            self.failed.remove(id);
            self.ask_children(shared, id);
        } else {
            self.expanded.remove(id);
            self.collapsed.insert(id.to_string());
        }
    }

    fn ask_children(&mut self, shared: &mut Shared, id: &str) {
        if !self.loaded.contains_key(id) && self.loading.insert(id.to_string()) {
            shared.ask(Request::Api(Api::Children(id.to_string())));
        }
    }

    /// A row that does something was used.
    fn use_row(&mut self, shared: &mut Shared, row: usize) {
        match self.entry(row) {
            Entry::ShowMore => {
                if let Some(before) = shared.older_than {
                    self.more_for = Some(shared.filter.clone());
                    shared.ask(Request::Api(Api::SessionsBefore { filter: shared.filter.clone(), before }));
                    shared.list_stale = true;
                }
            }
            Entry::TryAgain => {
                shared.refresh();
                shared.list_stale = true;
            }
            _ => {}
        }
    }

    /// The keyboard's way to a row's menu: the row selected, just below where its text starts.
    fn open_selected_menu<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &Shared) {
        let Some(row) = ui.get(shared.list).and_then(List::selected) else { return };
        let Some(info) = ui.describe().into_iter().find(|info| info.id == shared.list) else { return };
        let Some(place) = info.items.get(row).map(|item| item.rect) else { return };
        self.open_menu(ui, shared, row, place.x - info.rect.x + MENU_INSET, place.y - info.rect.y + place.h as i32, true);
    }

    fn open_menu<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &Shared, row: usize, x: i32, y: i32, by_keyboard: bool) {
        let Entry::Task(id) = self.entry(row) else { return };
        let Some(session) = self.task(shared, &id) else { return };
        let mut entries = vec![MenuEntry::Item(MenuItem::new(m::tasks_copy_link(), COPY_LINK))];
        let open = ui.get(shared.list).and_then(|list| list.row(row)).map(|row| row.kind);
        match open {
            Some(RowKind::Disclosure { open: true, .. }) => entries.push(MenuEntry::Item(MenuItem::new(m::tasks_hide_subagents(), HIDE_SUBAGENTS))),
            Some(RowKind::Disclosure { .. }) => entries.push(MenuEntry::Item(MenuItem::new(m::tasks_show_subagents(), SHOW_SUBAGENTS))),
            _ => {}
        }
        entries.push(MenuEntry::Item(if session.archived { MenuItem::new(m::tasks_unarchive(), UNARCHIVE) } else { MenuItem::new(m::tasks_archive(), ARCHIVE) }));
        self.menu_task = Some(id);
        ui.update(shared.list, |_, cx| open_context_menu(cx, entries, x, y, by_keyboard));
    }

    /// A task, wherever it was heard of.
    fn task<'a>(&'a self, shared: &'a Shared, id: &str) -> Option<&'a Session> {
        shared.session(id).or_else(|| self.loaded.values().flatten().find(|session| session.id == id))
    }

    fn command<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, command: u32) -> bool {
        if !(COPY_LINK..=UNARCHIVE).contains(&command) {
            return false;
        }
        let Some(id) = self.menu_task.take() else { return true };
        match command {
            COPY_LINK => {
                let link = format!("{}{}", shared.origin, Route::task(&id).to_hash());
                ui.update(shared.list, |_, cx| cx.set_clipboard(&link));
                shared.say(ui, m::link_copied());
            }
            SHOW_SUBAGENTS | HIDE_SUBAGENTS => {
                self.set_expanded(shared, &id, command == SHOW_SUBAGENTS);
                shared.list_stale = true;
            }
            UNARCHIVE => shared.ask(Request::Api(Api::Archive { session: id, archived: false })),
            _ => self.archive(ui, shared, id),
        }
        true
    }

    /// Archiving a task on a VM of its own deletes the VM, so it's asked about first.
    fn archive<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, id: String) {
        let machine = self.task(shared, &id).and_then(|session| session.machine_id.clone());
        let vm = shared.machines.iter().find(|m| Some(&m.id) == machine.as_ref()).and_then(|m| m.vm.as_ref());
        if vm.is_some_and(|vm| matches!(vm.state.as_str(), "creating" | "ready")) {
            let alert = Alert::new(m::tasks_archive_vm_title(), m::tasks_archive_vm()).destructive(m::tasks_archive()).open(ui);
            if let Ok(alert) = alert {
                self.confirming = Some((alert, id));
            }
            return;
        }
        shared.ask(Request::Api(Api::Archive { session: id, archived: true }));
    }

    /// Opening a task shows it, however deep it is: what was closed above it opens. An ancestor nobody has heard of yet is
    /// asked for, and this goes on when it comes.
    pub(super) fn reveal(&mut self, shared: &mut Shared, id: &str) {
        self.revealing = None;
        let mut at = id.to_string();
        let mut seen = BTreeSet::new();
        while seen.insert(at.clone()) {
            let Some(session) = self.task(shared, &at) else {
                self.revealing = Some(id.to_string());
                // The task's own page asks about the task.
                if at != id {
                    shared.ask(Request::Api(Api::Session(at)));
                }
                return;
            };
            let Some(parent) = session.parent_id.clone() else { return };
            self.expanded.insert(parent.clone());
            self.collapsed.remove(&parent);
            self.ask_children(shared, &parent);
            at = parent;
        }
    }

    pub(super) fn news<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, news: &News) {
        match news {
            // Each row under a task is as the stream last said, and goes where it now belongs.
            News::Session(session) => {
                for (parent, children) in &mut self.loaded {
                    children.retain(|child| child.id != session.id);
                    if rules::belongs_under(session, parent) {
                        children.push(session.clone());
                    }
                }
            }
            // What the user opened stays up to date.
            News::Lists { machines, .. } => {
                self.failed.clear();
                for parent in &self.expanded {
                    if self.loading.insert(parent.clone()) {
                        shared.ask(Request::Api(Api::Children(parent.clone())));
                    }
                }
                self.show_machines(ui, shared, machines);
            }
            News::Answer(Answer::Children { parent, sessions }) => {
                self.loading.remove(parent);
                self.loaded.insert(parent.clone(), sessions.clone());
            }
            News::Answer(Answer::Session(_)) => {
                if let Some(id) = self.revealing.take() {
                    self.reveal(shared, &id);
                }
            }
            News::Answer(Answer::MoreSessions(sessions)) => {
                if self.more_for.take().as_ref() == Some(&shared.filter) {
                    shared.add_page(sessions);
                }
                shared.list_stale = true;
            }
            News::ApiFailed { call: Api::Children(parent), .. } => {
                self.loading.remove(parent);
                self.failed.insert(parent.clone());
                shared.say(ui, m::tasks_subagents_failed());
            }
            News::ApiFailed { call: Api::SessionsBefore { .. }, .. } => {
                self.more_for = None;
                shared.list_stale = true;
                shared.say(ui, m::tasks_more_failed());
            }
            News::ApiFailed { call: Api::Archive { archived, .. }, .. } => {
                shared.say(ui, if *archived { m::tasks_archive_failed() } else { m::tasks_unarchive_failed() });
            }
            _ => {}
        }
    }

    /// The machine filter's options, keeping the one chosen. A machine that's gone goes from the filter too.
    fn show_machines<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, machines: &[Machine]) {
        let shown: Vec<&Machine> = machines.iter().filter(|machine| machine.vm.as_ref().is_none_or(|vm| vm.state != "deleted")).collect();
        let mut options = vec![ui.intl().format(&m::tasks_all_machines())];
        options.extend(shown.iter().map(|machine| {
            if machine.online { machine.name.clone() } else { ui.intl().format(&m::tasks_machine_offline(machine.name.as_str())) }
        }));
        self.machine_ids = shown.iter().map(|machine| machine.id.clone()).collect();
        let chosen = self.machine_ids.iter().position(|id| *id == shared.filter.machine).map(|at| at + 1);
        if chosen.is_none() && !shared.filter.machine.is_empty() {
            shared.filter.machine.clear();
            self.scope_changed(shared);
        }
        let same = ui.get(self.machine).is_some_and(|select| select.options() == options.as_slice() && select.chosen() == Some(chosen.unwrap_or(0)));
        if !same {
            ui.update(self.machine, |select, _| {
                select.set_options(options);
                select.set_chosen(Some(chosen.unwrap_or(0)));
            });
        }
    }

    pub(super) fn wake_at(&self) -> Option<u64> {
        [self.refresh_at, self.ages_at.filter(|_| self.showing)].into_iter().flatten().min()
    }

    pub(super) fn tick<B: Backend>(&mut self, _ui: &mut Ui<B>, shared: &mut Shared, now: u64) {
        if self.refresh_at.is_some_and(|at| at <= now) {
            self.refresh_at = None;
            shared.refresh();
            shared.list_stale = true;
        }
        if self.ages_at.is_some_and(|at| at <= now) {
            self.ages_at = None;
            shared.list_stale = true;
        }
    }

    /// The groups that have anything in them, and each task with what's open under it. Asks about what's open under a
    /// task when it isn't known yet.
    pub(super) fn rows<B: Backend>(&mut self, ui: &Ui<B>, shared: &mut Shared, selected: Option<&str>) -> Vec<Row> {
        let clock = shared.now();
        if clock.is_some() {
            self.ages_at = Some(ui.backend().now().saturating_add(AGES_EVERY));
        }
        let tree = Hierarchy::new(&shared.sessions, &self.loaded);
        let groups = tree.group(&shared.filter, selected, clock.unwrap_or(0));
        let filtering = !shared.filter.query.trim().is_empty();
        self.entries.clear();
        let mut rows = Vec::new();
        for group in GROUPS {
            let tasks = groups.of(group);
            if tasks.is_empty() {
                continue;
            }
            let trees = tasks.iter().map(|task| tree.rows(task, &self.expanded, &self.completed, selected, &self.collapsed));
            let open = match group {
                Group::Older => self.older_open,
                // What's being looked for mustn't be behind a chevron.
                Group::AgentCreated => self.agent_made_open || filtering,
                _ => true,
            };
            let count = ui.intl().number(tasks.len() as i64);
            let name = ui.intl().format(&words::group(group));
            let folds = matches!(group, Group::Older) || (matches!(group, Group::AgentCreated) && !filtering);
            let mut heading = if folds { Row::of(ListRow::disclosure(format!("group {group:?}"), name, open), None) } else { Row::heading(name) };
            heading.shown.trailing = count;
            // A closed group says it has news in it.
            if folds && !open && tasks.iter().any(|task| rules::unread(task, shared.store.seen(&task.id), shared.store.seen_since())) {
                heading.shown.mark = Some(Mark::Dot(UNREAD));
            }
            rows.push(heading);
            self.entries.push(if folds { Entry::Group(group) } else { Entry::Plain });
            for entries in trees {
                // A closed group still lists the task that's open, and what leads to it.
                let holds_selected = || entries.iter().any(|entry| entry.session.is_some_and(|s| Some(s.id.as_str()) == selected));
                if !open && !holds_selected() {
                    continue;
                }
                for entry in &entries {
                    let Some(session) = entry.session else {
                        let name = ui.intl().format(&m::tasks_completed());
                        let row = ListRow::disclosure(entry.key(), name, entry.expanded).trailing(ui.intl().number(entry.child_count as i64));
                        rows.push(Row::of(row, None).at_depth(entry.depth));
                        self.entries.push(Entry::Completed(entry.parent.clone()));
                        continue;
                    };
                    let wanted = entry.expanded && entry.child_count > 0 && !self.loaded.contains_key(&session.id);
                    if wanted && !self.failed.contains(&session.id) && self.loading.insert(session.id.clone()) {
                        shared.requests.push(Request::Api(Api::Children(session.id.clone())));
                    }
                    rows.push(Row::of(task_row(ui, shared, entry, session, clock), Some(Route::task(&session.id))));
                    self.entries.push(Entry::Task(session.id.clone()));
                    if wanted && self.loading.contains(&session.id) && tree.children(&session.id).is_empty() {
                        let name = ui.intl().format(&m::tasks_loading());
                        rows.push(Row::of(ListRow::message(format!("loading {}", entry.key()), name).depth(entry.depth as u8 + 1), None));
                        self.entries.push(Entry::Plain);
                    }
                }
            }
        }
        self.add_end_rows(ui, shared, &mut rows, filtering);
        rows
    }

    /// What goes at the end of the list: how to get more of it, or why there's nothing in it.
    fn add_end_rows<B: Backend>(&mut self, ui: &Ui<B>, shared: &Shared, rows: &mut Vec<Row>, filtering: bool) {
        let words = |message: Msg| ui.intl().format(&message);
        let filter = &shared.filter;
        let end = if !self.entries.is_empty() {
            if self.more_for.is_some() {
                vec![(ListRow::message("loading more", words(m::tasks_loading())), Entry::Plain)]
            } else if shared.older_than.is_some() {
                vec![(ListRow::action("show more", words(m::tasks_show_more())), Entry::ShowMore)]
            } else {
                Vec::new()
            }
        } else if shared.list_failed {
            vec![
                (ListRow::message("failed", words(m::tasks_load_failed())), Entry::Plain),
                (ListRow::action("try again", words(m::tasks_try_again())), Entry::TryAgain),
            ]
        } else if shared.listed.as_ref() != Some(filter) {
            vec![(ListRow::message("loading", words(m::tasks_loading())), Entry::Plain)]
        } else {
            let empty = if filtering || !filter.machine.is_empty() || !filter.harness.is_empty() {
                m::tasks_no_match()
            } else {
                match filter.mode {
                    Mode::Tasks => m::tasks_none(),
                    Mode::Agents => m::tasks_no_agents(),
                    Mode::Archived => m::tasks_no_archived(),
                }
            };
            vec![(ListRow::message("empty", words(empty)), Entry::Plain)]
        };
        for (row, entry) in end {
            rows.push(Row::of(row, None));
            self.entries.push(entry);
        }
    }

    /// Now that the rows are there: goes to the place a mode was left.
    pub(super) fn rows_shown<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &Shared) {
        if shared.listed.as_ref() == Some(&shared.filter)
            && let Some(offset) = self.going_to.take()
        {
            ui.update(shared.list_scroll, |scroll, cx| scroll.scroll_to_when_placed(cx, offset));
        }
    }
}

/// A task's row: what's happening to it before its title and in the detail, and how long ago at the far end.
fn task_row<B: Backend>(ui: &Ui<B>, shared: &Shared, entry: &TreeRow, session: &Session, clock: Option<i64>) -> ListRow {
    let intl = ui.intl();
    let key = entry.key();
    let title = session.label();
    let mut row = if entry.child_count > 0 {
        ListRow::disclosure(key, title, entry.expanded).chevron_only()
    } else {
        ListRow::item(key, title).chevron_room()
    };
    let unread = rules::unread(session, shared.store.seen(&session.id), shared.store.seen_since());
    row = row.depth(entry.depth.min(u8::MAX as usize) as u8).mark(match rules::row_mark(session, entry.status, unread) {
        RowMark::Status(color) => Mark::Dot(color),
        RowMark::Unread => Mark::Dot(UNREAD),
        RowMark::None => Mark::NoDot,
    });
    if let Some(age) = rules::age(session.last_activity_at, clock) {
        row = row.trailing(intl.format(&words::age(age)));
    }
    // A machine's own name and color are fresher than what a task says of it.
    let machine = shared.machines.iter().find(|machine| Some(&machine.id) == session.machine_id.as_ref());
    let machine_name = machine.map_or(session.machine.as_str(), |machine| machine.name.as_str());
    let machine_color = machine.and_then(|machine| machine.color.as_deref()).or(session.machine_color.as_deref());
    let surface = ui.theme().paper;
    let harness = session.harness.as_deref().map(|harness| words::harness(harness).map_or(harness.to_string(), |name| intl.format(&name)));
    let status = words::status(entry.status).map(|status| intl.format(&status));
    let subagents = (entry.child_count > 0).then(|| intl.format(&m::tasks_subagents(entry.child_count as i64)));
    let parts = [
        (session.project.as_str(), None),
        (machine_name, Some(rules::readable_on(rules::machine_color(machine_color), surface))),
        (harness.as_deref().unwrap_or(""), None),
        (status.as_deref().unwrap_or(""), Some(rules::readable_on(rules::status_color(session, entry.status), surface))),
        (subagents.as_deref().unwrap_or(""), None),
    ];
    // The parts read in the window's direction, each whole, whichever way its own words run.
    let mut line = RichLine::new();
    if intl.direction() == Dir::Rtl {
        line.text.push(RIGHT_TO_LEFT);
    }
    let mut first = true;
    for (part, color) in parts.into_iter().filter(|(part, _)| !part.is_empty()) {
        if !first {
            line = line.push(" · ", None);
        }
        first = false;
        line.text.push(ISOLATE);
        line = line.push(part, color);
        line.text.push(END_ISOLATE);
    }
    let when = session.last_activity_at.map(|at| words::date_time(rules::utc_time(at)));
    let tooltip: Vec<&str> = [session.cwd.as_str(), when.as_deref().unwrap_or("")].into_iter().filter(|part| !part.is_empty()).collect();
    row.detail(line).tooltip(tooltip.join(" · "))
}
