//! To-dos, in the Inbox section: while they're open the list beside the page is theirs, and the page is one To-do with
//! what can be done next. New and Edit are forms, and starting a task for a To-do asks where. PARITY.md section 2.7.
use alloc::{boxed::Box, string::{String, ToString}, vec::Vec};
use super::{
    MAX_INPUT, QUIET, Shared,
    list::Row as ListEntry,
    proposal::{Panel, Runners, Used, joined},
    truncated,
};
use crate::{
    api::{ActionTask, AgentModels, Machine, ModelInfo, ProposalStart, TodoItem},
    endpoints::{Answer, Api, RunTarget},
    m, markdown,
    net::{News, Request},
    route::Route,
    text,
};
use oscar_text::{Span, Truncate, clean};
use oscar_ui::{
    Answer as Asked, Backend, Dialog, Event, Id, OpenDialog, Ui,
    widgets::{Activated, Block, Button, Checkbox, Column, Document, Frame, Grid, Label, ListRow, Row, Scroll, Section, Select, Stack, TextArea},
};
use serde_json::{Map, Value, json};

/// How wide a form's choices are.
const CHOICE_WIDTH: (u32, u32) = (240, 360);
const TITLE_BYTES: usize = 1 << 10;
/// How wide a form's fields are.
const FIELD_WIDTH: u32 = 360;

/// The form for a new To-do, or for changes to one.
struct TodoForm {
    dialog: OpenDialog,
    title: Id<TextArea>,
    next_step: Id<TextArea>,
    details: Option<Id<TextArea>>,
}

/// The form that asks where to start a new task, and how: `windows/Webb.Windows/TaskViews.cs`'s `ChooseTaskAsync`.
struct ChooserFields {
    machine: Id<Select>,
    agent: Id<Select>,
    folder: Id<TextArea>,
    model: Id<Select>,
    effort: Id<Select>,
    permissions: Id<Select>,
    fast: Id<Checkbox>,
    prompt: Id<TextArea>,
    /// What each select's rows are.
    machines: Vec<Machine>,
    agents: Vec<String>,
    models: Vec<ModelInfo>,
    efforts: Vec<String>,
    modes: Vec<String>,
    /// Whether the model chosen has a fast mode.
    can_be_fast: bool,
    /// What the server suggests for the first choices, gone once the user has moved on from them.
    suggested: Option<ProposalStart>,
}

struct Chooser {
    dialog: OpenDialog,
    fields: ChooserFields,
}

pub(super) struct Todos {
    new_button: Id<Button>,
    heading: Id<Label>,
    meta: Id<Label>,
    scroll: Id<Scroll>,
    words: Id<Document>,
    blocked: Id<Label>,
    choice: Id<Column>,
    target: Id<Select>,
    decision: Id<Row>,
    decision_words: Id<Label>,
    open_it: Id<Button>,
    open_it_route: Option<Route>,
    panel_place: Id<Column>,
    panel: Option<Panel>,
    notice: Id<Label>,
    edit: Id<Button>,
    complete: Id<Button>,

    todos: Vec<TodoItem>,
    loaded: bool,
    /// Why the list couldn't be had, if it couldn't.
    failed: Option<String>,
    /// The To-do on show, as a route names it: by number, or id.
    wanted: Option<String>,
    open: Option<TodoItem>,
    runners: Runners,
    form: Option<TodoForm>,
    editing: Option<TodoForm>,
    chooser: Option<Chooser>,
    /// A new To-do is on its way.
    creating: bool,
    showing: bool,
}

fn label_of(task: &ActionTask) -> String {
    let title = task.title.as_deref().filter(|title| !title.is_empty());
    match (task.number, title) {
        (Some(number), Some(title)) => format!("#{number} {title}"),
        (Some(number), None) => format!("#{number}"),
        (None, Some(title)) => title.to_string(),
        (None, None) => String::new(),
    }
}

fn status_word(status: &str) -> Option<oscar_ui::Msg> {
    Some(match status {
        "open" => m::todos_status_open(),
        "active" => m::todos_status_active(),
        "waiting" => m::todos_status_waiting(),
        "paused" => m::todos_status_paused(),
        "done" => m::todos_status_done(),
        "dropped" => m::todos_status_dropped(),
        "duplicate" => m::todos_status_duplicate(),
        _ => return None,
    })
}

fn priority_word(priority: &str) -> Option<oscar_ui::Msg> {
    Some(match priority {
        "high" => m::todos_priority_high(),
        "medium" => m::todos_priority_medium(),
        "low" => m::todos_priority_low(),
        _ => return None,
    })
}

