//! New task: a page in the Tasks section. Where it runs, what it runs with and the first message, kept as a draft until the
//! server has taken it. A start is saved before it's sent, and from then on it's only ever read: see `start`.
use alloc::{boxed::Box, collections::{BTreeMap, VecDeque}, string::{String, ToString}, vec::Vec};
use super::{QUIET, Shared};
use super::composer::{Choice, Editor, Heard, Picker, Uploads, model_choices, permission_choices, plain_choices};
use crate::api::{AgentModels, Machine, TaskDirs};
use crate::endpoints::{Answer, Api, NewSession, NewVm, OutPart, TaskOptions};
use crate::net::{News, Request};
use crate::route::Route;
use crate::start::{FOLLOW_EVERY, RECONNECT_AFTER, SESSION_WAIT, SavedStart, StartTracker, is_transient, session_retry, start_refused};
use crate::task_settings::{default_effort, match_model, model_info};
use crate::m;
use oscar_ui::{
    Backend, Event, Id, Key, Msg, Ui,
    widgets::{Button, Checkbox, Column, Frame, Grid, Label, List, ListRow, Row, Scroll, Stack, TextArea},
};
use serde_json::{Map, Value, json};

/// Its draft in the store: its words, as before, and what else it has.
const PROMPT: &str = "new-task:prompt";
/// Its preference: the machine, what each machine and agent last had, and the VM's fields.
const OPTIONS: &str = "new-task";
/// Its preference for a start the server may have.
const START: &str = "new-task-start";
/// What's in the machine picker for a new VM, and where it's made.
const VM: &str = "vm";
const VM_HOST: &str = "exe.dev";
/// The agents there are, in the order offered.
const HARNESSES: [&str; 3] = ["claude", "codex", "pi"];
/// How many rows of suggestions show at once.
const SUGGESTIONS_HEIGHT: u32 = 96;

/// What a machine and agent last had.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Place {
    harness: String,
    folder: String,
    model: Option<String>,
    effort: Option<String>,
    permission: Option<String>,
    fast: bool,
}
impl Place {
    fn parse(value: &Value) -> Self {
        let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_string);
        Self {
            harness: text("harness").unwrap_or_default(),
            folder: text("folder").unwrap_or_default(),
            model: text("model"),
            effort: text("effort"),
            permission: text("permission"),
            fast: value.get("fast").and_then(Value::as_bool).unwrap_or(false),
        }
    }
    fn json(&self) -> Value {
        json!({"harness": self.harness, "folder": self.folder, "model": self.model, "effort": self.effort, "permission": self.permission, "fast": self.fast})
    }
}

/// What's being waited for from the server, in the order asked. One at a time.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Waiting {
    Nothing,
    /// The start itself.
    Post,
    /// Whether the server has a start, by the id it was sent with.
    Lookup,
    /// The command, as of this many changes to it.
    Read(u64),
    /// The Claude sign-in, tried again.
    Retry,
}

/// A task that has started, being waited for until it can be read.
struct Opening {
    session: String,
    until: u64,
    attempt: u32,
    retry_at: Option<u64>,
}

pub(super) struct NewTask {
    machine: Picker,
    harness: Picker,
    folder_label: Id<Label>,
    folder: Id<TextArea>,
    suggestions_label: Id<Label>,
    suggestions_frame: Id<Frame>,
    suggestions: Id<List>,
    git_label: Id<Label>,
    git: Id<TextArea>,
    terminate_blank: Id<Label>,
    terminate: Id<Checkbox>,
    settings: Id<Row>,
    model: Picker,
    effort: Picker,
    fast: Id<Checkbox>,
    permission: Picker,
    editor: Editor,
    note: Id<Label>,
    check: Id<Button>,
    open_task: Id<Button>,
    cancel: Id<Button>,
    start: Id<Button>,

    showing: bool,
    /// Whether what's kept has been read.
    loaded: bool,
    /// What each machine and agent last had, by `machine|harness`, and the key of what shows.
    places: BTreeMap<String, Place>,
    place_key: String,
    /// What the shown settings came from, to notice when the machine says something else.
    showing_offer: Option<AgentModels>,
    hosts: Vec<String>,
    /// The machine last used, until it's been seen whether it can be used. A new VM can't be until the hosts are known.
    wanted_machine: Option<String>,
    /// Whether the note says what's wrong with the machines.
    machines_note: bool,

    /// Recent folders, for the machine chosen.
    recent: Vec<String>,
    /// Suggestions show. A lookup belongs to the editing it was asked for, and putting them away ends that, even if the
    /// user comes back to the same path.
    editing: bool,
    gesture: u64,
    /// Whether the keyboard has moved from the folder to its suggestions.
    in_suggestions: bool,
    rows: Vec<String>,
    /// Lookups on their way, in order: their gesture, machine and folder.
    asked_dirs: VecDeque<(u64, String, String)>,
    /// What the last lookup found, and the folder it was of. Typing within one folder asks once.
    dirs: Option<(String, TaskDirs)>,

    /// A start the server may have.
    saved: Option<SavedStart>,
    tracker: Option<StartTracker>,
    /// It's from before a restart, so what started is offered rather than opened.
    restored: bool,
    waiting: Waiting,
    /// When to read the command next.
    read_at: Option<u64>,
    uploads: Option<Uploads>,
    /// The last start that may have gone, and its id, so that sending the same again is the same start.
    last: Option<(Value, String)>,
    /// A task that has started and hasn't been opened.
    started: Option<String>,
    opening: Option<Opening>,
}

fn harness_name<B: Backend>(ui: &Ui<B>, harness: &str) -> String {
    let name = match harness {
        "claude" => m::new_task_claude(),
        "codex" => m::new_task_codex(),
        _ => m::new_task_pi(),
    };
    ui.intl().format(&name)
}

