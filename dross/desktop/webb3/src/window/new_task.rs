//! New task: a page in the Tasks section.
use alloc::{boxed::Box, string::{String, ToString}, vec::Vec};
use super::{MAX_INPUT, Shared, list::show_names};
use crate::{api::Machine, endpoints::NewSession, m, net::{News, Request}, route::Route};
use oscar_ui::{
    Backend, Event, Id, Ui,
    widgets::{Button, Column, Frame, Label, List, Row, Scroll, Stack, TextArea},
};

/// What the form's fields are kept as, as drafts.
const PROMPT: &str = "new-task:prompt";
const FOLDER: &str = "new-task:folder";

pub(super) struct NewTask {
    machine_list: Id<List>,
    harness_list: Id<List>,
    folder_list: Id<List>,
    folder: Id<TextArea>,
    prompt: Id<TextArea>,
    start: Id<Button>,
    cancel: Id<Button>,
    machine_ids: Vec<String>,
    harnesses: Vec<String>,
    folders: Vec<String>,
    machine: Option<String>,
    harness: Option<String>,
    start_id: Option<(String, String)>,
    showing: bool,
    /// Whether the drafts from last time are in the fields.
    restored: bool,
}

impl NewTask {
    pub(super) fn build<B: Backend>(ui: &mut Ui<B>, pages: Id<Stack>) -> Self {
        let form = ui.add(pages, Column::new().gap(6));
        ui.add(form, Label::new(m::machine()));
        let frame = ui.add(form, Frame::sunken());
        ui.set_flex(frame, 1);
        let scroll = ui.add(frame, Scroll::new());
        let machine_list = ui.add(scroll, List::new());
        ui.add(form, Label::new(m::harness()));
        let frame = ui.add(form, Frame::sunken());
        ui.set_min_size(frame, 0, 72);
        let scroll = ui.add(frame, Scroll::new());
        let harness_list = ui.add(scroll, List::new());
        ui.add(form, Label::new(m::folder()));
        let frame = ui.add(form, Frame::sunken());
        ui.set_flex(frame, 1);
        let scroll = ui.add(frame, Scroll::new());
        let folder_list = ui.add(scroll, List::new());
        let folder = ui.add(form, TextArea::field().label(m::folder()).max_bytes(4096));
        ui.add(form, Label::new(m::prompt()));
        let prompt = ui.add(form, TextArea::lines(3, 6).label(m::prompt()).max_bytes(MAX_INPUT));
        let buttons = ui.add(form, Row::new().gap(4).at_end());
        let cancel = ui.add(buttons, Button::new(m::cancel()));
        let start = ui.add(buttons, Button::new(m::start()));
        ui.set_enabled(start, false);
        Self {
            machine_list,
            harness_list,
            folder_list,
            folder,
            prompt,
            start,
            cancel,
            machine_ids: Vec::new(),
            harnesses: Vec::new(),
            folders: Vec::new(),
            machine: None,
            harness: None,
            start_id: None,
            showing: false,
            restored: false,
        }
    }

    pub(super) fn show<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &Shared) {
        self.showing = true;
        if !core::mem::replace(&mut self.restored, true) {
            for (field, key) in [(self.prompt, PROMPT), (self.folder, FOLDER)] {
                if let Some(draft) = shared.store.draft(key) {
                    ui.update(field, |field, cx| field.set_text(cx, draft));
                }
            }
        }
        self.show_machines(ui, shared);
        ui.focus(self.prompt);
    }
    pub(super) fn hide(&mut self) {
        self.showing = false;
    }

    pub(super) fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        match event {
            Event::Activated(id) if id == self.start => self.start_task(ui, shared),
            Event::Activated(id) if id == self.cancel => shared.close_detail(Route::Tasks),
            Event::Changed(id) if id == self.folder || id == self.prompt => {
                let (field, key) = if id == self.folder { (self.folder, FOLDER) } else { (self.prompt, PROMPT) };
                let text = ui.get(field).map_or(String::new(), |field| field.text().to_string());
                shared.store.set_draft(key, &text);
                self.update_start(ui);
            }
            Event::RowChosen(id, row) if id == self.machine_list => self.choose_machine(ui, shared, row),
            Event::RowChosen(id, row) if id == self.harness_list => {
                self.harness = self.harnesses.get(row).cloned();
                self.update_start(ui);
            }
            Event::RowChosen(id, row) if id == self.folder_list => {
                if let Some(path) = self.folders.get(row).cloned() {
                    ui.update(self.folder, |folder, cx| folder.set_text(cx, &path));
                    shared.store.set_draft(FOLDER, &path);
                    self.update_start(ui);
                }
            }
            _ => return false,
        }
        true
    }

    pub(super) fn news<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, news: &News) {
        match news {
            News::Lists { .. } if self.showing => self.show_machines(ui, shared),
            News::Folders(machine, folders) => {
                if self.machine.as_deref() == Some(machine) {
                    show_names(ui, self.folder_list, folders, None);
                    self.folders = folders.clone();
                }
            }
            News::Started(session) => {
                self.start_id = None;
                ui.update(self.prompt, |prompt, cx| prompt.set_text(cx, ""));
                shared.store.set_draft(PROMPT, "");
                shared.go_to(Route::task(session));
                shared.refresh();
            }
            News::StartFailed(why) => shared.say_plain(ui, why),
            _ => {}
        }
    }

    fn show_machines<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &Shared) {
        let online: Vec<&Machine> = shared.machines.iter().filter(|m| m.online).collect();
        let names: Vec<String> = online.iter().map(|m| m.name.clone()).collect();
        self.machine_ids = online.iter().map(|m| m.id.clone()).collect();
        let selected = self.machine.as_ref().and_then(|id| self.machine_ids.iter().position(|m| m == id));
        show_names(ui, self.machine_list, &names, selected);
    }

    fn choose_machine<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, row: usize) {
        let Some(id) = self.machine_ids.get(row).cloned() else { return };
        let harnesses: Vec<String> = shared.machines.iter().find(|m| m.id == id).map_or(Vec::new(), |m| m.harnesses.keys().cloned().collect());
        show_names(ui, self.harness_list, &harnesses, Some(0));
        self.harness = harnesses.first().cloned();
        self.harnesses = harnesses;
        self.folders.clear();
        show_names(ui, self.folder_list, &[], None);
        shared.ask(Request::Folders(id.clone()));
        self.machine = Some(id);
        self.update_start(ui);
    }

    fn update_start<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let filled = |ui: &Ui<B>, id: Id<TextArea>| ui.get(id).is_some_and(|t| !t.text().trim().is_empty());
        let ready = self.machine.is_some() && self.harness.is_some() && filled(ui, self.folder) && filled(ui, self.prompt);
        ui.set_enabled(self.start, ready);
    }

    fn start_task<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let (Some(machine), Some(harness)) = (self.machine.clone(), self.harness.clone()) else { return };
        let text = |id: Id<TextArea>| ui.get(id).map_or(String::new(), |t| t.text().trim().to_string());
        let (folder, prompt) = (text(self.folder), text(self.prompt));
        if folder.is_empty() || prompt.is_empty() {
            return;
        }
        let client_id = match &self.start_id {
            Some((sent, client_id)) if *sent == prompt => client_id.clone(),
            _ => shared.new_id(),
        };
        self.start_id = Some((prompt.clone(), client_id.clone()));
        shared.ask(Request::Start(Box::new(NewSession { machine, harness, folder, prompt, client_id, ..NewSession::default() })));
    }
}