/// Which model an id means, as the machine calls them: `windows/Webb.Core/TaskSettings.cs`.
fn match_model<'a>(offered: &'a AgentModels, id: Option<&'a str>) -> Option<&'a str> {
    let id = id.filter(|id| !id.is_empty())?;
    if offered.models.iter().any(|model| model.id == id) {
        return Some(id);
    }
    let resolved = offered.models.iter().find(|model| model.resolved.as_deref().is_some_and(|resolved| resolved == id || id.starts_with(&format!("{resolved}["))));
    let longest = || offered.models.iter().filter(|model| id.contains(model.id.as_str())).max_by_key(|model| model.id.len());
    Some(resolved.or_else(longest).map_or(id, |model| model.id.as_str()))
}

fn default_effort(offered: &AgentModels, model: &str) -> Option<String> {
    let default_model = match_model(offered, offered.default_model.as_deref());
    let selected = match_model(offered, Some(model)).or(default_model);
    let own = offered.models.iter().find(|m| Some(m.id.as_str()) == selected).and_then(|m| m.default_effort.clone());
    if selected == default_model { offered.default_effort.clone().or(own) } else { own }
}

fn agent_name(harness: &str) -> String {
    if harness == "pi" {
        return String::from("Pi");
    }
    let mut chars = harness.chars();
    chars.next().map_or(String::new(), |first| first.to_uppercase().chain(chars).collect())
}

/// A label and what it's for, on a row of a form's grid.
fn labeled<B: Backend, W: oscar_ui::Widget>(ui: &mut Ui<B>, grid: Id<Grid>, label: oscar_ui::Msg, control: W) -> Id<W> {
    ui.add(grid, Label::new(label));
    let control = ui.add(grid, control);
    ui.set_flex(control, 1);
    control
}

fn field_text<B: Backend>(ui: &Ui<B>, field: Id<TextArea>) -> String {
    ui.get(field).map_or(String::new(), TextArea::text)
}

/// Whether a To-do's page says the same of both: how a run is going is for the panel, and its history isn't shown.
fn same_page(a: &TodoItem, b: &TodoItem) -> bool {
    let bare = |item: &TodoItem| {
        let mut item = item.clone();
        item.updated_at = 0;
        item.history.clear();
        item.evidence.clear();
        if let Some(proposal) = &mut item.proposal {
            proposal.last_run = None;
        }
        item
    };
    bare(a) == bare(b)
}

impl ChooserFields {
    fn new<B: Backend>(ui: &mut Ui<B>, body: Id<Column>, shared: &Shared, prompt: &str, suggested: Option<ProposalStart>) -> Self {
        let grid = ui.add(body, Grid::new(2).gap(6));
        let select = |label: oscar_ui::Msg, placeholder: oscar_ui::Msg| Select::new(label, Vec::new()).placeholder(placeholder).width_between(CHOICE_WIDTH.0, CHOICE_WIDTH.1);
        let machines: Vec<Machine> = shared.machines.iter().filter(|machine| !machine.default_hidden && machine.vm.is_none()).cloned().collect();
        let names: Vec<String> = machines
            .iter()
            .map(|machine| if machine.online { machine.name.clone() } else { ui.intl().format(&m::start_offline(machine.name.as_str())) })
            .collect();
        let machine = labeled(ui, grid, m::start_machine(), Select::new(m::start_machine(), names).width_between(CHOICE_WIDTH.0, CHOICE_WIDTH.1));
        let agent = labeled(ui, grid, m::start_agent(), Select::new(m::start_agent(), Vec::new()).width_between(CHOICE_WIDTH.0, CHOICE_WIDTH.1));
        let folder = labeled(ui, grid, m::start_folder(), TextArea::field().label(m::start_folder()).max_bytes(4096));
        let model = labeled(ui, grid, m::start_model(), select(m::start_model(), m::start_no_model()));
        let effort = labeled(ui, grid, m::start_effort(), select(m::start_effort(), m::start_no_effort()));
        let permissions = labeled(ui, grid, m::start_permissions(), select(m::start_permissions(), m::start_no_permissions()));
        ui.add(grid, Label::plain(""));
        let fast = ui.add(grid, Checkbox::new(m::start_fast()));
        let prompt_field = labeled(ui, grid, m::start_prompt(), TextArea::lines(4, 8).label(m::start_prompt()).max_bytes(MAX_INPUT));
        ui.update(prompt_field, |field, cx| field.set_text(cx, prompt));
        let cwd = suggested.as_ref().map_or("~", |start| start.cwd.as_str());
        ui.update(folder, |field, cx| field.set_text(cx, cwd));
        let mut fields = Self {
            machine,
            agent,
            folder,
            model,
            effort,
            permissions,
            fast,
            prompt: prompt_field,
            machines,
            agents: Vec::new(),
            models: Vec::new(),
            efforts: Vec::new(),
            modes: Vec::new(),
            can_be_fast: false,
            suggested,
        };
        let first = fields.suggested.as_ref().and_then(|start| fields.machines.iter().position(|machine| machine.id == start.machine_id));
        if first.is_some() || !fields.machines.is_empty() {
            fields.choose_machine(ui, first.unwrap_or(0));
        }
        fields
    }

