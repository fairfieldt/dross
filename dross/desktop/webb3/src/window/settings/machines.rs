//! Settings > Machines: PARITY.md section 4.2. The machines themselves are `Shared::machines`, which every refresh brings.
//! A row is changed in place, so that a name being edited and where the keyboard is survive whatever the server says.
use alloc::{string::{String, ToString}, vec::Vec};
use super::parts::{Ago, Copies, FocusBack, Page, QUIET, ago, buttons, group, heading, joined, line, note, set_line, set_plain_line};
use super::super::{MAX_INPUT, Shared};
use super::swatch::Swatch;
use crate::{
    api::{Machine, MachineRequest},
    endpoints::{Answer, Api},
    m,
    net::{News, Request},
    rules::machine_color,
};
use oscar_ui::{
    Answer as Choice, Backend, Dialog, Event, Id, Msg, OpenDialog, Ui,
    widgets::{Align, Button, Checkbox, Column, Label, Row, Stack, TextArea},
};

/// The widths of the table's columns, against each other.
const WEIGHTS: [u16; 4] = [24, 22, 32, 22];

/// The server's palette. A color that's one of these is saved by its name.
const PRESETS: [(&str, fn() -> Msg); 10] = [
    ("blue", m::settings_color_blue),
    ("green", m::settings_color_green),
    ("red", m::settings_color_red),
    ("purple", m::settings_color_purple),
    ("amber", m::settings_color_amber),
    ("pink", m::settings_color_pink),
    ("teal", m::settings_color_teal),
    ("indigo", m::settings_color_indigo),
    ("brown", m::settings_color_brown),
    ("olive", m::settings_color_olive),
];

/// What's typed as a color, with or without its `#`.
fn typed_color(text: &str) -> Option<u32> {
    let digits = text.trim();
    let digits = digits.strip_prefix('#').unwrap_or(digits);
    (digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit())).then(|| u32::from_str_radix(digits, 16).ok()).flatten()
}

/// What the server is told for a color: a preset's name if it is one.
fn color_name(color: u32) -> String {
    match PRESETS.iter().find(|(name, _)| machine_color(Some(name)) == color) {
        Some((name, _)) => name.to_string(),
        None => format!("#{color:06x}"),
    }
}

struct MachineRow {
    id: String,
    root: Id<Column>,
    cells: Id<Row>,
    swatch: Id<Swatch>,
    name: Id<Button>,
    seen: Id<Label>,
    agents: Id<Label>,
    system: Id<Label>,
    vm: Id<Label>,
    error: Id<Label>,
    hide: Id<Checkbox>,
    /// What the server last said, to go back to if a change fails.
    hidden: bool,
    /// Whether a change to `hide` is on its way.
    saving: bool,
}

/// A machine's name being edited, under its row.
struct Editor {
    machine: String,
    root: Id<Column>,
    field: Id<TextArea>,
    error: Id<Label>,
    save: Id<Button>,
    cancel: Id<Button>,
    clear: Id<Button>,
}

struct RequestRow {
    code: String,
    root: Id<Column>,
    dont: Id<Button>,
    add: Id<Button>,
}

struct ColorForm {
    dialog: OpenDialog,
    machine: String,
    swatches: Vec<(Id<Swatch>, u32)>,
    hex: Id<TextArea>,
    error: Id<Label>,
}

pub(super) struct Machines {
    page: Page,
    requests_box: Id<Column>,
    table: Id<Column>,
    show_hidden: Id<Checkbox>,
    refresh: Id<Button>,
    add_box: Id<Column>,
    add_built: bool,
    copies: Copies,
    rows: Vec<MachineRow>,
    requests: Vec<MachineRequest>,
    request_rows: Vec<RequestRow>,
    editor: Option<Editor>,
    color: Option<ColorForm>,
    /// Whether the server has said what's asking to be added.
    loaded: bool,
    back: FocusBack,
}