/// The start of a path up to its last slash, if it has one.
fn parent_of(path: &str) -> Option<&str> {
    path.rfind(['/', '\\']).map(|at| &path[..=at])
}

fn starts_with_either_case(text: &str, start: &str) -> bool {
    text.get(..start.len()).is_some_and(|head| head.eq_ignore_ascii_case(start))
}

/// Recent folders, then what's in the folder being typed, that start with what's there.
fn suggestions_for(typed: &str, recent: &[String], dirs: Option<&(String, TaskDirs)>) -> Vec<String> {
    let mut rows: Vec<String> = recent.iter().filter(|folder| starts_with_either_case(folder, typed)).cloned().collect();
    if let Some((parent, found)) = dirs.filter(|(parent, _)| parent_of(typed) == Some(parent.as_str())) {
        let slash = parent.chars().next_back().unwrap_or('/');
        let top = found.path.trim_end_matches(['/', '\\']);
        for dir in &found.dirs {
            let full = format!("{top}{slash}{dir}");
            if starts_with_either_case(&full, typed) && !rows.contains(&full) {
                rows.push(full);
            }
        }
    }
    rows
}

impl NewTask {
    pub(super) fn build<B: Backend>(ui: &mut Ui<B>, pages: Id<Stack>) -> Self {
        let form = ui.add(pages, Column::new().gap(6));
        let grid = ui.add(form, Grid::new(2).gap(6));
        ui.add(grid, Label::new(m::machine()));
        let machine = Picker::add(ui, grid, m::machine(), |select| select);
        ui.set_flex(machine.select, 1);
        ui.add(grid, Label::new(m::harness()));
        let harness = Picker::add(ui, grid, m::harness(), |select| select);
        ui.set_flex(harness.select, 1);
        let folder_label = ui.add(grid, Label::new(m::folder()));
        let folder = ui.add(grid, TextArea::field().label(m::folder()).max_bytes(4096).submit_on_enter());
        ui.set_flex(folder, 1);
        ui.report_focus(folder);
        let suggestions_label = ui.add(grid, Label::plain(""));
        let suggestions_frame = ui.add(grid, Frame::sunken());
        ui.set_flex(suggestions_frame, 1);
        ui.set_min_size(suggestions_frame, 0, SUGGESTIONS_HEIGHT);
        let scroll = ui.add(suggestions_frame, Scroll::new());
        let suggestions = ui.add(scroll, List::new());
        ui.report_focus(suggestions);
        ui.set_visible(suggestions_label, false);
        ui.set_visible(suggestions_frame, false);
        let git_label = ui.add(grid, Label::new(m::new_task_git()));
        let git = ui.add(grid, TextArea::field().label(m::new_task_git()).placeholder(m::new_task_git_hint()).max_bytes(4096));
        ui.set_flex(git, 1);
        let terminate_blank = ui.add(grid, Label::plain(""));
        let terminate = ui.add(grid, Checkbox::new(m::new_task_terminate()));
        for hidden in [git_label, terminate_blank] {
            ui.set_visible(hidden, false);
        }
        ui.set_visible(git, false);
        ui.set_visible(terminate, false);
        let settings = ui.add(form, Row::new().gap(4).wrap());
        let model = Picker::setting(ui, settings, m::composer_model());
        let effort = Picker::setting(ui, settings, m::composer_effort());
        let fast = ui.add(settings, Checkbox::new(m::composer_fast()));
        let permission = Picker::setting(ui, settings, m::composer_permissions());
        let writing = ui.add(form, Column::new().gap(4));
        ui.set_flex(writing, 1);
        let actions = ui.add(form, Row::new().gap(4));
        let note = ui.add(actions, Label::plain("").color(QUIET));
        ui.set_flex(note, 1);
        let input = TextArea::document().label(m::prompt()).placeholder(m::prompt());
        let editor = Editor::build(ui, writing, actions, input);
        ui.set_flex(editor.input, 1);
        ui.set_min_size(editor.input, 0, 52);
        let check = ui.add(actions, Button::new(m::new_task_check()));
        ui.set_visible(check, false);
        let open_task = ui.add(actions, Button::new(m::new_task_open()));
        ui.set_visible(open_task, false);
        let cancel = ui.add(actions, Button::new(m::cancel()));
        let start = ui.add(actions, Button::new(m::start()));
        ui.set_enabled(start, false);
        Self {
            machine,
            harness,
            folder_label,
            folder,
            suggestions_label,
            suggestions_frame,
            suggestions,
            git_label,
            git,
            terminate_blank,
            terminate,
            settings,
            model,
            effort,
            fast,
            permission,
            editor,
            note,
            check,
            open_task,
            cancel,
            start,
            showing: false,
            loaded: false,
            places: BTreeMap::new(),
            place_key: String::new(),
            showing_offer: None,
            hosts: Vec::new(),
            wanted_machine: None,
            machines_note: false,
            recent: Vec::new(),
            editing: false,
            gesture: 0,
            in_suggestions: false,
            rows: Vec::new(),
            asked_dirs: VecDeque::new(),
            dirs: None,
            saved: None,
            tracker: None,
            restored: false,
            waiting: Waiting::Nothing,
            read_at: None,
            uploads: None,
            last: None,
            started: None,
            opening: None,
        }
    }