    fn offered(&self, ui: &Ui<impl Backend>) -> Option<&AgentModels> {
        let machine = self.machines.get(ui.get(self.machine)?.chosen()?)?;
        machine.models.get(self.agents.get(ui.get(self.agent)?.chosen()?)?)
    }

    fn choose_machine<B: Backend>(&mut self, ui: &mut Ui<B>, row: usize) {
        ui.update(self.machine, |select, _| select.set_chosen(Some(row)));
        let Some(machine) = self.machines.get(row) else { return };
        self.agents = if machine.models.is_empty() { machine.harnesses.keys().cloned().collect() } else { machine.models.keys().cloned().collect() };
        let names: Vec<String> = self.agents.iter().map(|harness| agent_name(harness)).collect();
        ui.update(self.agent, |select, _| select.set_options(names));
        let suggested = self.suggested.as_ref().and_then(|start| self.agents.iter().position(|harness| *harness == start.harness));
        self.choose_agent(ui, suggested.or((!self.agents.is_empty()).then_some(0)));
    }

    fn choose_agent<B: Backend>(&mut self, ui: &mut Ui<B>, row: Option<usize>) {
        ui.update(self.agent, |select, _| select.set_chosen(row));
        let offered = self.offered(ui).cloned();
        let models = offered.as_ref().map_or(Vec::new(), |offered| offered.models.clone());
        let names: Vec<String> = models.iter().map(|model| model.name.clone().unwrap_or_else(|| model.id.clone())).collect();
        ui.update(self.model, |select, _| select.set_options(names));
        self.models = models;
        let modes = offered.as_ref().map_or(Vec::new(), |offered| offered.permission_modes.clone());
        let names: Vec<String> = modes.iter().map(|mode| mode.name.clone()).collect();
        self.modes = modes.into_iter().map(|mode| mode.id).collect();
        let wanted = self.suggested.as_ref().and_then(|start| start.permission_mode.clone()).or(offered.as_ref().and_then(|offered| offered.default_permission_mode.clone()));
        let chosen = wanted.and_then(|mode| self.modes.iter().position(|id| *id == mode));
        ui.update(self.permissions, |select, _| {
            select.set_options(names);
            select.set_chosen(chosen);
        });
        let fast = self.suggested.as_ref().and_then(|start| start.fast_mode).or(offered.as_ref().and_then(|offered| offered.default_fast_mode));
        ui.update(self.fast, |check, _| check.set_checked(fast == Some(true)));
        let default_model = offered.as_ref().and_then(|offered| {
            let wanted = self.suggested.as_ref().and_then(|start| start.model.as_deref()).or(offered.default_model.as_deref());
            match_model(offered, wanted).map(str::to_string)
        });
        let first = default_model.and_then(|id| self.models.iter().position(|model| model.id == id));
        ui.update(self.model, |select, _| select.set_chosen(first));
        self.model_chosen(ui, first);
    }

    fn model_chosen<B: Backend>(&mut self, ui: &mut Ui<B>, row: Option<usize>) {
        let model = row.and_then(|row| self.models.get(row)).cloned();
        self.efforts = model.as_ref().map_or(Vec::new(), |model| model.efforts.clone());
        let offered = self.offered(ui).cloned();
        let wanted = model.as_ref().and_then(|model| {
            let suggested = self.suggested.as_ref().and_then(|start| start.effort.clone());
            suggested.or_else(|| default_effort(offered.as_ref()?, &model.id))
        });
        let chosen = wanted.and_then(|effort| self.efforts.iter().position(|e| *e == effort));
        let efforts = self.efforts.clone();
        ui.update(self.effort, |select, _| {
            select.set_options(efforts);
            select.set_chosen(chosen);
        });
        self.can_be_fast = model.is_some_and(|model| model.supports_fast_mode);
        ui.set_enabled(self.fast, self.can_be_fast);
    }

    /// A row of one of its selects was chosen. True if it was one of them.
    fn row_chosen<B: Backend>(&mut self, ui: &mut Ui<B>, id: oscar_ui::AnyId, row: usize) -> bool {
        if id == self.machine {
            self.suggested = None;
            self.choose_machine(ui, row);
        } else if id == self.agent {
            self.suggested = None;
            self.choose_agent(ui, Some(row));
        } else if id == self.model {
            self.suggested = None;
            ui.update(self.model, |select, _| select.set_chosen(Some(row)));
            self.model_chosen(ui, Some(row));
        } else if id == self.effort {
            ui.update(self.effort, |select, _| select.set_chosen(Some(row)));
        } else if id == self.permissions {
            ui.update(self.permissions, |select, _| select.set_chosen(Some(row)));
        } else {
            return false;
        }
        true
    }