impl Machines {
    pub(super) fn build<B: Backend>(ui: &mut Ui<B>, stack: Id<Stack>) -> Self {
        let page = Page::build(ui, stack);
        let requests_box = ui.add(page.body, Column::new().gap(6));
        ui.set_visible(requests_box, false);
        let table = ui.add(page.body, Column::new().gap(0));
        let header = ui.add(table, Row::new().gap(6).padding(3).align(Align::Start).rule_bottom());
        for (title, weight) in [m::machine(), m::settings_machines_status(), m::settings_machines_agents(), m::settings_machines_actions()].into_iter().zip(WEIGHTS) {
            let cell = ui.add(header, Label::new(title));
            ui.set_flex(cell, weight);
        }
        let show_hidden = ui.add(page.body, Checkbox::new(m::settings_machines_show_hidden()));
        note(ui, page.body, m::settings_machines_hidden_note());
        let row = buttons(ui, page.body);
        let refresh = ui.add(row, Button::new(m::settings_refresh()));
        let add_box = ui.add(page.body, Column::new().gap(10));
        Self {
            page,
            requests_box,
            table,
            show_hidden,
            refresh,
            add_box,
            add_built: false,
            copies: Copies::default(),
            rows: Vec::new(),
            requests: Vec::new(),
            request_rows: Vec::new(),
            editor: None,
            color: None,
            loaded: false,
            back: FocusBack::default(),
        }
    }

