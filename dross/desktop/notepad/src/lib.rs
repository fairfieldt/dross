//! A basic text editor: one document, File and Edit menus, keyboard shortcuts. The program reads
//! and writes the files and tells this what happened.
#![no_std]

extern crate alloc;

use alloc::{string::String, vec, vec::Vec};
use oscar_text::Truncate;
use oscar_ui::{
    Backend, Event, Id, Key, Mods, Msg, Ui,
    widgets::{
        Align, Button, Column, Label, MenuBar, MenuEntry, MenuItem, Row, Stack, TextArea, primary_shift_shortcut,
        primary_shortcut,
    },
};

include!(concat!(env!("OUT_DIR"), "/messages.rs"));

pub const WIDTH: u32 = 640;
pub const HEIGHT: u32 = 480;
/// The smallest size the user can make the window.
pub const MIN_WIDTH: u32 = 300;
pub const MIN_HEIGHT: u32 = 200;
/// Largest file it opens, in bytes. Every keystroke lays out the whole document.
pub const MAX_FILE: usize = 256 * 1024;

const NEW: u32 = 1;
const OPEN: u32 = 2;
const SAVE: u32 = 3;
const SAVE_AS: u32 = 4;
const QUIT: u32 = 5;
const UNDO: u32 = 6;
const REDO: u32 = 7;
const CUT: u32 = 8;
const COPY: u32 = 9;
const PASTE: u32 = 10;
const SELECT_ALL: u32 = 11;

/// What the window asks of its driver.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Open(String),
    Save(String, String),
}

/// Why a file operation failed: the system's words, or one of these.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    NotText,
    TooLarge,
    Other(String),
}

/// What to do once the user has dealt with unsaved changes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum After {
    New,
    Prompt,
    Quit,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Prompt {
    Open,
    Save,
}

const STATUS_PAGE: usize = 0;
const PROMPT_PAGE: usize = 1;
const CONFIRM_PAGE: usize = 2;

pub struct Notepad {
    bar: Id<MenuBar>,
    area: Id<TextArea>,
    foot: Id<Stack>,
    status: Id<Label>,
    prompt_label: Id<Label>,
    prompt_field: Id<TextArea>,
    prompt_ok: Id<Button>,
    prompt_cancel: Id<Button>,
    discard: Id<Button>,
    keep: Id<Button>,
    prompt: Option<Prompt>,
    after: Option<After>,
    path: Option<String>,
    /// The text as last opened or saved.
    saved: String,
    changed: bool,
    requests: Vec<Request>,
    pub closed: bool,
}

/// An item with the primary modifier and this key as its shortcut.
fn item(label: Msg, key: &str, command: u32) -> MenuEntry {
    MenuEntry::Item(MenuItem::new(label, command).shortcut(primary_shortcut(key)))
}

impl Notepad {
    pub fn build<B: Backend>(ui: &mut Ui<B>) -> Self {
        let root = ui.root();
        let bar = ui.add(
            root,
            MenuBar::new()
                .menu(
                    m::file(),
                    vec![
                        item(m::new(), "N", NEW),
                        item(m::open(), "O", OPEN),
                        item(m::save(), "S", SAVE),
                        MenuEntry::Item(MenuItem::new(m::save_as(), SAVE_AS).shortcut(primary_shift_shortcut("S"))),
                        MenuEntry::Separator,
                        MenuEntry::Item(MenuItem::new(m::quit(), QUIT)),
                    ],
                )
                .menu(
                    m::edit(),
                    vec![
                        MenuEntry::Item(MenuItem::new(m::undo(), UNDO).shortcut(primary_shortcut("Z")).enabled(false)),
                        item(m::redo(), "Y", REDO),
                        MenuEntry::Separator,
                        item(m::cut(), "X", CUT),
                        item(m::copy(), "C", COPY),
                        item(m::paste(), "V", PASTE),
                        MenuEntry::Separator,
                        item(m::select_all(), "A", SELECT_ALL),
                    ],
                ),
        );
        let area = ui.add(
            root,
            TextArea::document()
                .label(m::document())
                .max_bytes(MAX_FILE),
        );
        ui.set_flex(area, 1);

        let foot = ui.add(root, Stack::new());
        let page = ui.add(foot, Column::new().padding(4));
        let status = ui.add(page, Label::plain("").truncate(Truncate::Middle));

        let prompt_row = ui.add(foot, Row::new().padding(4).gap(6));
        let prompt_label = ui.add(prompt_row, Label::new(m::open_prompt()));
        let prompt_field = ui.add(
            prompt_row,
            TextArea::field().label(m::path()).submit_on_enter(),
        );
        ui.set_flex(prompt_field, 1);
        let prompt_cancel = ui.add(prompt_row, Button::new(m::cancel()).cancel());
        let prompt_ok = ui.add(prompt_row, Button::new(m::ok()));

        let confirm = ui.add(foot, Row::new().padding(4).gap(6).align(Align::Center));
        let question = ui.add(confirm, Label::new(m::unsaved()));
        ui.set_flex(question, 1);
        let keep = ui.add(confirm, Button::new(m::cancel()));
        let discard = ui.add(confirm, Button::new(m::discard()));

        ui.focus(area);
        Self {
            bar,
            area,
            foot,
            status,
            prompt_label,
            prompt_field,
            prompt_ok,
            prompt_cancel,
            discard,
            keep,
            prompt: None,
            after: None,
            path: None,
            saved: String::new(),
            changed: false,
            requests: Vec::new(),
            closed: false,
        }
    }