    /// What's been chosen, if it's enough to start something, or the control that wants attention.
    fn read<B: Backend>(&self, ui: &Ui<B>) -> Result<(ProposalStart, String), oscar_ui::AnyId> {
        let chosen = |select: Id<Select>| ui.get(select).and_then(Select::chosen);
        let prompt = field_text(ui, self.prompt).trim().to_string();
        let machine = chosen(self.machine).and_then(|row| self.machines.get(row)).ok_or(oscar_ui::AnyId::from(self.machine))?;
        let harness = chosen(self.agent).and_then(|row| self.agents.get(row)).ok_or(oscar_ui::AnyId::from(self.agent))?;
        if prompt.is_empty() {
            return Err(self.prompt.into());
        }
        let start = ProposalStart {
            machine_id: machine.id.clone(),
            machine_name: Some(machine.name.clone()),
            harness: harness.clone(),
            cwd: field_text(ui, self.folder).trim().to_string(),
            model: chosen(self.model).and_then(|row| self.models.get(row)).map(|model| model.id.clone()),
            effort: chosen(self.effort).and_then(|row| self.efforts.get(row)).cloned(),
            permission_mode: chosen(self.permissions).and_then(|row| self.modes.get(row)).cloned(),
            fast_mode: self.can_be_fast.then(|| ui.get(self.fast).is_some_and(Checkbox::is_checked)),
        };
        Ok((start, prompt))
    }
}

impl Todos {
    pub(super) fn build<B: Backend>(ui: &mut Ui<B>, pages: Id<Stack>, tools: Id<Row>) -> Self {
        let new_button = ui.add(tools, Button::new(m::todos_new()));
        ui.set_visible(new_button, false);
        let page = ui.add(pages, Column::new().gap(6));
        let heading = ui.add(page, Label::plain("").size(16));
        let meta = ui.add(page, Label::plain("").truncate(Truncate::End).color(QUIET));
        let frame = ui.add(page, Frame::sunken());
        ui.set_flex(frame, 1);
        let scroll = ui.add(frame, Scroll::new());
        let body = ui.add(scroll, Column::new().padding(6).gap(8));
        let words = ui.add(body, Document::new().padding(0));
        let blocked = ui.add(body, Label::plain(""));
        let choice = ui.add(body, Column::new().gap(4));
        ui.add(choice, Label::new(m::todos_send_to()));
        let row = ui.add(choice, Row::new());
        let target = ui.add(row, Select::new(m::todos_send_to(), Vec::new()).width_between(CHOICE_WIDTH.0, CHOICE_WIDTH.1));
        let decision = ui.add(choice, Row::new().gap(6).wrap());
        let decision_words = ui.add(decision, Label::plain(""));
        let open_it = ui.add(decision, Button::new(m::todos_open_it()).link());
        let panel_place = ui.add(body, Column::new());
        let notice = ui.add(page, Label::plain(""));
        let buttons = ui.add(page, Row::new().gap(4));
        let edit = ui.add(buttons, Button::new(m::todos_edit()));
        let complete = ui.add(buttons, Button::new(m::todos_complete()));
        let hide: [oscar_ui::AnyId; 5] = [blocked.into(), choice.into(), notice.into(), edit.into(), complete.into()];
        for hidden in hide {
            ui.set_visible(hidden, false);
        }
        Self {
            new_button,
            heading,
            meta,
            scroll,
            words,
            blocked,
            choice,
            target,
            decision,
            decision_words,
            open_it,
            open_it_route: None,
            panel_place,
            panel: None,
            notice,
            edit,
            complete,
            todos: Vec::new(),
            loaded: false,
            failed: None,
            wanted: None,
            open: None,
            runners: Runners::default(),
            form: None,
            editing: None,
            chooser: None,
            creating: false,
            showing: false,
        }
    }

    /// Whether To-dos are the place on show.
    pub(super) fn set_showing<B: Backend>(&mut self, ui: &mut Ui<B>, showing: bool) {
        self.showing = showing;
        ui.set_visible(self.new_button, showing);
    }