    pub(super) fn show<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        self.build_add(ui, shared);
        if !self.loaded {
            self.page.say(ui, m::settings_loading());
        }
        self.sync_rows(ui, shared);
        self.reload(shared);
    }

    fn reload(&mut self, shared: &mut Shared) {
        shared.refresh();
        shared.ask(Request::Api(Api::MachineRequests));
    }

    /// The instructions, with the commands for this server.
    fn build_add<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &Shared) {
        if self.add_built || shared.origin.is_empty() {
            return;
        }
        self.add_built = true;
        let origin = shared.origin.as_str();
        let plugins = format!("{origin}/plugins");
        let column = group(ui, self.add_box, Some(m::settings_machines_add()));
        note(ui, column, m::settings_machines_add_intro());

        let codes = &mut self.copies;
        ui.add(column, Label::new(m::settings_machines_claude()));
        codes.code(ui, column, &format!("claude plugin install webb3 --marketplace {plugins}"));
        note(ui, column, m::settings_machines_claude_or(plugins.as_str()));

        ui.add(column, Label::new(m::settings_machines_codex()));
        codes.code(ui, column, &format!("codex plugin marketplace add {plugins}"));
        codes.code(ui, column, "codex plugin add webb3@webb3");
        note(ui, column, m::settings_machines_codex_or(plugins.as_str()));

        ui.add(column, Label::new(m::settings_machines_neither()));
        note(ui, column, m::settings_machines_unix());
        codes.code(ui, column, &format!("curl -fsSL {origin}/install.sh | sh"));
        note(ui, column, m::settings_machines_windows());
        codes.code(ui, column, &format!("{origin}/downloads/webb3-daemon-windows-x86_64.exe"));
        codes.code(ui, column, &format!("webb3-daemon connect {origin}"));

        ui.add(column, Label::new(m::settings_machines_bypass()));
        note(ui, column, m::settings_machines_bypass_detail());
        codes.code(ui, column, "\"crossSessionInbound\": \"accept\"");
    }

    /// The machines to list. A machine whose VM was deleted is gone, whatever's asked.
    fn shown<'a, B: Backend>(&self, ui: &Ui<B>, shared: &'a Shared) -> Vec<&'a Machine> {
        let hidden_too = ui.get(self.show_hidden).is_some_and(Checkbox::is_checked);
        shared
            .machines
            .iter()
            .filter(|machine| hidden_too || !machine.default_hidden)
            .filter(|machine| machine.vm.as_ref().is_none_or(|vm| vm.state != "deleted"))
            .collect()
    }

    /// Makes the rows say what the server said. Only a change in which machines are listed makes new rows.
    fn sync_rows<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &Shared) {
        let machines = self.shown(ui, shared);
        let same = machines.len() == self.rows.len() && machines.iter().zip(&self.rows).all(|(machine, row)| machine.id == row.id);
        if !same {
            // What's being typed goes along, if its machine does.
            let typed = self.editor.as_ref().map(|editor| {
                let text = ui.get(editor.field).map_or(String::new(), TextArea::text);
                (editor.machine.clone(), text)
            });
            self.editor = None;
            for row in self.rows.drain(..) {
                ui.remove(row.root);
            }
            self.rows = machines.iter().map(|machine| Self::add_row(ui, self.table, machine)).collect();
            if let Some((machine, text)) = typed
                && let Some(found) = machines.iter().find(|m| m.id == machine)
            {
                let found: &Machine = found;
                self.open_editor(ui, found, &text);
            }
        }
        for (row, machine) in self.rows.iter_mut().zip(&machines) {
            Self::update_row(ui, shared, row, machine);
        }
    }

    fn add_row<B: Backend>(ui: &mut Ui<B>, table: Id<Column>, machine: &Machine) -> MachineRow {
        let root = ui.add(table, Column::new().gap(4));
        let cells = ui.add(root, Row::new().gap(6).padding(3).align(Align::Start).rule_bottom());

        let identity = ui.add(cells, Row::new().gap(4).align(Align::Center));
        ui.set_flex(identity, WEIGHTS[0]);
        let swatch = ui.add(identity, Swatch::new(m::settings_machines_color(machine.name.as_str()), machine_color(machine.color.as_deref())));
        let name = ui.add(identity, Button::plain(machine.name.clone()).link());
        ui.set_flex(name, 1);

        let seen = ui.add(cells, Label::plain("").color(QUIET));
        ui.set_flex(seen, WEIGHTS[1]);

        let about = ui.add(cells, Column::new().gap(2));
        ui.set_flex(about, WEIGHTS[2]);
        let agents = ui.add(about, Label::plain("").color(QUIET));
        let system = line(ui, about);
        let vm = line(ui, about);
        let error = ui.add(about, Label::plain(""));
        ui.set_visible(error, false);

        let actions = ui.add(cells, Column::new());
        ui.set_flex(actions, WEIGHTS[3]);
        let hide = ui.add(actions, Checkbox::new(m::settings_machines_hide()));

        MachineRow { id: machine.id.clone(), root, cells, swatch, name, seen, agents, system, vm, error, hide, hidden: machine.default_hidden, saving: false }
    }

    fn update_row<B: Backend>(ui: &mut Ui<B>, shared: &Shared, row: &mut MachineRow, machine: &Machine) {
        let color = machine_color(machine.color.as_deref());
        ui.update(row.swatch, |swatch, _| {
            swatch.set_color(color);
            swatch.set_label(m::settings_machines_color(machine.name.as_str()));
        });
        ui.update(row.name, |name, _| name.set_plain(machine.name.clone()));

        let seen = if machine.online {
            m::settings_machines_connected()
        } else {
            match (machine.last_seen_at, ago(ui, machine.last_seen_at, shared.now())) {
                (None, _) => m::settings_machines_never(),
                (Some(_), None) => m::settings_machines_not_connected(),
                (Some(_), Some(Ago::JustNow)) => m::settings_machines_seen_now(),
                (Some(_), Some(Ago::Since(age))) => m::settings_machines_seen(age.as_str()),
                (Some(_), Some(Ago::On(date))) => m::settings_machines_seen_on(date.as_str()),
            }
        };
        ui.update(row.seen, |label, _| label.set_message(seen));

        if machine.harnesses.is_empty() {
            ui.update(row.agents, |label, _| label.set_message(m::settings_machines_none_reported()));
        } else {
            let words: Vec<String> = machine.harnesses.iter().map(|(name, version)| format!("{name} {version}")).collect();
            ui.update(row.agents, |label, _| label.set_plain(words.join(", ")));
        }
        let mut system = Vec::new();
        if let Some(os) = &machine.os {
            system.push(m::settings_value(os.as_str()));
        }
        if let Some(version) = &machine.daemon_version {
            system.push(m::settings_machines_daemon(version.as_str()));
        }
        let words = (!system.is_empty()).then(|| joined(ui, &system));
        set_line(ui, row.system, words);
        set_line(ui, row.vm, machine.vm.as_ref().map(|vm| m::settings_machines_vm(vm.state.as_str())));
        set_plain_line(ui, row.error, machine.vm.as_ref().and_then(|vm| vm.error.as_deref()).unwrap_or(""));

        row.hidden = machine.default_hidden;
        if !row.saving {
            ui.update(row.hide, |hide, _| hide.set_checked(machine.default_hidden));
        }
    }

    fn open_editor<B: Backend>(&mut self, ui: &mut Ui<B>, machine: &Machine, text: &str) {
        let Some(row) = self.rows.iter().find(|row| row.id == machine.id) else { return };
        ui.set_visible(row.cells, false);
        let root = ui.add(row.root, Column::new().gap(4).padding(3));
        let field = ui.add(
            root,
            TextArea::field().label(m::settings_machines_name()).placeholder(m::settings_value(machine.registered_name.as_str())).submit_on_enter().max_bytes(MAX_INPUT),
        );
        ui.update(field, |field, cx| field.set_text(cx, text));
        let error = ui.add(root, Label::plain(""));
        ui.set_visible(error, false);
        let actions = buttons(ui, root);
        let save = ui.add(actions, Button::new(m::settings_save()));
        let cancel = ui.add(actions, Button::new(m::cancel()).cancel());
        let clear = ui.add(actions, Button::new(m::settings_machines_use_registered()));
        ui.focus(field);
        self.editor = Some(Editor { machine: machine.id.clone(), root, field, error, save, cancel, clear });
    }

    fn close_editor<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let Some(editor) = self.editor.take() else { return };
        ui.remove(editor.root);
        if let Some(row) = self.rows.iter().find(|row| row.id == editor.machine) {
            ui.set_visible(row.cells, true);
            ui.focus(row.name);
        }
    }

    fn set_editor_enabled<B: Backend>(&self, ui: &mut Ui<B>, enabled: bool) {
        if let Some(editor) = &self.editor {
            for id in [editor.save, editor.cancel, editor.clear] {
                ui.set_enabled(id, enabled);
            }
            ui.set_enabled(editor.field, enabled);
        }
    }

    fn save_name<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let Some(editor) = &self.editor else { return };
        let name = ui.get(editor.field).map_or(String::new(), |field| field.text().trim().to_string());
        let machine = editor.machine.clone();
        set_plain_line(ui, editor.error, "");
        self.set_editor_enabled(ui, false);
        shared.ask(Request::Api(Api::MachineDisplayName { machine, name }));
    }

    fn open_color<B: Backend>(&mut self, ui: &mut Ui<B>, machine: &Machine) {
        let now = machine_color(machine.color.as_deref());
        let mut form = Dialog::new(ui, m::settings_machines_color_title(machine.name.as_str())).confirm(m::settings_save());
        let body = form.body();
        let window = form.window();
        let row = window.add(body, Row::new().gap(4).wrap());
        let swatches: Vec<(Id<Swatch>, u32)> = PRESETS
            .iter()
            .map(|(name, label)| {
                let color = machine_color(Some(name));
                let swatch = window.add(row, Swatch::new(label(), color));
                window.update(swatch, |swatch, _| swatch.set_chosen(color == now));
                (swatch, color)
            })
            .collect();
        window.add(body, Label::new(m::settings_machines_hex()));
        let hex = window.add(body, TextArea::field().label(m::settings_machines_hex()).placeholder(m::settings_machines_hex_placeholder()).max_bytes(16));
        window.update(hex, |hex, cx| hex.set_text(cx, &format!("#{now:06x}")));
        let error = window.add(body, Label::plain(""));
        window.set_visible(error, false);
        window.focus(hex);
        if let Ok(dialog) = form.open(ui) {
            self.color = Some(ColorForm { dialog, machine: machine.id.clone(), swatches, hex, error });
        }
    }

    fn handle_color<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        let Some(form) = &self.color else { return false };
        match form.dialog.handle(&event) {
            Some(Choice::Confirm) => {
                let text = ui.get(form.hex).map_or(String::new(), TextArea::text);
                match typed_color(&text) {
                    Some(color) => {
                        form.dialog.close(ui);
                        let machine = form.machine.clone();
                        self.color = None;
                        shared.ask(Request::Api(Api::MachineColor { machine, color: color_name(color) }));
                    }
                    None => {
                        ui.update(form.error, |error, _| error.set_message(m::settings_machines_hex_bad()));
                        ui.set_visible(form.error, true);
                    }
                }
                return true;
            }
            Some(_) => {
                form.dialog.close(ui);
                self.color = None;
                return true;
            }
            None => {}
        }
        match event {
            Event::Activated(id) => {
                let Some(color) = form.swatches.iter().find(|(swatch, _)| id == *swatch).map(|(_, color)| *color) else { return false };
                ui.update(form.hex, |hex, cx| hex.set_text(cx, &format!("#{color:06x}")));
                Self::mark_color(ui, form, color);
                true
            }
            Event::Changed(id) if id == form.hex => {
                let text = ui.get(form.hex).map_or(String::new(), TextArea::text);
                Self::mark_color(ui, form, typed_color(&text).unwrap_or(u32::MAX));
                ui.set_visible(form.error, false);
                true
            }
            _ => false,
        }
    }

    fn mark_color<B: Backend>(ui: &mut Ui<B>, form: &ColorForm, color: u32) {
        for (swatch, own) in &form.swatches {
            ui.update(*swatch, |swatch, _| swatch.set_chosen(*own == color));
        }
    }

    pub(super) fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        if self.handle_color(ui, shared, event) {
            return true;
        }
        match event {
            Event::Activated(id) if id == self.refresh => self.reload(shared),
            Event::Activated(id) if self.copies.handle(ui, shared, id) => {}
            Event::Changed(id) if id == self.show_hidden => self.sync_rows(ui, shared),
            Event::Submitted(id) if self.editor.as_ref().is_some_and(|editor| id == editor.field) => self.save_name(ui, shared),
            Event::Activated(id) if self.editor.as_ref().is_some_and(|editor| id == editor.save) => self.save_name(ui, shared),
            Event::Activated(id) if self.editor.as_ref().is_some_and(|editor| id == editor.cancel) => self.close_editor(ui),
            Event::Activated(id) if self.editor.as_ref().is_some_and(|editor| id == editor.clear) => {
                if let Some(editor) = &self.editor {
                    ui.update(editor.field, |field, cx| field.set_text(cx, ""));
                    ui.focus(editor.field);
                }
            }
            Event::Activated(id) => {
                if let Some(row) = self.rows.iter().find(|row| id == row.name) {
                    let Some(machine) = shared.machines.iter().find(|m| m.id == row.id).cloned() else { return true };
                    self.close_editor(ui);
                    let text = machine.display_name.clone().unwrap_or_default();
                    self.open_editor(ui, &machine, &text);
                } else if let Some(row) = self.rows.iter().find(|row| id == row.swatch) {
                    let Some(machine) = shared.machines.iter().find(|m| m.id == row.id).cloned() else { return true };
                    self.open_color(ui, &machine);
                } else if let Some(request) = self.request_rows.iter().find(|row| id == row.dont || id == row.add) {
                    let code = request.code.clone();
                    let add = id == request.add;
                    ui.set_enabled(request.dont, false);
                    ui.set_enabled(request.add, false);
                    shared.ask(Request::Api(Api::DecideMachine { code, add }));
                } else {
                    return false;
                }
            }
            Event::Changed(id) => {
                let Some(row) = self.rows.iter_mut().find(|row| id == row.hide) else { return false };
                let default_hidden = ui.get(row.hide).is_some_and(Checkbox::is_checked);
                row.saving = true;
                self.back.set(row.hide);
                ui.set_enabled(row.hide, false);
                shared.ask(Request::Api(Api::MachineVisibility { machine: row.id.clone(), default_hidden }));
            }
            _ => return false,
        }
        true
    }

    fn show_requests<B: Backend>(&mut self, ui: &mut Ui<B>) {
        for row in self.request_rows.drain(..) {
            ui.remove(row.root);
        }
        ui.set_visible(self.requests_box, !self.requests.is_empty());
        for request in &self.requests {
            let root = group(ui, self.requests_box, Some(m::settings_machines_wants(request.name.as_str())));
            let mut about: Vec<Msg> = [&request.os, &request.arch].into_iter().flatten().filter(|part| !part.is_empty()).map(|part| m::settings_value(part.as_str())).collect();
            if request.replaces {
                about.push(m::settings_machines_replaces());
            }
            if !about.is_empty() {
                let words = joined(ui, &about);
                note(ui, root, words);
            }
            let (dont, add) = decision(ui, root);
            self.request_rows.push(RequestRow { code: request.code.clone(), root, dont, add });
        }
    }

    pub(super) fn news<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, news: &News, showing: bool) {
        match news {
            News::Lists { .. } => {
                self.sync_rows(ui, shared);
                if showing {
                    shared.ask(Request::Api(Api::MachineRequests));
                }
            }
            News::Answer(Answer::MachineRequests(requests)) => {
                if !self.loaded {
                    self.loaded = true;
                    self.page.quiet(ui);
                }
                if *requests != self.requests {
                    self.requests = requests.clone();
                    self.show_requests(ui);
                }
            }
            News::ApiFailed { call: Api::MachineRequests, why, .. } => self.page.say_plain(ui, why),
            News::Answer(Answer::Done(Api::MachineVisibility { machine, default_hidden })) => {
                if let Some(row) = self.rows.iter_mut().find(|row| row.id == *machine) {
                    row.saving = false;
                    row.hidden = *default_hidden;
                    ui.set_enabled(row.hide, true);
                    self.back.restore(ui);
                }
                self.page.quiet(ui);
                shared.refresh();
            }
            News::ApiFailed { call: Api::MachineVisibility { machine, .. }, .. } => {
                if let Some(row) = self.rows.iter_mut().find(|row| row.id == *machine) {
                    row.saving = false;
                    let hidden = row.hidden;
                    ui.update(row.hide, |hide, _| hide.set_checked(hidden));
                    ui.set_enabled(row.hide, true);
                    self.back.restore(ui);
                }
                self.page.say(ui, m::settings_machines_hide_failed());
            }
            News::Answer(Answer::Done(Api::MachineDisplayName { .. })) => {
                self.close_editor(ui);
                shared.refresh();
            }
            News::ApiFailed { call: Api::MachineDisplayName { .. }, status, why } => {
                self.set_editor_enabled(ui, true);
                if let Some(editor) = &self.editor {
                    match status {
                        Some(_) => set_plain_line(ui, editor.error, why),
                        None => {
                            ui.update(editor.error, |error, _| error.set_message(m::settings_machines_name_failed()));
                            ui.set_visible(editor.error, true);
                        }
                    }
                    ui.focus(editor.field);
                }
            }
            News::Answer(Answer::Done(Api::MachineColor { .. })) => {
                self.page.quiet(ui);
                shared.refresh();
            }
            News::ApiFailed { call: Api::MachineColor { .. }, .. } => self.page.say(ui, m::settings_machines_color_failed()),
            News::Answer(Answer::Done(Api::DecideMachine { .. })) => self.reload(shared),
            News::ApiFailed { call: Api::DecideMachine { code, .. }, why, .. } => {
                if let Some(row) = self.request_rows.iter().find(|row| row.code == *code) {
                    ui.set_enabled(row.dont, true);
                    ui.set_enabled(row.add, true);
                }
                if showing {
                    self.page.say_plain(ui, why);
                    shared.ask(Request::Api(Api::MachineRequests));
                }
            }
            _ => {}
        }
    }
}