    /// Reads what's kept, once. What's on the page is as it was left after that.
    fn load<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        self.loaded = true;
        self.editor.open(ui, shared, PROMPT);
        if let Some(options) = shared.store.pref(OPTIONS) {
            self.wanted_machine = options.get("machine").and_then(Value::as_str).map(str::to_string);
            if let Some(places) = options.get("places").and_then(Value::as_object) {
                self.places = places.iter().map(|(key, place)| (key.clone(), Place::parse(place))).collect();
            }
            let git = options.get("git").and_then(Value::as_str).unwrap_or("");
            ui.update(self.git, |field, cx| field.set_text(cx, git));
            let terminate = options.get("terminate").and_then(Value::as_bool).unwrap_or(false);
            ui.update(self.terminate, |check, _| check.set_checked(terminate));
        }
        self.saved = shared.store.pref(START).and_then(SavedStart::parse);
        self.tracker = self.saved.as_ref().and_then(SavedStart::tracker);
        self.restored = self.saved.is_some();
        shared.ask(Request::Api(Api::VmHosts));
    }

    pub(super) fn show<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        self.showing = true;
        if !self.loaded {
            self.load(ui, shared);
        }
        self.show_machines(ui, shared);
        ui.focus(self.editor.input);
        // A start that hasn't settled is looked for, after going elsewhere or a restart. Only ever by reading.
        if self.saved.is_some() && self.waiting == Waiting::Nothing && self.read_at.is_none() {
            self.read_start(shared);
        }
        self.update(ui, shared);
    }

    pub(super) fn hide<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.showing = false;
        self.opening = None;
        self.dismiss(ui);
    }

    pub(super) fn wake_at(&self) -> Option<u64> {
        [self.read_at, self.opening.as_ref().and_then(|opening| opening.retry_at)].into_iter().flatten().min()
    }

    pub(super) fn tick(&mut self, shared: &mut Shared, now: u64) {
        if self.read_at.is_some_and(|at| at <= now) {
            self.read_at = None;
            self.read_start(shared);
        }
        if let Some(opening) = &mut self.opening
            && opening.retry_at.is_some_and(|at| at <= now)
        {
            opening.retry_at = None;
            shared.ask(Request::Api(Api::Session(opening.session.clone())));
        }
    }

    fn say<B: Backend>(&self, ui: &mut Ui<B>, message: Msg) {
        ui.update(self.note, |note, _| note.set_message(message));
    }
    fn say_nothing<B: Backend>(&self, ui: &mut Ui<B>) {
        ui.update(self.note, |note, _| note.set_plain(""));
    }

    fn is_vm(&self) -> bool {
        self.machine.chosen() == Some(VM)
    }
    fn chosen_machine<'a>(&self, shared: &'a Shared) -> Option<&'a Machine> {
        shared.machines.iter().find(|machine| Some(machine.id.as_str()) == self.machine.chosen())
    }
    /// What's offered for the agent chosen. For a new VM, nothing can say, so what a machine here offers will have to do.
    fn offered<'a>(&self, shared: &'a Shared) -> Option<&'a AgentModels> {
        let harness = self.harness.chosen()?;
        if self.is_vm() {
            return shared.machines.iter().filter(|machine| machine.online && machine.vm.is_none()).find_map(|machine| machine.models.get(harness));
        }
        self.chosen_machine(shared)?.models.get(harness)
    }
    fn text_of<B: Backend>(&self, ui: &Ui<B>, field: Id<TextArea>) -> String {
        ui.get(field).map_or(String::new(), TextArea::text)
    }
    fn is_fast<B: Backend>(&self, ui: &Ui<B>) -> bool {
        ui.get(self.fast).is_some_and(Checkbox::is_checked)
    }

    /// Keeps what shows for this machine and agent, for next time.
    fn remember_place<B: Backend>(&mut self, ui: &Ui<B>) {
        if !self.place_key.is_empty() {
            let place = Place {
                harness: self.harness.chosen().unwrap_or("").to_string(),
                folder: self.text_of(ui, self.folder),
                model: self.model.chosen().map(str::to_string),
                effort: self.effort.chosen().map(str::to_string),
                permission: self.permission.chosen().map(str::to_string),
                fast: self.is_fast(ui),
            };
            self.places.insert(self.place_key.clone(), place);
        }
    }

    fn save<B: Backend>(&mut self, ui: &Ui<B>, shared: &mut Shared) {
        self.remember_place(ui);
        let places: Map<String, Value> = self.places.iter().map(|(key, place)| (key.clone(), place.json())).collect();
        let git = self.text_of(ui, self.git);
        let terminate = ui.get(self.terminate).is_some_and(Checkbox::is_checked);
        shared.store.set_pref(OPTIONS, json!({"machine": self.machine.chosen(), "places": places, "git": git, "terminate": terminate}));
    }

    /// The machines that can be chosen: not hidden ones or VMs. Those offline show, but can't be chosen.
    fn show_machines<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        // Nothing moves while a start is settling.
        if self.saved.is_some() && self.machine.has_choices() {
            return;
        }
        let mut rows: Vec<Choice> = shared
            .machines
            .iter()
            .filter(|machine| machine.vm.is_none() && !machine.default_hidden)
            .map(|machine| {
                let name = if machine.online { machine.name.clone() } else { ui.intl().format(&m::new_task_offline(machine.name.as_str())) };
                Choice { id: machine.id.clone(), name, enabled: machine.online }
            })
            .collect();
        if self.hosts.iter().any(|host| host == VM_HOST) {
            rows.push(Choice::new(VM, ui.intl().format(&m::new_task_new_vm())));
        }
        let had = self.machine.chosen().map(str::to_string);
        let first = rows.iter().find(|row| row.enabled).map(|row| row.id.clone());
        let any_usable = first.is_some();
        // One chosen stays chosen, even if it can't be used for now. If it's gone, that's for the user to say.
        let keep = had.clone().filter(|id| rows.iter().any(|row| row.id == *id));
        let wanted = self.wanted_machine.clone().filter(|id| rows.iter().any(|row| row.id == *id && row.enabled));
        if wanted.is_some() {
            self.wanted_machine = None;
        }
        let choose = wanted.or(keep).or(if had.is_some() { None } else { first });
        self.machine.fill(ui, rows, choose.as_deref());
        if choose != had {
            if choose.is_some() {
                self.machine_changed(ui, shared);
            } else {
                self.remember_place(ui);
                self.place_key.clear();
                ui.update(self.folder, |field, cx| field.set_text(cx, ""));
            }
        } else if self.offered(shared) != self.showing_offer.as_ref() {
            // What it offers has changed, or come.
            self.remember_place(ui);
            self.show_settings(ui, shared);
        }
        // A start's own words come first.
        if self.saved.is_none() && self.started.is_none() {
            if !any_usable {
                self.say(ui, m::new_task_no_machines());
                self.machines_note = true;
            } else if choose.is_none() {
                self.say(ui, m::new_task_choose_machine());
                self.machines_note = true;
            } else if core::mem::take(&mut self.machines_note) {
                self.say_nothing(ui);
            }
        }
    }

    /// Another machine: its agents, and what was last used on it.
    fn machine_changed<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        self.dismiss(ui);
        self.remember_place(ui);
        self.place_key.clear();
        self.recent.clear();
        self.dirs = None;
        let chosen = self.machine.chosen().unwrap_or("").to_string();
        let prefix = format!("{chosen}|");
        let last = self.places.iter().find(|(key, _)| key.starts_with(&prefix)).map(|(_, place)| place.clone());
        let vm = self.is_vm();
        ui.set_visible(self.folder_label, !vm);
        ui.set_visible(self.folder, !vm);
        for label in [self.git_label, self.terminate_blank] {
            ui.set_visible(label, vm);
        }
        ui.set_visible(self.git, vm);
        ui.set_visible(self.terminate, vm);
        let folder = last.as_ref().map_or("", |place| place.folder.as_str());
        ui.update(self.folder, |field, cx| field.set_text(cx, folder));
        let harnesses = self.chosen_machine(shared).map(|machine| machine.harnesses.clone()).unwrap_or_default();
        let choices: Vec<Choice> = HARNESSES
            .iter()
            .filter(|harness| vm || harnesses.is_empty() || harnesses.contains_key(**harness))
            .map(|harness| Choice::new(*harness, harness_name(ui, harness)))
            .collect();
        let first = choices.first().map(|choice| choice.id.clone());
        let wanted = last.map(|place| place.harness).filter(|harness| choices.iter().any(|choice| choice.id == *harness)).or(first);
        self.harness.fill(ui, choices, wanted.as_deref());
        self.show_settings(ui, shared);
        if !vm && !chosen.is_empty() {
            shared.ask(Request::Folders(chosen));
        }
        self.save(ui, shared);
    }

    /// What's offered for this machine and agent, with what they last had.
    fn show_settings<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &Shared) {
        self.place_key = format!("{}|{}", self.machine.chosen().unwrap_or(""), self.harness.chosen().unwrap_or(""));
        let last = self.places.get(&self.place_key).cloned();
        let offered = self.offered(shared).cloned();
        let model = offered.as_ref().and_then(|models| {
            let wanted = match_model(models, last.as_ref().and_then(|place| place.model.as_deref())).filter(|id| models.models.iter().any(|m| m.id == *id));
            wanted.or_else(|| match_model(models, models.default_model.as_deref()))
        });
        self.model.fill(ui, offered.as_ref().map_or(Vec::new(), model_choices), model.as_deref());
        let permission = offered.as_ref().and_then(|models| {
            let wanted = last.as_ref().and_then(|place| place.permission.clone()).filter(|id| models.permission_modes.iter().any(|mode| mode.id == *id));
            wanted.or_else(|| models.default_permission_mode.clone())
        });
        self.permission.fill(ui, offered.as_ref().map_or(Vec::new(), permission_choices), permission.as_deref());
        let fast = last.as_ref().map_or(offered.as_ref().is_some_and(|models| models.default_fast_mode == Some(true)), |place| place.fast);
        ui.update(self.fast, |check, _| check.set_checked(fast));
        self.show_efforts(ui, offered.as_ref(), last.and_then(|place| place.effort));
        ui.set_visible(self.model.select, self.model.has_choices());
        ui.set_visible(self.permission.select, self.permission.has_choices());
        self.showing_offer = offered;
        let any = self.model.has_choices() || self.permission.has_choices();
        ui.set_visible(self.settings, any);
    }

    /// What the model chosen takes.
    fn show_efforts<B: Backend>(&mut self, ui: &mut Ui<B>, offered: Option<&AgentModels>, wanted: Option<String>) {
        let chosen = self.model.chosen();
        let info = offered.and_then(|models| model_info(models, chosen));
        let efforts = info.map_or(Vec::new(), |model| model.efforts.clone());
        let effort = wanted.filter(|effort| efforts.contains(effort)).or_else(|| offered.and_then(|models| default_effort(models, chosen)));
        let fast = info.is_some_and(|model| model.supports_fast_mode);
        self.effort.fill(ui, plain_choices(&efforts), effort.as_deref());
        ui.set_visible(self.effort.select, self.effort.has_choices());
        ui.set_visible(self.fast, fast);
    }

    fn update<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &Shared) {
        let busy = self.waiting != Waiting::Nothing || self.read_at.is_some() || self.uploads.is_some();
        let settling = self.saved.is_some();
        let locked = busy || settling;
        for select in [self.machine.select, self.harness.select, self.model.select, self.effort.select, self.permission.select] {
            ui.set_enabled(select, !locked);
        }
        ui.set_enabled(self.folder, !locked);
        ui.set_enabled(self.git, !locked);
        ui.set_enabled(self.terminate, !locked);
        ui.set_enabled(self.fast, !locked);
        self.editor.set_locked(ui, locked);
        let vm = self.is_vm();
        let machine_ready = vm || self.chosen_machine(shared).is_some_and(|machine| machine.online && machine.vm.is_none() && !machine.default_hidden);
        let ready = !locked
            && !self.editor.reading(shared)
            && machine_ready
            && self.harness.chosen().is_some()
            && (vm || !self.text_of(ui, self.folder).trim().is_empty())
            && self.editor.has_content(ui);
        ui.set_enabled(self.start, ready);
        let label = match self.tracker.as_ref().and_then(StartTracker::auth) {
            Some(auth) if auth.reason == "savedLogin" => m::new_task_saved_login(),
            Some(_) => m::new_task_retry(),
            None => m::new_task_check(),
        };
        ui.update(self.check, |button, _| button.set_message(label));
        ui.set_visible(self.check, settling);
        ui.set_enabled(self.check, !busy && !self.editor.reading(shared));
        ui.set_visible(self.open_task, self.started.is_some());
    }

    /// Shows these under the folder, while the user is working on it.
    fn publish<B: Backend>(&mut self, ui: &mut Ui<B>, rows: Vec<String>) {
        if !self.editing || !self.can_suggest() {
            return;
        }
        let listed: Vec<ListRow> = rows.iter().map(|row| ListRow::item(row.clone(), row.clone())).collect();
        ui.update(self.suggestions, |list, cx| {
            list.set_rows(cx, listed);
            list.clear_selection();
        });
        ui.set_visible(self.suggestions_label, !rows.is_empty());
        ui.set_visible(self.suggestions_frame, !rows.is_empty());
        self.rows = rows;
    }
    /// Whether Escape is for this: it puts the suggestions away.
    pub(super) fn takes_escape(&self) -> bool {
        self.editing
    }
    fn can_suggest(&self) -> bool {
        self.showing && !self.is_vm() && self.saved.is_none() && self.waiting == Waiting::Nothing
    }
    /// Puts the suggestions away. A lookup on its way belongs to what's now over.
    fn dismiss<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.editing = false;
        self.in_suggestions = false;
        self.gesture += 1;
        ui.set_visible(self.suggestions_label, false);
        ui.set_visible(self.suggestions_frame, false);
    }

    /// The user changed the folder.
    fn folder_edited<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        if !self.can_suggest() {
            return self.dismiss(ui);
        }
        self.editing = true;
        let typed = self.text_of(ui, self.folder);
        self.publish(ui, suggestions_for(&typed, &self.recent, self.dirs.as_ref()));
        let parent = parent_of(&typed).map(str::to_string);
        if let (Some(parent), Some(machine)) = (parent, self.machine.chosen().map(str::to_string))
            && self.dirs.as_ref().is_none_or(|(known, _)| *known != parent)
            && self.asked_dirs.back().is_none_or(|(gesture, asked_machine, known)| *gesture != self.gesture || *asked_machine != machine || *known != parent)
        {
            self.asked_dirs.push_back((self.gesture, machine.clone(), parent.clone()));
            shared.ask(Request::Api(Api::Dirs { machine, path: parent }));
        }
    }

    fn choose_suggestion<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, row: usize) {
        let Some(chosen) = self.rows.get(row).cloned() else { return };
        self.dismiss(ui);
        ui.update(self.folder, |field, cx| field.set_text(cx, &chosen));
        ui.focus(self.editor.input);
        self.save(ui, shared);
        self.update(ui, shared);
    }

    pub(super) fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        if self.editor.handle(ui, shared, event) {
            self.update(ui, shared);
            return true;
        }
        match event {
            Event::Activated(id) if id == self.start => self.begin(ui, shared),
            Event::Submitted(id) if id == self.editor.input => self.begin(ui, shared),
            Event::Activated(id) if id == self.check => self.check_start(ui, shared),
            Event::Activated(id) if id == self.open_task => self.open_started(ui, shared),
            Event::Activated(id) if id == self.cancel => shared.close_detail(Route::Tasks),
            Event::Changed(id) if id == self.folder => {
                self.folder_edited(ui, shared);
                self.save(ui, shared);
                self.update(ui, shared);
            }
            Event::Changed(id) if id == self.git || id == self.terminate || id == self.fast => self.save(ui, shared),
            Event::Submitted(id) if id == self.folder => {
                self.dismiss(ui);
                ui.focus(self.editor.input);
            }
            Event::FocusChanged(id, true) if id == self.folder => {
                if self.can_suggest() && !self.editing {
                    self.editing = true;
                    let typed = self.text_of(ui, self.folder);
                    self.publish(ui, suggestions_for(&typed, &self.recent, self.dirs.as_ref()));
                }
            }
            Event::FocusChanged(id, false) if id == self.folder => {
                if !self.in_suggestions {
                    self.dismiss(ui);
                }
            }
            Event::FocusChanged(id, false) if id == self.suggestions => self.dismiss(ui),
            Event::FocusChanged(id, true) if id == self.suggestions => {}
            Event::UnhandledKey { key: Key::Down, .. } if self.editing && !self.rows.is_empty() && !self.in_suggestions => {
                self.in_suggestions = true;
                ui.focus(self.suggestions);
            }
            Event::UnhandledKey { key: Key::Escape, .. } if self.editing => {
                self.dismiss(ui);
                ui.focus(self.folder);
            }
            // By keyboard a row is only looked at until Enter. A click chooses it.
            Event::RowChosen(id, row) if id == self.suggestions => {
                if !self.in_suggestions {
                    self.choose_suggestion(ui, shared, row);
                }
            }
            Event::RowActivated(id, row) if id == self.suggestions => self.choose_suggestion(ui, shared, row),
            Event::RowChosen(id, row) if id == self.machine.select => {
                let chosen = self.machine.id_of(row).map(str::to_string);
                self.wanted_machine = None;
                self.machine.choose(ui, chosen.as_deref());
                self.say_nothing(ui);
                self.machine_changed(ui, shared);
                self.update(ui, shared);
            }
            Event::RowChosen(id, row) if id == self.harness.select => {
                let chosen = self.harness.id_of(row).map(str::to_string);
                self.remember_place(ui);
                self.harness.choose(ui, chosen.as_deref());
                self.show_settings(ui, shared);
                self.save(ui, shared);
                self.update(ui, shared);
            }
            Event::RowChosen(id, row) if id == self.model.select => {
                let chosen = self.model.id_of(row).map(str::to_string);
                self.model.choose(ui, chosen.as_deref());
                let offered = self.offered(shared).cloned();
                self.show_efforts(ui, offered.as_ref(), None);
                self.save(ui, shared);
            }
            Event::RowChosen(id, row) if id == self.effort.select => {
                let chosen = self.effort.id_of(row).map(str::to_string);
                self.effort.choose(ui, chosen.as_deref());
                self.save(ui, shared);
            }
            Event::RowChosen(id, row) if id == self.permission.select => {
                let chosen = self.permission.id_of(row).map(str::to_string);
                self.permission.choose(ui, chosen.as_deref());
                self.save(ui, shared);
            }
            _ => return false,
        }
        true
    }

    /// Start: files go up, then the start goes.
    fn begin<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        self.save(ui, shared);
        self.update(ui, shared);
        if !self.can_begin(ui, shared) {
            return;
        }
        self.dismiss(ui);
        self.say_nothing(ui);
        self.editor.save(ui, shared);
        let Some(mut uploads) = self.editor.uploads() else { return };
        if uploads.next(shared) {
            self.editor.show_progress(ui, Some(uploads.progress()));
            self.uploads = Some(uploads);
            self.say(ui, m::composer_uploading());
            self.update(ui, shared);
        } else {
            self.post(ui, shared, &uploads);
        }
    }

    fn can_begin<B: Backend>(&self, ui: &Ui<B>, shared: &Shared) -> bool {
        let vm = self.is_vm();
        self.saved.is_none()
            && self.uploads.is_none()
            && self.waiting == Waiting::Nothing
            && !self.editor.reading(shared)
            && (vm || self.chosen_machine(shared).is_some_and(|machine| machine.online))
            && self.harness.chosen().is_some()
            && (vm || !self.text_of(ui, self.folder).trim().is_empty())
            && self.editor.has_content(ui)
    }

    /// Everything's ready. The start is saved first, so that a restart knows it may be there, and sent.
    fn post<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, uploads: &Uploads) {
        let expansion = self.editor.expansion(ui);
        let parts = uploads.parts();
        let mut content = Vec::new();
        if !expansion.text.trim().is_empty() {
            content.push(OutPart::Text(expansion.text.clone()));
        }
        let has_files = !parts.is_empty();
        content.extend(parts);
        let vm = self.is_vm();
        let fast_shown = self.model.chosen().is_some() && self.showing_offer.as_ref().and_then(|models| model_info(models, self.model.chosen())).is_some_and(|model| model.supports_fast_mode);
        let mut new = NewSession {
            machine: if vm { String::new() } else { self.machine.chosen().unwrap_or("").to_string() },
            harness: self.harness.chosen().unwrap_or("").to_string(),
            folder: if vm { String::new() } else { self.text_of(ui, self.folder).trim().to_string() },
            prompt: if has_files { String::new() } else { expansion.text.clone() },
            content: if has_files { content } else { Vec::new() },
            pastes: expansion.ranges,
            options: TaskOptions {
                model: self.model.chosen().map(str::to_string),
                effort: self.effort.chosen().map(str::to_string),
                permission_mode: self.permission.chosen().map(str::to_string),
                fast_mode: fast_shown.then(|| self.is_fast(ui)),
            },
            vm: vm.then(|| NewVm {
                host: VM_HOST.to_string(),
                git: self.text_of(ui, self.git).trim().to_string(),
                terminate: ui.get(self.terminate).is_some_and(Checkbox::is_checked),
            }),
            client_id: String::new(),
        };
        let same = Api::StartSession(Box::new(new.clone())).step().body.unwrap_or(Value::Null);
        let client_id = match &self.last {
            Some((sent, client_id)) if *sent == same => client_id.clone(),
            _ => shared.new_id(),
        };
        self.last = Some((same, client_id.clone()));
        new.client_id = client_id.clone();
        let saved = SavedStart { client_id, command: None };
        shared.store.set_pref(START, saved.json());
        shared.store.save_now();
        self.saved = Some(saved);
        self.restored = false;
        self.started = None;
        self.waiting = Waiting::Post;
        self.say(ui, m::new_task_starting());
        shared.ask(Request::Api(Api::StartSession(Box::new(new))));
        self.update(ui, shared);
    }

    /// Finds out about the start by reading, and doesn't send it again.
    fn read_start(&mut self, shared: &mut Shared) {
        if let Some(tracker) = &self.tracker {
            self.waiting = Waiting::Read(tracker.revision());
            shared.ask(Request::Api(Api::Command(tracker.command.id.clone())));
        } else if let Some(saved) = &self.saved {
            self.waiting = Waiting::Lookup;
            shared.ask(Request::Api(Api::StartRequest(saved.client_id.clone())));
        }
    }

    /// Check start, or a Claude sign-in tried again.
    fn check_start<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        if self.waiting != Waiting::Nothing || self.saved.is_none() {
            return;
        }
        self.say_nothing(ui);
        let held = self.tracker.as_ref().and_then(|tracker| Some((tracker.command.id.clone(), tracker.auth()?)));
        match held {
            Some((command, auth)) => {
                self.waiting = Waiting::Retry;
                shared.ask(Request::Api(Api::RetryClaudeAuth { command, use_saved_login: auth.reason == "savedLogin", client_id: shared.new_id() }));
            }
            None => {
                self.read_at = None;
                self.read_start(shared);
            }
        }
        self.update(ui, shared);
    }

    pub(super) fn news<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, news: &News) {
        if self.loaded {
            match self.editor.hear(ui, shared, news) {
                Heard::Changed => self.update(ui, shared),
                Heard::Nothing | Heard::Uploaded | Heard::UploadFailed(_) => {}
            }
        }
        match news {
            News::Lists { .. } if self.showing => {
                self.show_machines(ui, shared);
                self.update(ui, shared);
            }
            News::Answer(Answer::VmHosts(hosts)) => {
                self.hosts = hosts.clone();
                if self.showing {
                    self.show_machines(ui, shared);
                    self.update(ui, shared);
                }
                self.wanted_machine = None;
            }
            News::Folders(machine, folders) if self.machine.chosen() == Some(machine) => {
                self.recent = folders.clone();
                // The first is the likeliest, if nothing's been typed or chosen.
                if self.text_of(ui, self.folder).is_empty()
                    && !self.editing
                    && let Some(first) = folders.first()
                {
                    ui.update(self.folder, |field, cx| field.set_text(cx, first));
                    self.save(ui, shared);
                    self.update(ui, shared);
                }
            }
            News::Answer(Answer::Dirs { machine, dirs }) => {
                let Some((gesture, asked_machine, parent)) = self.asked_dirs.pop_front() else { return };
                if *machine != asked_machine || self.machine.chosen() != Some(machine) {
                    return;
                }
                self.dirs = Some((parent, dirs.clone()));
                // Only for the editing that asked. What shows is worked out from what's there now.
                if self.editing && gesture == self.gesture {
                    let current = self.text_of(ui, self.folder);
                    self.publish(ui, suggestions_for(&current, &self.recent, self.dirs.as_ref()));
                }
            }
            // Typed paths work even when browsing doesn't.
            News::ApiFailed { call: Api::Dirs { .. }, .. } => {
                self.asked_dirs.pop_front();
            }
            News::Uploading { .. } | News::Uploaded { .. } | News::UploadFailed { .. } => self.upload_news(ui, shared, news),
            News::Answer(Answer::Command(command)) => self.command_news(ui, shared, command),
            // A live command, on the stream of a task that's open.
            News::Command(command) => {
                if let Some(tracker) = &mut self.tracker
                    && tracker.command.id == command.id
                {
                    tracker.observe(command.clone());
                    self.follow(ui, shared);
                }
            }
            News::ApiFailed { call: Api::StartSession(_), status, why } if self.waiting == Waiting::Post => self.post_failed(ui, shared, *status, why),
            News::ApiFailed { call: Api::StartRequest(_), status, why } if self.waiting == Waiting::Lookup => self.lookup_failed(ui, shared, *status, why),
            News::ApiFailed { call: Api::Command(id), status, .. } if matches!(self.waiting, Waiting::Read(_)) && self.tracker.as_ref().is_some_and(|tracker| tracker.command.id == *id) => {
                self.read_failed(ui, shared, *status);
            }
            News::ApiFailed { call: Api::RetryClaudeAuth { .. }, why, .. } if self.waiting == Waiting::Retry => {
                self.waiting = Waiting::Nothing;
                self.say(ui, m::new_task_sign_in_failed(why.as_str()));
                self.update(ui, shared);
            }
            News::Answer(Answer::Session(session)) => {
                if self.opening.as_ref().is_some_and(|opening| opening.session == session.id) {
                    self.opened(ui, shared);
                }
            }
            News::ApiFailed { call: Api::Session(id), status, why } if self.opening.as_ref().is_some_and(|opening| opening.session == *id) => self.open_failed(ui, *status, why),
            _ => {}
        }
    }

    fn upload_news<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, news: &News) {
        let Some(uploads) = &mut self.uploads else { return };
        match uploads.hear(shared, news) {
            Heard::Nothing => {}
            Heard::Changed => self.editor.show_progress(ui, Some(uploads.progress())),
            Heard::Uploaded => {
                let uploads = self.uploads.take();
                self.editor.show_progress(ui, None);
                if let Some(uploads) = uploads {
                    self.post(ui, shared, &uploads);
                }
            }
            Heard::UploadFailed(why) => {
                self.uploads = None;
                self.editor.show_progress(ui, None);
                self.say(ui, m::composer_upload_failed(why.as_str()));
                self.update(ui, shared);
            }
        }
    }

    fn command_news<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, command: &crate::api::Command) {
        let Some(saved) = &mut self.saved else { return };
        match self.waiting {
            Waiting::Post | Waiting::Lookup => {
                let same_id = command.client_message_id.as_ref() == Some(&saved.client_id);
                if same_id || (command.client_message_id.is_none() && command.kind == "startSession") {
                    self.waiting = Waiting::Nothing;
                    saved.command = Some(command.id.clone());
                    let json = saved.json();
                    self.tracker = Some(StartTracker::new(command.clone()));
                    shared.store.set_pref(START, json);
                    shared.store.save_now();
                    self.follow(ui, shared);
                }
            }
            Waiting::Read(asked_at) => {
                if let Some(tracker) = &mut self.tracker
                    && tracker.command.id == command.id
                {
                    self.waiting = Waiting::Nothing;
                    tracker.read_answered(asked_at, command.clone());
                    self.say_nothing(ui);
                    self.follow(ui, shared);
                }
            }
            Waiting::Retry => {
                if let Some(tracker) = &mut self.tracker
                    && tracker.command.id == command.id
                {
                    self.waiting = Waiting::Nothing;
                    tracker.observe(command.clone());
                    self.follow(ui, shared);
                }
            }
            Waiting::Nothing => {
                if let Some(tracker) = &mut self.tracker
                    && tracker.command.id == command.id
                {
                    tracker.observe(command.clone());
                    self.follow(ui, shared);
                }
            }
        }
    }

    /// What's known of the command says what's next.
    fn follow<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let Some(tracker) = &self.tracker else { return };
        if let Some(session) = tracker.session().map(str::to_string) {
            self.read_at = None;
            self.started_task(ui, shared, session);
        } else if tracker.finished() {
            let why = tracker.command.error.clone().filter(|why| !why.is_empty());
            self.read_at = None;
            self.release(shared);
            // The server keeps a failed start by its id, so another try needs a new one.
            self.last = None;
            match why {
                Some(why) => self.say(ui, m::composer_problem(why.as_str())),
                None => self.say(ui, m::new_task_not_started()),
            }
        } else if let Some(auth) = tracker.auth() {
            // It waits for the user. Nothing's read until they do something.
            let why = tracker.command.error.clone().filter(|why| !why.is_empty()).unwrap_or_else(|| ui.intl().format(&m::new_task_auth_default()));
            self.read_at = None;
            self.say(ui, match auth.account {
                Some(account) => m::new_task_auth_account(why.as_str(), account.as_str()),
                None => m::new_task_auth(why.as_str()),
            });
        } else if self.waiting == Waiting::Nothing {
            self.read_at = Some(ui.backend().now() + FOLLOW_EVERY);
            self.say(ui, m::new_task_starting());
        }
        self.update(ui, shared);
    }

    /// The start has settled: nothing's left of it on the disk. What's in the form stays until it's known to have worked.
    fn release(&mut self, shared: &mut Shared) {
        self.saved = None;
        self.tracker = None;
        self.waiting = Waiting::Nothing;
        shared.store.set_pref(START, Value::Null);
        shared.store.save_now();
    }

    fn started_task<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, session: String) {
        let restored = self.restored;
        self.release(shared);
        self.restored = false;
        self.started = Some(session);
        self.last = None;
        // From before a restart, what's in the form may be something else by now, and it may not be what the user is here for.
        if restored {
            self.say(ui, m::new_task_already_started());
            return;
        }
        self.editor.clear(ui, shared);
        self.say(ui, m::new_task_opening());
        shared.refresh();
        if self.showing {
            self.open_started(ui, shared);
        }
    }

    /// Goes to the task that started, once it can be read. A start's session is known before that.
    fn open_started<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let Some(session) = self.started.clone() else { return };
        if shared.session(&session).is_some() {
            self.opening = Some(Opening { session, until: 0, attempt: 0, retry_at: None });
            return self.opened(ui, shared);
        }
        shared.ask(Request::Api(Api::Session(session.clone())));
        self.opening = Some(Opening { session, until: ui.backend().now() + SESSION_WAIT, attempt: 0, retry_at: None });
    }

    fn opened<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let Some(opening) = self.opening.take() else { return };
        // Only if the user is still here: it mustn't take them from where they've gone.
        if self.showing {
            self.started = None;
            self.say_nothing(ui);
            shared.go_to(Route::task(&opening.session));
        }
        self.update(ui, shared);
    }

    fn open_failed<B: Backend>(&mut self, ui: &mut Ui<B>, status: Option<u16>, why: &str) {
        let now = ui.backend().now();
        let Some(opening) = &mut self.opening else { return };
        if status == Some(404) && now < opening.until {
            opening.retry_at = Some(now + session_retry(opening.attempt));
            opening.attempt += 1;
            return;
        }
        let gave_up = status == Some(404);
        self.opening = None;
        if gave_up {
            self.say(ui, m::new_task_started_retry());
        } else {
            self.say(ui, m::new_task_started_because(why));
        }
    }

    fn post_failed<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, status: Option<u16>, why: &str) {
        self.waiting = Waiting::Nothing;
        if start_refused(status) {
            // It didn't start. The form is as it was.
            self.release(shared);
            self.last = None;
            self.say(ui, m::composer_problem(why));
        } else {
            self.say(ui, m::new_task_unconfirmed());
        }
        self.update(ui, shared);
    }

    fn lookup_failed<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, status: Option<u16>, why: &str) {
        self.waiting = Waiting::Nothing;
        if status == Some(404) {
            // The server never had it. The same request again keeps its id, in case it's only late. Windows waits here, but
            // a form locked for good is no use to anyone.
            self.release(shared);
            self.say(ui, m::new_task_not_started());
        } else if is_transient(status) {
            self.say(ui, m::new_task_unconfirmed());
        } else {
            self.say(ui, m::composer_problem(why));
        }
        self.update(ui, shared);
    }

    fn read_failed<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &Shared, status: Option<u16>) {
        self.waiting = Waiting::Nothing;
        if is_transient(status) {
            self.say(ui, m::new_task_reconnecting());
            self.read_at = Some(ui.backend().now() + FOLLOW_EVERY + RECONNECT_AFTER);
        } else {
            self.say(ui, m::new_task_unconfirmed());
        }
        self.update(ui, shared);
    }
}