    pub fn take_requests(&mut self) -> Vec<Request> {
        core::mem::take(&mut self.requests)
    }

    pub fn path(&self) -> Option<&str> {
        self.path.as_deref()
    }

    pub fn is_changed(&self) -> bool {
        self.changed
    }

    /// The window's title now: the file's name, marked if there are unsaved changes.
    pub fn title(&self) -> Msg {
        let name = self
            .path
            .as_deref()
            .map(|p| p.rsplit('/').next().unwrap_or(p));
        match (name, self.changed) {
            (None, false) => m::title(),
            (Some(name), false) => m::title_file(name),
            (Some(name), true) => m::title_changed(name),
            (None, true) => m::title_changed("Untitled"),
        }
    }

    fn page<B: Backend>(&self, ui: &mut Ui<B>, page: usize) {
        ui.update(self.foot, |foot, _| foot.show(page));
    }

    fn show_status<B: Backend>(&self, ui: &mut Ui<B>, message: Option<Msg>) {
        ui.update(self.status, |status, _| match message {
            Some(message) => status.set_message(message),
            None => status.set_plain(""),
        });
        self.page(ui, STATUS_PAGE);
    }

    fn back_to_document<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.prompt = None;
        self.after = None;
        self.page(ui, STATUS_PAGE);
        ui.focus(self.area);
    }

    fn ask_path<B: Backend>(&mut self, ui: &mut Ui<B>, prompt: Prompt) {
        self.prompt = Some(prompt);
        let label = if prompt == Prompt::Open {
            m::open_prompt()
        } else {
            m::save_prompt()
        };
        ui.update(self.prompt_label, |l, _| l.set_message(label));
        let start = match (&self.path, prompt) {
            (Some(path), Prompt::Save) => path.clone(),
            _ => String::new(),
        };
        ui.update(self.prompt_field, |f, cx| f.set_text(cx, &start));
        self.page(ui, PROMPT_PAGE);
        ui.frame().ok();
        ui.focus(self.prompt_field);
    }

    /// Runs `after` now, or asks first if that would lose unsaved changes.
    fn guarded<B: Backend>(&mut self, ui: &mut Ui<B>, after: After) {
        if self.changed {
            self.after = Some(after);
            self.page(ui, CONFIRM_PAGE);
            ui.frame().ok();
            ui.focus(self.keep);
        } else {
            self.proceed(ui, after);
        }
    }

    fn proceed<B: Backend>(&mut self, ui: &mut Ui<B>, after: After) {
        self.after = None;
        match after {
            After::New => {
                ui.update(self.area, |a, cx| a.set_text(cx, ""));
                self.path = None;
                self.saved = String::new();
                self.changed = false;
                self.show_status(ui, None);
                ui.focus(self.area);
            }
            After::Prompt => self.ask_path(ui, Prompt::Open),
            After::Quit => self.closed = true,
        }
    }

    fn save<B: Backend>(&mut self, ui: &mut Ui<B>) {
        match self.path.clone() {
            Some(path) => {
                let text = ui.get(self.area).map(|a| a.text()).unwrap_or_default();
                self.requests.push(Request::Save(path, text));
            }
            None => self.ask_path(ui, Prompt::Save),
        }
    }

    fn submit_prompt<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let path = ui
            .get(self.prompt_field)
            .map(|f| f.text())
            .unwrap_or_default();
        let path = String::from(path.trim());
        if path.is_empty() {
            return;
        }
        match self.prompt {
            Some(Prompt::Open) => self.requests.push(Request::Open(path)),
            Some(Prompt::Save) => {
                let text = ui.get(self.area).map(|a| a.text()).unwrap_or_default();
                self.requests.push(Request::Save(path, text));
            }
            None => {}
        }
        self.back_to_document(ui);
    }

    fn command<B: Backend>(&mut self, ui: &mut Ui<B>, command: u32) {
        match command {
            NEW => self.guarded(ui, After::New),
            OPEN => self.guarded(ui, After::Prompt),
            SAVE => self.save(ui),
            SAVE_AS => self.ask_path(ui, Prompt::Save),
            QUIT => self.guarded(ui, After::Quit),
            UNDO => {
                ui.update(self.area, |a, cx| a.undo(cx));
            }
            REDO => {
                ui.update(self.area, |a, cx| a.redo(cx));
            }
            CUT => {
                ui.update(self.area, |a, cx| a.cut(cx));
            }
            COPY => {
                ui.update(self.area, |a, cx| a.copy(cx));
            }
            PASTE => {
                ui.update(self.area, |a, cx| a.paste(cx));
            }
            SELECT_ALL => {
                ui.update(self.area, |a, cx| a.select_all(cx));
            }
            _ => {}
        }
    }

    /// Makes the menu say what can be done now.
    fn sync_menu<B: Backend>(&self, ui: &mut Ui<B>) {
        let can_undo = ui.get(self.area).is_some_and(TextArea::can_undo);
        let shown = ui.get(self.bar).and_then(|bar| bar.item(UNDO)).is_some_and(|item| item.enabled);
        if can_undo != shown {
            ui.update(self.bar, |bar, cx| bar.set_enabled(cx, UNDO, can_undo));
        }
    }

    /// Responds to one event from `Ui::wait`. Returns whether the title should change.
    pub fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, event: Event) -> bool {
        let before = (self.changed, self.path.clone());
        match event {
            Event::Command(command) => self.command(ui, command),
            Event::Changed(id) if id == self.area => {
                self.changed = ui.get(self.area).is_some_and(|a| a.text() != self.saved);
                if self.prompt.is_none() && self.after.is_none() {
                    self.show_status(ui, None);
                }
            }
            Event::Submitted(id) if id == self.prompt_field => self.submit_prompt(ui),
            Event::Activated(id) if id == self.prompt_ok => self.submit_prompt(ui),
            Event::Activated(id) if id == self.prompt_cancel => self.back_to_document(ui),
            Event::Activated(id) if id == self.keep => self.back_to_document(ui),
            Event::Activated(id) if id == self.discard => {
                if let Some(after) = self.after {
                    self.proceed(ui, after);
                }
            }
            Event::UnhandledKey {
                key: Key::Character(c),
                mods,
            } if mods.shortcut() => match (c.to_ascii_lowercase(), mods.has(Mods::SHIFT)) {
                ('n', _) => self.guarded(ui, After::New),
                ('o', _) => self.guarded(ui, After::Prompt),
                ('s', true) => self.ask_path(ui, Prompt::Save),
                ('s', false) => self.save(ui),
                _ => {}
            },
            Event::UnhandledKey {
                key: Key::Escape, ..
            } if self.prompt.is_some() || self.after.is_some() => {
                self.back_to_document(ui);
            }
            Event::CloseRequested => self.guarded(ui, After::Quit),
            _ => {}
        }
        self.sync_menu(ui);
        before != (self.changed, self.path.clone())
    }

    /// The driver read a file.
    pub fn opened<B: Backend>(&mut self, ui: &mut Ui<B>, path: &str, text: &str) {
        ui.update(self.area, |a, cx| a.set_text(cx, text));
        self.path = Some(String::from(path));
        self.saved = ui.get(self.area).map(|a| a.text()).unwrap_or_default();
        self.changed = false;
        self.show_status(ui, None);
        ui.focus(self.area);
        self.sync_menu(ui);
    }

    /// The driver wrote a file.
    pub fn saved<B: Backend>(&mut self, ui: &mut Ui<B>, path: &str, text: &str) {
        self.path = Some(String::from(path));
        self.saved = String::from(text);
        self.changed = ui.get(self.area).is_some_and(|a| a.text() != self.saved);
        self.show_status(ui, Some(m::saved(path)));
    }

    fn why(failure: &Failure, ui_intl: &oscar_intl::Intl) -> String {
        match failure {
            Failure::NotText => ui_intl.format(&m::not_text()),
            Failure::TooLarge => ui_intl.format(&m::too_large()),
            Failure::Other(why) => why.clone(),
        }
    }

    pub fn open_failed<B: Backend>(&mut self, ui: &mut Ui<B>, path: &str, failure: &Failure) {
        let why = Self::why(failure, ui.intl());
        self.show_status(ui, Some(m::cant_open(path, why)));
    }

    pub fn save_failed<B: Backend>(&mut self, ui: &mut Ui<B>, path: &str, failure: &Failure) {
        let why = Self::why(failure, ui.intl());
        self.show_status(ui, Some(m::cant_save(path, why)));
    }
}