/// The two answers to a machine asking to be added: Don't add, and Add.
pub(super) fn decision<B: Backend>(ui: &mut Ui<B>, parent: Id<Column>) -> (Id<Button>, Id<Button>) {
    let row = buttons(ui, parent);
    let dont = ui.add(row, Button::new(m::settings_machines_dont_add()));
    let add = ui.add(row, Button::new(m::settings_machines_do_add()));
    (dont, add)
}

/// `#/add/<code>`: one machine asking to be added, from a link.
pub(super) struct AddMachine {
    page: Page,
    title: Id<Label>,
    detail: Id<Label>,
    actions: Id<Column>,
    dont: Id<Button>,
    add: Id<Button>,
    machines: Id<Button>,
    code: Option<String>,
}

impl AddMachine {
    pub(super) fn build<B: Backend>(ui: &mut Ui<B>, stack: Id<Stack>) -> Self {
        let page = Page::build(ui, stack);
        let title = heading(ui, page.body, m::settings_machines_add());
        let detail = line(ui, page.body);
        let actions = ui.add(page.body, Column::new());
        let (dont, add) = decision(ui, actions);
        ui.set_visible(title, false);
        ui.set_visible(actions, false);
        let machines = ui.add(page.body, Button::new(m::settings_machines()).link());
        Self { page, title, detail, actions, dont, add, machines, code: None }
    }