    /// `route` has become the place on show.
    pub(super) fn show<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, route: &Route) {
        let Route::Todos { id, create } = route else { return };
        shared.ask(Request::Api(Api::Todos { status: String::from("open") }));
        // Once asked, it isn't asked again by coming back here.
        if *create {
            self.ask_new(ui);
            shared.go_to(Route::Todos { id: id.clone(), create: false });
        }
        let Some(id) = id else {
            self.wanted = None;
            self.clear_page(ui);
            return;
        };
        if self.wanted.as_ref() != Some(id) {
            self.wanted = Some(id.clone());
            self.clear_page(ui);
            ui.update(self.scroll, |scroll, cx| scroll.scroll_to(cx, 0));
            ui.update(self.heading, |heading, _| heading.set_message(m::todos_loading()));
            let known = self.todos.iter().find(|todo| todo.number.to_string() == *id || todo.id == *id).cloned();
            if let Some(known) = known {
                self.fill(ui, known);
            }
        }
        shared.ask(Request::Api(Api::Todo(id.clone())));
    }

    /// What the list beside the page shows.
    pub(super) fn rows<B: Backend>(&self, ui: &Ui<B>) -> Vec<ListEntry> {
        let mut rows: Vec<ListEntry> = self
            .todos
            .iter()
            .filter(|todo| todo.is_open())
            .map(|todo| {
                let mut row = ListRow::item(format!("t:{}", todo.number), joined(&[&todo.reference, &todo.title]));
                if !todo.next_step.is_empty() {
                    row = row.detail(todo.next_step.clone());
                }
                ListEntry::of(row, Some(Route::Todos { id: Some(todo.number.to_string()), create: false }))
            })
            .collect();
        if rows.is_empty() {
            let word = if self.loaded { ui.intl().format(&m::todos_none()) } else { self.failed.clone().unwrap_or_else(|| ui.intl().format(&m::todos_loading())) };
            rows.push(ListEntry::of(ListRow::message("no-todos", word).title_lines(3), None));
        }
        rows
    }

    fn clear_page<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if let Some(panel) = self.panel.take() {
            panel.remove(ui);
        }
        self.open = None;
        self.open_it_route = None;
        self.say(ui, "");
        ui.update(self.words, |document, _| document.clear());
        ui.update(self.heading, |heading, _| heading.set_plain(""));
        ui.update(self.meta, |meta, _| meta.set_plain(""));
        let hide: [oscar_ui::AnyId; 4] = [self.blocked.into(), self.choice.into(), self.edit.into(), self.complete.into()];
        for hidden in hide {
            ui.set_visible(hidden, false);
        }
    }

    fn say<B: Backend>(&self, ui: &mut Ui<B>, words: &str) {
        ui.set_visible(self.notice, !words.is_empty());
        ui.update(self.notice, |notice, _| notice.set_plain(words));
    }

    /// The linked task chosen to send to, if one is.
    fn chosen_task<'a, B: Backend>(&self, ui: &Ui<B>, tasks: &'a [ActionTask]) -> Option<&'a ActionTask> {
        tasks.get(ui.get(self.target).and_then(Select::chosen)?)
    }

    /// Shows a To-do. What the user has changed of its prompt, and the task they've chosen, stay.
    fn fill<B: Backend>(&mut self, ui: &mut Ui<B>, item: TodoItem) {
        let now = ui.backend().now();
        let run = item.proposal.as_ref().and_then(|proposal| proposal.last_run.clone());
        self.runners.observe(&item.id, run.as_ref(), now);
        if self.open.as_ref().is_some_and(|open| same_page(open, &item)) {
            if let Some(panel) = &mut self.panel {
                panel.set_server_run(run);
            }
            self.open = Some(item);
            self.update_panel(ui);
            return;
        }
        let same_todo = self.open.as_ref().is_some_and(|open| open.id == item.id);
        let kept_prompt = self.panel.as_ref().filter(|_| same_todo).and_then(|panel| panel.edited_prompt(ui));
        let kept_caret = self.panel.as_ref().filter(|_| same_todo).and_then(|panel| panel.caret(ui));
        let kept_task = self.open.as_ref().and_then(|open| open.proposal.as_ref()).filter(|_| same_todo).and_then(|proposal| self.chosen_task(ui, &proposal.tasks)).map(|task| task.id.clone());
        self.clear_page(ui);

        ui.update(self.heading, |heading, _| heading.set_plain(item.title.clone()));
        let word = |message: Option<oscar_ui::Msg>, raw: &str| message.map_or(raw.to_string(), |message| ui.intl().format(&message));
        let meta = joined(&[&item.reference, &word(status_word(&item.status), &item.status), &word(priority_word(&item.priority), &item.priority)]);
        ui.update(self.meta, |label, _| label.set_plain(meta));
        let mut blocks = markdown::blocks(&truncated(&text::strip_ansi(&item.details)));
        if !item.next_step.is_empty() {
            let words = ui.intl().format(&m::todos_next_step());
            let mut heading = Block::plain(clean::block(&words).into_owned());
            heading.spans.push(Span { range: 0..heading.text.len(), bold: true, ..Span::default() });
            blocks.push(heading);
            blocks.extend(markdown::blocks(&truncated(&text::strip_ansi(&item.next_step))));
        }
        ui.update(self.words, |document, _| document.set_sections(vec![Section { key: String::from("todo"), blocks }]));

        let open = item.is_open();
        ui.set_visible(self.edit, true);
        ui.set_visible(self.complete, open);
        // A prompt the user has changed stays, whatever has become of the To-do.
        if let Some(proposal) = item.proposal.as_ref().filter(|_| open || kept_prompt.is_some()) {
            if !open {
                let prompt = kept_prompt.as_deref().unwrap_or("");
                let mut panel = Panel::add(ui, self.panel_place, &item.id, None, prompt, "", run);
                panel.restore_edit(ui, prompt);
                panel.close(ui, &self.runners);
                if let Some(at) = kept_caret.clone() {
                    panel.take_caret(ui, at);
                }
                self.panel = Some(panel);
                let words = ui.intl().format(&m::todos_closed_now());
                self.say(ui, &words);
            } else if proposal.blocked_by.is_empty() {
                let mut options: Vec<String> = proposal.tasks.iter().map(label_of).collect();
                options.push(ui.intl().format(&m::todos_new_task()));
                let chosen = kept_task.and_then(|id| proposal.tasks.iter().position(|task| task.id == id)).unwrap_or(0);
                ui.update(self.target, |select, _| {
                    select.set_options(options);
                    select.set_chosen(Some(chosen));
                });
                ui.set_visible(self.choice, true);
                let prompt = if proposal.tasks.is_empty() { &proposal.start_prompt } else { &proposal.send_prompt };
                // Where it goes is what the select says.
                let mut panel = Panel::add(ui, self.panel_place, &item.id, None, prompt, "", run);
                if let Some(kept) = &kept_prompt {
                    panel.restore_edit(ui, kept);
                }
                if let Some(at) = kept_caret.clone() {
                    panel.take_caret(ui, at);
                }
                self.panel = Some(panel);
            } else {
                let list = proposal.blocked_by.join(", ");
                ui.update(self.blocked, |label, _| label.set_message(m::todos_blocked_by(list.as_str())));
                ui.set_visible(self.blocked, true);
            }
        }
        self.open = Some(item);
        self.show_choice(ui);
        self.update_panel(ui);
    }

    /// Says what the chosen task is waiting for, and what the button will do.
    fn show_choice<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let Some(proposal) = self.open.as_ref().and_then(|open| open.proposal.as_ref()) else { return };
        let chosen = self.chosen_task(ui, &proposal.tasks);
        let label = ui.intl().format(&if chosen.is_some() { m::todos_send() } else { m::todos_start_task() });
        if let Some(panel) = &mut self.panel {
            panel.set_label(&label);
        }
        let decision = chosen.and_then(|task| Some((task, task.decision.as_ref()?)));
        ui.set_visible(self.decision, decision.is_some());
        self.open_it_route = decision.map(|(task, waits)| match &waits.item {
            Some(item) if !item.is_empty() && waits.kind == "permission" => Route::Permission(item.clone()),
            Some(item) if !item.is_empty() => Route::Inbox(Some(item.clone())),
            _ => Route::task(&task.id),
        });
        if let Some((task, waits)) = decision {
            let name = task.number.map_or_else(|| task.title.clone().unwrap_or_else(|| ui.intl().format(&m::todos_task_name())), |number| format!("#{number}"));
            let words = if waits.kind == "question" { m::todos_waiting_answer(name.as_str()) } else { m::todos_waiting_approval(name.as_str()) };
            ui.update(self.decision_words, |label, _| label.set_message(words));
        }
    }

    fn update_panel<B: Backend>(&self, ui: &mut Ui<B>) {
        if let Some(panel) = &self.panel {
            panel.update(ui, &self.runners);
            ui.set_enabled(self.target, !panel.locked(&self.runners));
        }
    }

    pub(super) fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        if self.handle_forms(ui, shared, event) {
            return true;
        }
        if let Some(panel) = &mut self.panel {
            match panel.handle(ui, shared, &mut self.runners, event) {
                Used::No => {}
                Used::Yes => {
                    self.update_panel(ui);
                    return true;
                }
                Used::Send(prompt) => {
                    self.send(ui, shared, prompt);
                    return true;
                }
            }
        }
        match event {
            Event::Activated(id) if id == self.new_button => self.ask_new(ui),
            Event::Activated(id) if id == self.edit => self.ask_edit(ui),
            Event::Activated(id) if id == self.complete => {
                if let Some(open) = &self.open {
                    shared.ask(Request::Api(Api::UpdateTodo { id: open.id.clone(), change: json!({"status": "done"}) }));
                }
            }
            Event::Activated(id) if id == self.open_it => {
                if let Some(route) = self.open_it_route.clone() {
                    shared.go_to(route);
                }
            }
            Event::Activated(id) if id == self.words => {
                if let Some(Activated::Link(url)) = ui.update(self.words, |document, _| document.take_activated()).flatten() {
                    shared.follow(ui, self.words, &url);
                }
            }
            Event::RowChosen(id, row) if id == self.target => self.target_chosen(ui, row),
            _ => return false,
        }
        true
    }

    /// The task to send to has changed. Unless the prompt is the user's now, it's the one for that.
    fn target_chosen<B: Backend>(&mut self, ui: &mut Ui<B>, row: usize) {
        ui.update(self.target, |select, _| select.set_chosen(Some(row)));
        if let (Some(panel), Some(proposal)) = (&self.panel, self.open.as_ref().and_then(|open| open.proposal.as_ref()))
            && !panel.edited()
        {
            let prompt = if self.chosen_task(ui, &proposal.tasks).is_some() { &proposal.send_prompt } else { &proposal.start_prompt };
            panel.set_prompt(ui, prompt);
        }
        self.show_choice(ui);
        self.update_panel(ui);
    }

    /// The button says to send: to the chosen task, or if it's a new one, after asking where.
    fn send<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, prompt: String) {
        let Some(open) = &self.open else { return };
        let Some(proposal) = &open.proposal else { return };
        let id = open.id.clone();
        if let Some(task) = self.chosen_task(ui, &proposal.tasks) {
            let task_id = task.id.clone();
            self.runners.press(&id, shared, &prompt, |prompt, client_id| Api::RunTodo { id: id.clone(), prompt, client_id, target: RunTarget::Task(task_id) });
            self.update_panel(ui);
            return;
        }
        let mut dialog = Dialog::new(ui, m::todos_new_task()).confirm(m::todos_start_task()).max_size(620, 520);
        let body = dialog.body();
        let suggested = proposal.start.clone();
        let fields = ChooserFields::new(dialog.window(), body, shared, &prompt, suggested);
        dialog.window().focus(fields.prompt);
        if let Ok(opened) = dialog.open(ui) {
            self.chooser = Some(Chooser { dialog: opened, fields });
            if let Some(panel) = &mut self.panel {
                panel.set_preparing(true);
            }
            self.update_panel(ui);
        }
    }

    fn ask_new<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if self.form.is_none() {
            self.form = self.todo_form(ui, m::todos_new(), m::todos_create(), None);
        }
    }

    fn ask_edit<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if self.editing.is_none()
            && let Some(open) = self.open.clone()
        {
            let title = m::todos_edit();
            self.editing = self.todo_form(ui, title, m::todos_save(), Some(&open));
        }
    }

    fn todo_form<B: Backend>(&self, ui: &mut Ui<B>, title: oscar_ui::Msg, confirm: oscar_ui::Msg, item: Option<&TodoItem>) -> Option<TodoForm> {
        let mut form = Dialog::new(ui, title).confirm(confirm);
        let body = form.body();
        let window = form.window();
        let grid = window.add(body, Grid::new(2).gap(6));
        let name = labeled(window, grid, m::todos_title(), TextArea::field().label(m::todos_title()).max_bytes(TITLE_BYTES));
        window.set_min_size(name, FIELD_WIDTH, 0);
        let next_step = labeled(window, grid, m::todos_next_step(), TextArea::lines(2, 6).label(m::todos_next_step()).max_bytes(MAX_INPUT));
        let details = item.map(|_| labeled(window, grid, m::todos_details(), TextArea::lines(4, 8).label(m::todos_details()).max_bytes(MAX_INPUT)));
        if let Some(item) = item {
            window.update(name, |field, cx| field.set_text(cx, &item.title));
            window.update(next_step, |field, cx| field.set_text(cx, &item.next_step));
            if let Some(details) = details {
                window.update(details, |field, cx| field.set_text(cx, &item.details));
            }
        }
        window.focus(name);
        let dialog = form.open(ui).ok()?;
        Some(TodoForm { dialog, title: name, next_step, details })
    }

    fn handle_forms<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        if let Some(form) = &self.form
            && let Some(answer) = form.dialog.handle(&event)
        {
            if answer == Asked::Confirm {
                let title = field_text(ui, form.title);
                if title.trim().is_empty() {
                    // It stays open for the title it needs.
                    ui.focus(form.title);
                    return true;
                }
                let next_step = field_text(ui, form.next_step);
                self.creating = true;
                shared.ask(Request::Api(Api::NewTodo { title: title.trim().to_string(), next_step }));
            }
            form.dialog.close(ui);
            self.form = None;
            return true;
        }
        if let Some(form) = &self.editing
            && let Some(answer) = form.dialog.handle(&event)
        {
            if answer == Asked::Confirm {
                let title = field_text(ui, form.title);
                if title.trim().is_empty() {
                    ui.focus(form.title);
                    return true;
                }
                if let Some(open) = &self.open {
                    let mut change = Map::new();
                    let mut changed = |key: &str, now: String, was: &str| {
                        if now != was {
                            change.insert(key.to_string(), Value::String(now));
                        }
                    };
                    changed("title", title.trim().to_string(), &open.title);
                    changed("nextStep", field_text(ui, form.next_step), &open.next_step);
                    if let Some(details) = form.details {
                        changed("details", field_text(ui, details), &open.details);
                    }
                    if !change.is_empty() {
                        shared.ask(Request::Api(Api::UpdateTodo { id: open.id.clone(), change: Value::Object(change) }));
                    }
                }
            }
            form.dialog.close(ui);
            self.editing = None;
            return true;
        }
        let Some(chooser) = &mut self.chooser else { return false };
        if let Event::RowChosen(id, row) = event
            && chooser.fields.row_chosen(ui, id, row)
        {
            return true;
        }
        let Some(answer) = chooser.dialog.handle(&event) else { return false };
        if answer == Asked::Confirm {
            match chooser.fields.read(ui) {
                Err(control) => {
                    ui.focus(control);
                    return true;
                }
                Ok((start, prompt)) => {
                    chooser.dialog.close(ui);
                    self.chooser = None;
                    self.start(ui, shared, start, prompt);
                    return true;
                }
            }
        }
        chooser.dialog.close(ui);
        self.chooser = None;
        if let Some(panel) = &mut self.panel {
            panel.set_preparing(false);
        }
        self.update_panel(ui);
        true
    }

    /// Runs the next step in a new task, where the user said.
    fn start<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, start: ProposalStart, prompt: String) {
        let Some(open) = &self.open else { return };
        let id = open.id.clone();
        let place = joined(&[start.machine_name.as_deref().unwrap_or(&start.machine_id), &start.harness, &start.cwd]);
        self.runners.press(&id, shared, &prompt, |prompt, client_id| Api::RunTodo { id: id.clone(), prompt, client_id, target: RunTarget::Start(Box::new(start)) });
        if let Some(panel) = &mut self.panel {
            panel.set_preparing(false);
            panel.set_prompt(ui, &prompt);
            panel.set_target(ui, m::todos_starts_on(place.as_str()));
        }
        self.update_panel(ui);
    }

    /// Hears the server.
    pub(super) fn news<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, news: &News) {
        if self.runners.news(news, ui.backend().now()) {
            self.update_panel(ui);
        }
        match news {
            News::Stale if self.showing => self.reload(shared, None),
            News::Todo(id) if self.showing => self.reload(shared, Some(id)),
            News::Answer(Answer::Todos(list)) => {
                self.todos = list.todos.clone();
                self.loaded = true;
                shared.list_stale = true;
            }
            News::Answer(Answer::Todo(item)) => {
                if core::mem::take(&mut self.creating) {
                    shared.ask(Request::Api(Api::Todos { status: String::from("open") }));
                }
                if let Some(todo) = self.todos.iter_mut().find(|todo| todo.id == item.id) {
                    *todo = item.clone();
                }
                shared.list_stale = true;
                let wanted = self.wanted.as_ref().is_some_and(|wanted| *wanted == item.number.to_string() || *wanted == item.id);
                if wanted {
                    self.say(ui, "");
                    self.fill(ui, item.clone());
                }
            }
            News::ApiFailed { call: Api::Todo(id), why, .. } if self.wanted.as_ref() == Some(id) => {
                if self.open.is_none() {
                    ui.update(self.heading, |heading, _| heading.set_plain(""));
                }
                self.say(ui, why);
            }
            News::ApiFailed { call: Api::NewTodo { .. }, why, .. } => {
                self.creating = false;
                shared.say_plain(ui, why);
            }
            News::ApiFailed { call: Api::UpdateTodo { .. }, why, .. } => self.say(ui, why),
            News::ApiFailed { call: Api::Todos { .. }, why, .. } => {
                self.failed = Some(why.clone());
                shared.list_stale = true;
                shared.say_plain(ui, why);
            }
            _ => {}
        }
    }

    /// What's on show may be out of date.
    fn reload(&mut self, shared: &mut Shared, id: Option<&str>) {
        shared.ask(Request::Api(Api::Todos { status: String::from("open") }));
        let open = self.open.as_ref().is_some_and(|open| id.is_none_or(|id| open.id == id));
        if let Some(wanted) = self.wanted.as_ref().filter(|_| open || self.open.is_none()) {
            shared.ask(Request::Api(Api::Todo(wanted.clone())));
        }
    }

    pub(super) fn wake_at(&self) -> Option<u64> {
        self.runners.wake_at()
    }

    pub(super) fn tick(&mut self, shared: &mut Shared, now: u64) {
        self.runners.tick(shared, now);
    }
}