    pub(super) fn show<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, code: &str) {
        self.code = Some(code.to_string());
        ui.set_visible(self.title, false);
        ui.set_visible(self.actions, false);
        set_line(ui, self.detail, None);
        self.page.say(ui, m::settings_loading());
        shared.ask(Request::Api(Api::MachineRequest(code.to_string())));
    }

    pub(super) fn hide(&mut self) {
        self.code = None;
    }

    fn is_for(&self, code: &str) -> bool {
        self.code.as_ref().is_some_and(|own| own.eq_ignore_ascii_case(code))
    }

    fn render<B: Backend>(&mut self, ui: &mut Ui<B>, request: &MachineRequest) {
        let name = request.name.as_str();
        let title = match request.state.as_str() {
            "approved" => m::settings_add_added(name),
            "denied" => m::settings_add_not_added(name),
            "expired" => m::settings_add_expired(),
            _ => m::settings_add_title(name),
        };
        self.page.quiet(ui);
        ui.update(self.title, |label, _| label.set_message(title));
        ui.set_visible(self.title, true);
        let pending = request.state == "pending";
        ui.set_visible(self.actions, pending);
        ui.set_enabled(self.dont, true);
        ui.set_enabled(self.add, true);
        let detail = if pending {
            let mut about: Vec<Msg> = [&request.os, &request.arch].into_iter().flatten().filter(|part| !part.is_empty()).map(|part| m::settings_value(part.as_str())).collect();
            if request.replaces {
                about.push(m::settings_machines_replaces());
            }
            (!about.is_empty()).then(|| joined(ui, &about))
        } else if request.state == "expired" {
            Some(m::settings_add_expired_detail())
        } else {
            None
        };
        set_line(ui, self.detail, detail);
    }

    pub(super) fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        let Some(code) = self.code.clone() else { return false };
        match event {
            Event::Activated(id) if id == self.machines => shared.go_to(crate::route::Route::Machines),
            Event::UnhandledKey { key: oscar_ui::Key::Escape, .. } => shared.go_to(crate::route::Route::Machines),
            Event::Activated(id) if id == self.dont || id == self.add => {
                let add = id == self.add;
                ui.set_enabled(self.dont, false);
                ui.set_enabled(self.add, false);
                shared.ask(Request::Api(Api::DecideMachine { code, add }));
            }
            _ => return false,
        }
        true
    }

    pub(super) fn news<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, news: &News) {
        let Some(code) = self.code.clone() else { return };
        match news {
            News::Answer(Answer::MachineRequest(request)) if self.is_for(&request.code) => self.render(ui, request),
            News::ApiFailed { call: Api::MachineRequest(asked), status: Some(404), .. } if self.is_for(asked) => {
                self.page.quiet(ui);
                ui.set_visible(self.title, false);
                ui.set_visible(self.actions, false);
                set_line(ui, self.detail, Some(m::settings_add_unknown()));
            }
            News::ApiFailed { call: Api::MachineRequest(asked), why, .. } if self.is_for(asked) => self.page.say_plain(ui, why),
            News::Answer(Answer::Done(Api::DecideMachine { code: decided, .. })) if self.is_for(decided) => {
                shared.ask(Request::Api(Api::MachineRequest(code)));
            }
            News::ApiFailed { call: Api::DecideMachine { code: decided, .. }, why, .. } if self.is_for(decided) => {
                self.page.say_plain(ui, why);
                ui.set_enabled(self.dont, true);
                ui.set_enabled(self.add, true);
            }
            News::Lists { .. } => shared.ask(Request::Api(Api::MachineRequest(code))),
            _ => {}
        }
    }
}
