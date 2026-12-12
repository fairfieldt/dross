//! Six: a code editor with Vim's keys and syntax colors, native to Oscar. The editor itself is in [`vim`], with no toolkit in
//! it; this is the window around that, which holds a [`view::CodeEditor`] for each pane of each tab. The program reads and
//! writes the files, and tells this what happened.
#![no_std]

extern crate alloc;

pub mod buffer;
pub mod chars;
#[doc(hidden)]
pub mod cost;
pub mod lex;
pub mod lsp;
pub mod project;
pub mod view;
pub mod vim;

use alloc::{format, string::String, vec, vec::Vec};
use buffer::{Buffer, Snapshot};
use oscar_text::{Truncate, clean};
use oscar_ui::{
    Alert, Answer, AnyId, Backend, Container, Event, FileChoice, FileDialog, FileEntry, Id, Key as UiKey, Mods, Msg, OpenDialog, Relation, Ui,
    widgets::{
        Column, Frame, Label, List, ListRow, MenuBar, MenuEntry, MenuItem, Row, Scroll, Split, Stack, TabBar, TextArea, primary_shift_shortcut,
        primary_shortcut,
    },
};
use oscar_term::TerminalView;
use project::Hit;
use six_run::{Ask, Tell};
use view::{CodeEditor, Ruler, ViewInput};
use vim::{After, Effect, Key, Layout, Mode, Vim, VisualKind};

include!(concat!(env!("OUT_DIR"), "/messages.rs"));

pub const WIDTH: u32 = 900;
pub const HEIGHT: u32 = 640;
/// The smallest size the user can make the window.
pub const MIN_WIDTH: u32 = 320;
pub const MIN_HEIGHT: u32 = 160;
/// Largest file it opens, in bytes. A file is read whole and its text kept a second time, so a 32-bit machine, which
/// may have 112 MB in all, opens less.
#[cfg(target_pointer_width = "64")]
pub const MAX_FILE: usize = 512 << 20;
#[cfg(target_pointer_width = "32")]
pub const MAX_FILE: usize = 32 << 20;

const NEW_TAB: u32 = 1;
const OPEN: u32 = 2;
const SAVE: u32 = 3;
const SAVE_AS: u32 = 4;
const CLOSE_TAB: u32 = 5;
const QUIT: u32 = 6;
const UNDO: u32 = 7;
const REDO: u32 = 8;
const CUT: u32 = 9;
const COPY: u32 = 10;
const PASTE: u32 = 11;
const FIND: u32 = 12;
const FIND_NEXT: u32 = 13;
const SPLIT_DOWN: u32 = 14;
const SPLIT_RIGHT: u32 = 15;
const LINE_NUMBERS: u32 = 16;
const NEXT_TAB: u32 = 17;
const PREVIOUS_TAB: u32 = 18;
const GO_TO_LINE: u32 = 19;
const FIND_FILE: u32 = 20;
const FIND_IN_PROJECT: u32 = 21;
const FILES_PANE: u32 = 22;
const BUILD: u32 = 23;
const GIT_STATUS: u32 = 24;
const PROBLEMS: u32 = 25;
const STOP: u32 = 26;

/// Most rows the panel lists. Past this, a better query is what's wanted.
const MOST_FOUND: usize = 200;
const MOST_HITS: usize = 2000;
/// Where the configuration file is, under the directory the program is given.
pub const CONFIG_FILE: &str = ".config/six/config.toml";
/// The longest file a language server hears about at each key. Longer ones, when they're saved.
const TOLD_EACH_KEY: usize = 256 << 10;

/// What the window asks of its driver.
#[derive(Clone)]
pub enum Request {
    /// Read this file into this buffer.
    Read { buffer: usize, path: String },
    /// Replace this file with what's in this buffer, and say how that went with `written` or `write_failed`.
    Write { buffer: usize, path: String, text: Snapshot, after: After },
    /// Open a window for a `FileDialog` and hand it to `start_dialog`.
    ShowFileWindow,
    /// List this directory for the dialog that's open.
    List(String),
    /// Close the dialog's window: `dialog_closed` has been done.
    CloseFileWindow,
    /// List this directory for the file pane, and give it to `tree_listed`.
    ListTree(String),
    /// Find every file that `.gitignore` doesn't leave out, and give them to `files_found`.
    FindFiles,
    /// Look for a pattern in those files, giving what's found to `hits_found` and the end to `search_done`. A new one replaces it.
    SearchFiles(String),
    /// Send this to the helper that runs Linux programs, starting it if need be, and give what comes back to `helper_told`. If there's
    /// no helper, say so with `helper_missing`.
    Helper(Ask),
}

/// Why a file operation failed: the system's words, or one of these.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    NotText,
    TooLarge,
    Other(String),
}

/// What a file dialog is open for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Purpose {
    Open,
    SaveAs { buffer: usize, after: After },
}

/// What's left to do once the user has dealt with unsaved changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AfterAsk {
    CloseTab(usize),
    Quit,
}

/// What the panel under the code is showing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Panel {
    Finder,
    Search,
    Git,
    Problems,
    Output,
}

/// What a program the helper's running is for.
enum Job {
    /// Its output goes to the terminal in the panel, and is kept to look for places in.
    Build { text: String },
    Git { text: String },
    Language,
}

/// One tab's controls.
struct Page {
    tab: u64,
    column: Id<Column>,
    /// What's in the column.
    content: Option<AnyId>,
    layout: Layout,
    panes: Vec<(usize, Id<CodeEditor>)>,
}

pub struct Six {
    pub vim: Vim,
    bar: Id<MenuBar>,
    tab_bar: Id<TabBar>,
    stack: Id<Stack>,
    pages: Vec<Page>,
    foot: Id<Stack>,
    mode: Id<Label>,
    message: Id<Label>,
    ruler: Id<Ruler>,
    prompt: Id<Label>,
    field: Id<TextArea>,
    /// The command line shows in the field.
    field_open: bool,
    /// What the status row says, to change it only when that changes.
    shown_mode: Option<Mode>,
    shown_message: String,
    shown_title: String,
    requests: Vec<Request>,
    asking: Option<(OpenDialog, AfterAsk)>,
    dialog: Option<(FileDialog, Purpose)>,
    /// The program's window has a dialog coming, for this.
    wanted_dialog: Option<Purpose>,
    /// The next paste is for what the editor is waiting on, rather than Super-V.
    paste_for_editor: bool,
    panel_box: Id<Column>,
    panel_prompt: Id<Label>,
    panel_field: Id<TextArea>,
    panel_list: Id<List>,
    panel: Option<Panel>,
    /// Every file, once it's been asked for.
    file_index: Option<Vec<String>>,
    /// What the panel's rows open: a path, and a place in it.
    keys_go_to: Option<usize>,
    /// What the status row last said, and what the driver has yet to put in the log.
    logged: Option<String>,
    to_log: Vec<String>,
    panel_rows: Vec<(String, usize, usize)>,
    panel_selected: usize,
    /// Where going through search hits with `:cn` has got to.
    hit_at: usize,
    hits: Vec<Hit>,
    tree_box: Id<Column>,
    tree_list: Id<List>,
    tree_open: bool,
    /// Folders the file pane has shown open, and what's in those it's read.
    tree_folders: Vec<String>,
    tree_listings: Vec<(String, Vec<FileEntry>)>,
    panel_stack: Id<Stack>,
    terminal: Id<TerminalView>,
    next_process: u32,
    jobs: Vec<(u32, Job)>,
    /// The program running in the terminal.
    build_process: Option<u32>,
    language: Option<(u32, lsp::Client)>,
    /// The language server couldn't start or has gone, so it isn't tried again.
    language_gone: bool,
    /// Files it's been told about, and the text's version each time.
    told_language: Vec<(String, u64)>,
    /// What it says is wrong, by path.
    problems: Vec<(String, Vec<lsp::Diagnostic>)>,
    width: u32,
    height: u32,
    pub closed: bool,
}

fn item(label: Msg, key: &str, command: u32) -> MenuEntry {
    MenuEntry::Item(MenuItem::new(label, command).shortcut(primary_shortcut(key)))
}

fn plain_item(label: Msg, command: u32) -> MenuEntry {
    MenuEntry::Item(MenuItem::new(label, command))
}

impl Six {
    pub fn build<B: Backend>(ui: &mut Ui<B>, width: u32, height: u32) -> Self {
        // Everything touches, as what's in a window of text has no need of space around it.
        let root = ui.add(ui.root(), Column::new().gap(0));
        ui.set_flex(root, 1);
        let bar = ui.add(
            root,
            MenuBar::new()
                .menu(
                    m::file(),
                    vec![
                        item(m::new_tab(), "T", NEW_TAB),
                        item(m::open(), "O", OPEN),
                        item(m::save(), "S", SAVE),
                        MenuEntry::Item(MenuItem::new(m::save_as(), SAVE_AS).shortcut(primary_shift_shortcut("S"))),
                        MenuEntry::Separator,
                        item(m::close_tab(), "W", CLOSE_TAB),
                        item(m::quit(), "Q", QUIT),
                    ],
                )
                .menu(
                    m::edit(),
                    vec![
                        item(m::undo(), "Z", UNDO),
                        MenuEntry::Item(MenuItem::new(m::redo(), REDO).shortcut(primary_shift_shortcut("Z"))),
                        MenuEntry::Separator,
                        item(m::cut(), "X", CUT),
                        item(m::copy(), "C", COPY),
                        item(m::paste(), "V", PASTE),
                        MenuEntry::Separator,
                        item(m::find(), "F", FIND),
                        item(m::find_next(), "G", FIND_NEXT),
                        MenuEntry::Item(MenuItem::new(m::find_in_project(), FIND_IN_PROJECT).shortcut(primary_shift_shortcut("F"))),
                    ],
                )
                .menu(
                    m::view(),
                    vec![
                        item(m::files_pane(), "B", FILES_PANE),
                        MenuEntry::Separator,
                        plain_item(m::split_down(), SPLIT_DOWN),
                        plain_item(m::split_right(), SPLIT_RIGHT),
                        MenuEntry::Separator,
                        MenuEntry::Item(MenuItem::new(m::line_numbers(), LINE_NUMBERS).checked(true)),
                    ],
                )
                .menu(
                    m::go(),
                    vec![
                        plain_item(m::next_tab(), NEXT_TAB),
                        plain_item(m::previous_tab(), PREVIOUS_TAB),
                        MenuEntry::Separator,
                        item(m::find_file(), "P", FIND_FILE),
                        plain_item(m::go_to_line(), GO_TO_LINE),
                    ],
                )
                .menu(
                    m::tools(),
                    vec![
                        MenuEntry::Item(MenuItem::new(m::build(), BUILD).shortcut(primary_shift_shortcut("B"))),
                        plain_item(m::stop(), STOP),
                        MenuEntry::Separator,
                        plain_item(m::git_status(), GIT_STATUS),
                        plain_item(m::problems(), PROBLEMS),
                    ],
                ),
        );
        let tab_bar = ui.add(root, TabBar::new().with_new_button(m::new_tab()));
        ui.set_visible(tab_bar, false);
        // The file pane, then the code over the panel.
        let outer = ui.add(root, Split::side_by_side(220).label(m::files_pane()));
        ui.set_flex(outer, 1);
        let tree_box = ui.add(outer, Column::new().gap(0));
        ui.set_flex(tree_box, 1);
        let tree_scroll = ui.add(tree_box, Scroll::new());
        ui.set_flex(tree_scroll, 1);
        let tree_list = ui.add(tree_scroll, List::new().label(m::files_pane()).without_type_ahead());
        ui.set_visible(tree_box, false);
        let middle = ui.add(outer, Split::new(height / 3).label(m::panel()));
        ui.set_flex(middle, 1);
        let stack = ui.add(middle, Stack::new());
        ui.set_flex(stack, 1);
        let panel_stack = ui.add(middle, Stack::new());
        ui.set_flex(panel_stack, 1);
        let panel_box = ui.add(panel_stack, Column::new().gap(0));
        ui.set_flex(panel_box, 1);
        let panel_row = ui.add(panel_box, Row::new().padding(3).gap(4));
        let panel_prompt = ui.add(panel_row, Label::new(m::find_file()));
        let panel_field = ui.add(panel_row, TextArea::field().label(m::panel_query()).submit_on_enter());
        ui.set_flex(panel_field, 1);
        let panel_frame = ui.add(panel_box, Frame::sunken().padding(1));
        ui.set_flex(panel_frame, 1);
        let panel_scroll = ui.add(panel_frame, Scroll::new());
        let panel_list = ui.add(panel_scroll, List::new().label(m::panel()).without_type_ahead());
        let terminal = ui.add(panel_stack, TerminalView::new());
        ui.set_visible(panel_stack, false);
        let foot = ui.add(root, Stack::new());
        let status = ui.add(foot, Row::new().padding(3).gap(8).rule_top());
        let mode = ui.add(status, Label::new(m::mode_normal()));
        let message = ui.add(status, Label::plain("").truncate(Truncate::Middle));
        ui.set_flex(message, 1);
        let ruler = ui.add(status, Ruler::new());
        let command_row = ui.add(foot, Row::new().padding(3).gap(4).rule_top());
        let prompt = ui.add(command_row, Label::plain(":"));
        let field = ui.add(command_row, TextArea::field().label(m::command()).submit_on_enter());
        ui.set_flex(field, 1);
        let mut vim = Vim::new();
        // What suits code, where Vim's own defaults are for compatibility.
        for word in ["number", "autoindent", "hlsearch", "incsearch", "ignorecase", "smartcase", "tabstop=4", "shiftwidth=4", "expandtab"] {
            vim.set_option(word);
        }
        vim.ask_for_names = true;
        let mut six = Self {
            vim,
            bar,
            tab_bar,
            stack,
            pages: Vec::new(),
            foot,
            mode,
            message,
            ruler,
            prompt,
            field,
            field_open: false,
            shown_mode: None,
            shown_message: String::new(),
            shown_title: String::new(),
            requests: Vec::new(),
            asking: None,
            dialog: None,
            wanted_dialog: None,
            paste_for_editor: false,
            panel_box,
            panel_prompt,
            panel_field,
            panel_list,
            panel: None,
            file_index: None,
            keys_go_to: None,
            logged: None,
            to_log: Vec::new(),
            panel_rows: Vec::new(),
            panel_selected: 0,
            hit_at: 0,
            hits: Vec::new(),
            tree_box,
            tree_list,
            tree_open: false,
            tree_folders: Vec::new(),
            tree_listings: Vec::new(),
            panel_stack,
            terminal,
            next_process: 1,
            jobs: Vec::new(),
            build_process: None,
            language: None,
            language_gone: false,
            told_language: Vec::new(),
            problems: Vec::new(),
            width,
            height,
            closed: false,
        };
        six.reconcile_layout(ui);
        six.focus_current(ui);
        six.update_status(ui);
        six
    }

    pub fn take_requests(&mut self) -> Vec<Request> {
        core::mem::take(&mut self.requests)
    }

    /// The window's title now: the file's name, marked if there are unsaved changes.
    pub fn title(&self, intl: &oscar_intl::Intl) -> Msg {
        let buffer = self.vim.buffer();
        match (self.buffer_name(buffer), buffer.modified()) {
            (None, false) => m::title(),
            (Some(name), false) => m::title_file(name),
            (Some(name), true) => m::title_changed(name),
            (None, true) => m::title_changed(intl.format(&m::untitled())),
        }
    }

    fn buffer_name(&self, buffer: &Buffer) -> Option<String> {
        buffer.path.as_deref().map(|path| String::from(path.rsplit('/').next().unwrap_or(path)))
    }

    /// What a tab says: its file's name, and a star if that has unsaved changes.
    fn tab_label(&self, ui_format: &dyn Fn(&Msg) -> String, buffer: &Buffer) -> String {
        let name = self.buffer_name(buffer).unwrap_or_else(|| ui_format(&m::untitled()));
        if buffer.modified() { format!("*{name}") } else { name }
    }

    /// The control of the pane with the keyboard.
    fn current_pane(&self) -> Option<Id<CodeEditor>> {
        let tab = self.vim.tabs.get(self.vim.tab)?;
        let window = tab.current;
        let page = self.pages.iter().find(|page| page.tab == tab.id)?;
        page.panes.iter().find(|(id, _)| *id == window).map(|(_, id)| *id)
    }

    /// The text on the screen for a line of the current pane, for tests.
    pub fn shown_line<B: Backend>(&self, ui: &mut Ui<B>, line: usize) -> Option<String> {
        ui.get(self.current_pane()?)?.shown_text(line).map(String::from)
    }

    fn focus_current<B: Backend>(&self, ui: &mut Ui<B>) {
        if let Some(pane) = self.current_pane() {
            ui.focus(pane);
        }
    }

    // Keeping the controls the same as the editor's tabs and panes.

    fn page_for(&mut self, ui: &mut Ui<impl Backend>, tab: u64) -> usize {
        if let Some(at) = self.pages.iter().position(|page| page.tab == tab) {
            return at;
        }
        let column = ui.add(self.stack, Column::new().gap(0));
        self.pages.push(Page { tab, column, content: None, layout: Layout::Pane(usize::MAX), panes: Vec::new() });
        self.pages.len() - 1
    }

    fn build_panes<B: Backend, C: Container>(&self, ui: &mut Ui<B>, parent: Id<C>, layout: &Layout, size: (u32, u32), panes: &mut Vec<(usize, Id<CodeEditor>)>) -> AnyId {
        match layout {
            Layout::Pane(window) => {
                let name = ui.intl().format(&m::code());
                let pane = ui.add(parent, CodeEditor::new(*window, name));
                ui.set_flex(pane, 1);
                panes.push((*window, pane));
                pane.into()
            }
            Layout::Split { side_by_side, first, second } => {
                let split = if *side_by_side { Split::side_by_side(size.0 / 2) } else { Split::new(size.1 / 2) };
                let split = ui.add(parent, split);
                ui.set_flex(split, 1);
                let inner = if *side_by_side { (size.0 / 2, size.1) } else { (size.0, size.1 / 2) };
                self.build_panes(ui, split, first, inner, panes);
                self.build_panes(ui, split, second, inner, panes);
                split.into()
            }
        }
    }

    /// Makes the tab bar, the pages and the panes what the editor says they are.
    fn reconcile_layout<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let tabs: Vec<(u64, Layout)> = self.vim.tabs.iter().map(|tab| (tab.id, tab.layout.clone())).collect();
        // What's gone.
        let mut at = 0;
        while at < self.pages.len() {
            if tabs.iter().any(|(id, _)| *id == self.pages[at].tab) {
                at += 1;
            } else {
                let page = self.pages.remove(at);
                ui.remove(page.column);
            }
        }
        // What's new or different.
        for (id, layout) in &tabs {
            let at = self.page_for(ui, *id);
            if self.pages[at].layout != *layout {
                if let Some(content) = self.pages[at].content.take() {
                    ui.remove(content);
                }
                let column = self.pages[at].column;
                let mut panes = Vec::new();
                let content = self.build_panes(ui, column, layout, (self.width, self.height), &mut panes);
                let page = &mut self.pages[at];
                page.content = Some(content);
                page.panes = panes;
                page.layout = layout.clone();
            }
        }
        // The right one shows.
        let current = self.vim.tabs[self.vim.tab].id;
        let showing = self.pages.iter().position(|page| page.tab == current).unwrap_or(0);
        ui.update(self.stack, |stack, _| stack.show(showing));
        self.update_tab_bar(ui);
        self.focus_current(ui);
    }

    fn update_tab_bar<B: Backend>(&self, ui: &mut Ui<B>) {
        let labels: Vec<String> = self
            .vim
            .tabs
            .iter()
            .map(|tab| {
                let window = self.vim.window_at(tab.current);
                let buffer = window.and_then(|window| self.vim.buffer_at(window.buffer));
                let intl = ui.intl();
                buffer.map_or(String::new(), |buffer| self.tab_label(&|message| intl.format(message), buffer))
            })
            .collect();
        let selected = self.vim.tab;
        let count = labels.len();
        ui.set_visible(self.tab_bar, count > 1);
        let same = ui.get(self.tab_bar).is_some_and(|bar| bar.len() == count && bar.selected() == selected && (0..count).all(|at| bar.label(at) == Some(labels[at].as_str())));
        if same {
            return;
        }
        ui.update(self.tab_bar, |bar, _| {
            while !bar.is_empty() {
                bar.remove(0);
            }
            for label in &labels {
                bar.push(label);
            }
            bar.select(selected);
        });
    }

    // Input.

    fn key_for_editor(key: UiKey, mods: Mods) -> Option<Key> {
        let shift = mods.has(Mods::SHIFT);
        let ctrl = mods.has(Mods::CTRL);
        Some(match key {
            UiKey::Character(c) if ctrl => Key::Ctrl(c.to_ascii_lowercase()).normal(),
            UiKey::Character(c) => Key::Char(c),
            UiKey::Enter => Key::Enter,
            UiKey::Backspace => Key::Backspace,
            UiKey::Delete => Key::Delete,
            UiKey::Tab => Key::Tab,
            UiKey::Escape => Key::Esc,
            UiKey::Insert => Key::Insert,
            UiKey::PageUp => Key::PageUp,
            UiKey::PageDown => Key::PageDown,
            UiKey::Left if shift || ctrl => Key::WordLeft,
            UiKey::Right if shift || ctrl => Key::WordRight,
            UiKey::Up if shift => Key::PageUp,
            UiKey::Down if shift => Key::PageDown,
            UiKey::Left => Key::Left,
            UiKey::Right => Key::Right,
            UiKey::Up => Key::Up,
            UiKey::Down => Key::Down,
            UiKey::Home if ctrl => Key::FileStart,
            UiKey::End if ctrl => Key::FileEnd,
            UiKey::Home => Key::Home,
            UiKey::End => Key::End,
            _ => return None,
        })
    }

    fn pane_changed<B: Backend>(&mut self, ui: &mut Ui<B>, pane: Id<CodeEditor>, window: usize) {
        let (input, rows) = ui.update_in_place(pane, |pane, _| (pane.take_input(), pane.take_resized())).unwrap_or_default();
        if let Some(rows) = rows {
            self.vim.set_rows(window, rows);
        }
        for each in input {
            match each {
                ViewInput::Key(key, mods) => {
                    if let Some(key) = Self::key_for_editor(key, mods) {
                        self.vim.focus_window(window);
                        self.vim.feed(key);
                    }
                }
                ViewInput::Text(text) => {
                    self.vim.focus_window(window);
                    self.vim.feed_text(&text);
                }
                ViewInput::Press(place, clicks) => {
                    self.vim.focus_window(window);
                    self.vim.click(place, clicks);
                }
                ViewInput::Drag(place) => {
                    self.vim.focus_window(window);
                    self.vim.drag(place);
                }
                ViewInput::Wheel(delta) => {
                    self.vim.focus_window(window);
                    self.vim.scroll_lines(-delta * 3);
                }
                ViewInput::Paste(text) => {
                    self.vim.focus_window(window);
                    if core::mem::take(&mut self.paste_for_editor) {
                        self.vim.clipboard_arrived(&text);
                    } else {
                        self.vim.paste(&text);
                    }
                }
                ViewInput::Focus => self.vim.focus_window(window),
            }
        }
    }

    /// Responds to one event from `Ui::wait`.
    pub fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, event: Event) {
        if let Some((alert, after)) = &self.asking
            && let Some(answer) = alert.handle(&event)
        {
            let after = *after;
            self.asking = None;
            if answer == Answer::Confirm {
                match after {
                    AfterAsk::CloseTab(index) => {
                        self.vim.close_tab(index, true);
                    }
                    AfterAsk::Quit => self.vim.quit_all(true),
                }
            }
            self.after_vim(ui);
            return;
        }
        match event {
            Event::Changed(id) if id == self.field => self.field_changed(ui),
            Event::Changed(id) if id == self.panel_field => self.panel_changed(ui),
            Event::Changed(id) if id == self.terminal => self.terminal_changed(ui),
            Event::Submitted(id) if id == self.panel_field => self.panel_submit(ui),
            Event::RowChosen(id, row) if id == self.panel_list => self.panel_selected = row,
            Event::RowActivated(id, row) if id == self.panel_list => self.panel_open_row(ui, row),
            Event::RowActivated(id, row) if id == self.tree_list => self.tree_activated(ui, row),
            Event::RowToggled(id, row) if id == self.tree_list => self.tree_toggled(ui, row),
            Event::Changed(id) => {
                if let Some((pane, window)) = self.pane_with(id) {
                    self.pane_changed(ui, pane, window);
                }
            }
            Event::Submitted(id) if id == self.field => self.field_done(ui, true),
            Event::Command(command) => self.command(ui, command),
            Event::TabSelected(id, index) if id == self.tab_bar => self.vim.go_to_tab(index),
            Event::TabClosed(id, index) if id == self.tab_bar => self.close_tab_asking(ui, index),
            Event::TabAdded(id) if id == self.tab_bar => self.vim.tab_new(""),
            Event::Resized { width, height } => {
                self.width = width;
                self.height = height;
            }
            Event::UnhandledKey { key, mods } => self.unhandled_key(ui, key, mods),
            Event::CloseRequested => self.quit_asking(ui),
            _ => {}
        }
        self.after_vim(ui);
    }

    fn pane_with(&self, id: AnyId) -> Option<(Id<CodeEditor>, usize)> {
        for page in &self.pages {
            for (window, pane) in &page.panes {
                if AnyId::from(*pane) == id {
                    return Some((*pane, *window));
                }
            }
        }
        None
    }

    fn unhandled_key<B: Backend>(&mut self, ui: &mut Ui<B>, key: UiKey, mods: Mods) {
        if self.panel.is_some() && ui.focus_within(self.panel_box) {
            match key {
                UiKey::Escape => {
                    self.close_panel(ui);
                    return;
                }
                UiKey::Up | UiKey::Down => {
                    self.panel_move(ui, key == UiKey::Down);
                    return;
                }
                _ => {}
            }
        }
        if self.field_open {
            match key {
                UiKey::Escape => {
                    self.field_done(ui, false);
                    return;
                }
                UiKey::Up | UiKey::Down => {
                    let current = ui.get(self.field).map_or(String::new(), |field| field.text());
                    self.vim.cmdline_set_field(&current);
                    self.vim.cmdline_history(key == UiKey::Up);
                    let text = self.vim.cmdline.text.clone();
                    ui.update(self.field, |field, cx| field.set_text(cx, &text));
                    return;
                }
                _ => {}
            }
        }
        match key {
            UiKey::PageDown if mods.has(Mods::CTRL) => self.step_tab(true),
            UiKey::PageUp if mods.has(Mods::CTRL) => self.step_tab(false),
            UiKey::Character(c) if mods.has(Mods::SUPER) => {
                let shift = mods.has(Mods::SHIFT);
                match c.to_ascii_lowercase() {
                    's' if shift => self.save_as(),
                    's' => self.vim.run_ex("w"),
                    'o' => self.open_dialog(),
                    't' | 'n' => self.vim.tab_new(""),
                    'w' => self.close_tab_asking(ui, self.vim.tab),
                    'q' => self.quit_asking(ui),
                    'c' => self.copy(ui, false),
                    'x' => self.copy(ui, true),
                    'v' => self.paste_request(ui),
                    'z' if shift => self.vim.desktop_redo(),
                    'z' => self.vim.desktop_undo(),
                    'f' if shift => self.open_search(ui, ""),
                    'f' => self.vim.feed(Key::Char('/')),
                    'g' => self.vim.feed(Key::Char('n')),
                    'p' => self.open_finder(ui),
                    'b' if shift => self.vim.run_ex("make"),
                    'b' => self.toggle_tree(ui),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn step_tab(&mut self, next: bool) {
        let tabs = self.vim.tabs.len();
        let at = self.vim.tab;
        self.vim.go_to_tab(if next { (at + 1) % tabs } else { (at + tabs - 1) % tabs });
    }

    fn command<B: Backend>(&mut self, ui: &mut Ui<B>, command: u32) {
        match command {
            NEW_TAB => self.vim.tab_new(""),
            OPEN => self.open_dialog(),
            SAVE => self.vim.run_ex("w"),
            SAVE_AS => self.save_as(),
            CLOSE_TAB => self.close_tab_asking(ui, self.vim.tab),
            QUIT => self.quit_asking(ui),
            UNDO => self.vim.desktop_undo(),
            REDO => self.vim.desktop_redo(),
            CUT => self.copy(ui, true),
            COPY => self.copy(ui, false),
            PASTE => self.paste_request(ui),
            FIND => self.vim.feed(Key::Char('/')),
            FIND_NEXT => self.vim.feed(Key::Char('n')),
            SPLIT_DOWN => self.vim.run_ex("split"),
            SPLIT_RIGHT => self.vim.run_ex("vsplit"),
            LINE_NUMBERS => {
                self.vim.set_option("invnumber");
                let on = self.vim.options.number;
                ui.update(self.bar, |bar, cx| bar.set_checked(cx, LINE_NUMBERS, on));
            }
            NEXT_TAB => self.step_tab(true),
            PREVIOUS_TAB => self.step_tab(false),
            GO_TO_LINE => self.vim.feed(Key::Char(':')),
            FIND_FILE => self.open_finder(ui),
            FIND_IN_PROJECT => self.open_search(ui, ""),
            FILES_PANE => self.toggle_tree(ui),
            BUILD => self.vim.run_ex("make"),
            STOP => {
                if let Some(process) = self.build_process {
                    self.requests.push(Request::Helper(Ask::Signal { process, signal: 15 }));
                }
            }
            GIT_STATUS => self.git_status(),
            PROBLEMS => self.ask_problems(ui),
            _ => {}
        }
    }

    fn copy<B: Backend>(&mut self, ui: &mut Ui<B>, cut: bool) {
        if let Some(text) = self.vim.copy_for_desktop(cut)
            && let Some(pane) = self.current_pane()
        {
            ui.update_in_place(pane, |_, cx| cx.set_clipboard(&text));
        }
    }

    fn paste_request<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let Some(pane) = self.current_pane() else { return };
        self.paste_for_editor = false;
        if let Some(Some(text)) = ui.update_in_place(pane, |_, cx| cx.request_paste()) {
            self.vim.paste(&text);
        }
    }

    fn close_tab_asking<B: Backend>(&mut self, ui: &mut Ui<B>, index: usize) {
        let Some(tab) = self.vim.tabs.get(index) else { return };
        let mut panes = Vec::new();
        tab.layout.panes(&mut panes);
        let unsaved = panes.iter().find_map(|window| {
            let buffer = self.vim.buffer_at(self.vim.window_at(*window)?.buffer)?;
            buffer.modified().then_some(buffer)
        });
        match unsaved {
            Some(buffer) => {
                let name = self.buffer_name(buffer).unwrap_or_else(|| ui.intl().format(&m::untitled()));
                self.ask(ui, m::unsaved_close(clean::identifier(&name).into_owned()), AfterAsk::CloseTab(index));
            }
            None => {
                self.vim.close_tab(index, true);
            }
        }
    }

    fn quit_asking<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if self.vim.any_modified() {
            self.ask(ui, m::unsaved_quit(), AfterAsk::Quit);
        } else {
            self.vim.quit_all(true);
        }
    }

    fn ask<B: Backend>(&mut self, ui: &mut Ui<B>, question: Msg, after: AfterAsk) {
        if self.asking.is_some() {
            return;
        }
        match Alert::new(m::unsaved_title(), question).destructive(m::discard()).open(ui) {
            Ok(alert) => self.asking = Some((alert, after)),
            // Nothing's lost without asking.
            Err(_) => self.vim.note = Some(m::no_room()),
        }
    }

    // The command line.

    /// While a search is being typed, shows where it would land.
    fn field_changed<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let kind = self.vim.cmdline.kind;
        if !self.field_open || !self.vim.options.incsearch || !matches!(kind, '/' | '?') {
            return;
        }
        let text = ui.get(self.field).map_or(String::new(), |field| field.text());
        self.vim.preview_search(&text, kind == '?');
        self.after_vim(ui);
    }

    fn field_done<B: Backend>(&mut self, ui: &mut Ui<B>, run: bool) {
        if !self.field_open {
            return;
        }
        let text = ui.get(self.field).map_or(String::new(), |field| field.text());
        self.field_open = false;
        ui.update(self.foot, |foot, _| foot.show(0));
        self.focus_current(ui);
        self.vim.cmdline_finish(run.then_some(text.as_str()));
    }

    fn open_field<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.field_open = true;
        let (kind, text) = (self.vim.cmdline.kind, self.vim.cmdline.text.clone());
        let mut one = [0; 4];
        let prompt = String::from(&*kind.encode_utf8(&mut one));
        ui.update(self.prompt, |label, _| label.set_plain(prompt));
        ui.update(self.field, |field, cx| field.set_text(cx, &text));
        ui.update(self.foot, |foot, _| foot.show(1));
        ui.frame().ok();
        ui.focus(self.field);
    }

    // The panel under the code.

    fn show_panel<B: Backend>(&mut self, ui: &mut Ui<B>, panel: Panel, prompt: Msg, text: &str) {
        self.panel = Some(panel);
        self.panel_rows.clear();
        self.panel_selected = 0;
        ui.update(self.panel_prompt, |label, _| label.set_message(prompt));
        ui.update(self.panel_list, |list, cx| list.set_rows(cx, Vec::new()));
        ui.update(self.panel_field, |field, cx| field.set_text(cx, text));
        // Only what's being looked for has something to type.
        let asks = matches!(panel, Panel::Finder | Panel::Search);
        ui.set_visible(self.panel_field, asks);
        ui.update(self.panel_stack, |stack, _| stack.show(0));
        ui.set_visible(self.panel_stack, true);
        ui.frame().ok();
        if asks {
            ui.focus(self.panel_field);
        } else {
            ui.focus(self.panel_list);
        }
    }

    /// The list is what's been found, with the first selected for Enter.
    fn fill_panel<B: Backend>(&mut self, ui: &mut Ui<B>, rows: Vec<ListRow>) {
        let first = rows.first().map(|row| row.key.clone());
        ui.update(self.panel_list, |list, cx| {
            list.set_rows(cx, rows);
            if let Some(first) = &first {
                list.select_key(first);
            }
        });
    }

    fn close_panel<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.panel = None;
        ui.set_visible(self.panel_stack, false);
        self.focus_current(ui);
    }

    fn open_finder<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.show_panel(ui, Panel::Finder, m::find_file(), "");
        if self.file_index.is_none() {
            self.requests.push(Request::FindFiles);
        }
        self.panel_changed(ui);
    }

    fn open_search<B: Backend>(&mut self, ui: &mut Ui<B>, text: &str) {
        self.show_panel(ui, Panel::Search, m::find_in_project(), text);
    }

    fn panel_changed<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if self.panel != Some(Panel::Finder) {
            return;
        }
        let query = ui.get(self.panel_field).map_or(String::new(), |field| field.text());
        let paths = self.file_index.as_deref().unwrap_or(&[]);
        let found = project::best_matches(&query, paths, MOST_FOUND);
        let rows: Vec<ListRow> = found.iter().map(|path| ListRow::item(*path, clean::identifier(path).into_owned())).collect();
        self.panel_rows = found.iter().map(|path| (String::from(*path), 0, 0)).collect();
        self.panel_selected = 0;
        let first = self.panel_rows.first().map(|(path, _, _)| path.clone());
        ui.update(self.panel_list, |list, cx| {
            list.set_rows(cx, rows);
            if let Some(first) = &first {
                list.select_key(first);
            }
        });
    }

    fn panel_move<B: Backend>(&mut self, ui: &mut Ui<B>, down: bool) {
        if self.panel_rows.is_empty() {
            return;
        }
        let last = self.panel_rows.len() - 1;
        self.panel_selected = if down { (self.panel_selected + 1).min(last) } else { self.panel_selected.saturating_sub(1) };
        let key = self.panel_key(self.panel_selected);
        ui.update(self.panel_list, |list, cx| {
            list.select_key(&key);
            list.ensure_visible(cx, &key);
        });
    }

    fn panel_key(&self, row: usize) -> String {
        let (path, line, col) = &self.panel_rows[row];
        match self.panel {
            Some(Panel::Search) => format!("{path}:{line}:{col}"),
            _ => path.clone(),
        }
    }

    fn panel_submit<B: Backend>(&mut self, ui: &mut Ui<B>) {
        match self.panel {
            Some(Panel::Finder) => {
                let row = self.panel_selected;
                self.panel_open_row(ui, row);
            }
            Some(Panel::Git | Panel::Problems | Panel::Output) => {
                let row = self.panel_selected;
                self.panel_open_row(ui, row);
            }
            Some(Panel::Search) => {
                let query = ui.get(self.panel_field).map_or(String::new(), |field| field.text());
                if query.trim().is_empty() {
                    return;
                }
                self.panel_rows.clear();
                self.hits.clear();
                self.hit_at = 0;
                self.panel_selected = 0;
                ui.update(self.panel_list, |list, cx| list.set_rows(cx, Vec::new()));
                self.requests.push(Request::SearchFiles(query));
            }
            None => {}
        }
    }

    fn panel_open_row<B: Backend>(&mut self, ui: &mut Ui<B>, row: usize) {
        let Some((path, line, col)) = self.panel_rows.get(row).cloned() else { return };
        self.hit_at = row;
        self.vim.open_at(&path, line, col);
        if self.panel == Some(Panel::Finder) {
            self.close_panel(ui);
        } else {
            self.after_vim(ui);
            self.focus_current(ui);
        }
    }

    // Programs on the Linux side.

    fn helper_start(&mut self, terminal: Option<(u16, u16)>, argv: Vec<String>, job: Job) -> u32 {
        let process = self.next_process;
        self.next_process += 1;
        let directory = self.vim.options.rundir.clone();
        self.jobs.push((process, job));
        self.requests.push(Request::Helper(Ask::Start { process, terminal, directory, argv }));
        process
    }

    /// Runs a shell command in the terminal under the code.
    fn run_in_terminal<B: Backend>(&mut self, ui: &mut Ui<B>, command: &str) {
        if let Some(process) = self.build_process.take() {
            self.requests.push(Request::Helper(Ask::Signal { process, signal: 15 }));
        }
        self.hits.clear();
        self.hit_at = 0;
        self.panel = Some(Panel::Output);
        ui.update(self.panel_stack, |stack, _| stack.show(1));
        ui.set_visible(self.panel_stack, true);
        ui.frame().ok();
        // Clears what the last one left, and says what this is.
        let heading = format!("\x1b[2J\x1b[H\x1b[1m{}\x1b[0m\r\n", clean::display(command));
        ui.update_in_place(self.terminal, |view, cx| {
            view.feed(heading.as_bytes());
            view.show_changes(cx);
        });
        let (cols, rows) = ui.get(self.terminal).and_then(|view| view.grid()).unwrap_or((80, 24));
        let argv = vec![String::from("/bin/sh"), String::from("-c"), String::from(command)];
        let process = self.helper_start(Some((cols as u16, rows as u16)), argv, Job::Build { text: String::new() });
        self.build_process = Some(process);
    }

    fn terminal_changed<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let Some((input, size)) = ui.update_in_place(self.terminal, |view, _| (view.take_output(), view.take_resized())) else { return };
        let Some(process) = self.build_process else { return };
        if !input.is_empty() {
            self.requests.push(Request::Helper(Ask::Input { process, bytes: input }));
        }
        if let Some((cols, rows)) = size {
            self.requests.push(Request::Helper(Ask::Resize { process, cols: cols as u16, rows: rows as u16 }));
        }
    }

    /// There's no helper to run anything with, as the launcher gave this program none.
    pub fn helper_missing<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.jobs.clear();
        self.build_process = None;
        self.language_gone = true;
        self.language = None;
        // A terminal with nothing to come in it is no use.
        if self.panel == Some(Panel::Output) {
            self.close_panel(ui);
        }
        self.vim.note = Some(m::no_helper());
        self.vim.note_is_error = true;
        self.update_status(ui);
    }

    /// The helper said something.
    pub fn helper_told<B: Backend>(&mut self, ui: &mut Ui<B>, tell: Tell) {
        match tell {
            Tell::Output { process, error, bytes } => {
                if self.language.as_ref().is_some_and(|(language, _)| *language == process) {
                    // Its standard error is a log, and among its messages it would lose them.
                    if !error {
                        self.language_heard(ui, process, &bytes);
                    }
                } else if let Some((_, job)) = self.jobs.iter_mut().find(|(number, _)| *number == process) {
                    match job {
                        Job::Build { text } => {
                            // Enough to find where errors are, whatever else a build goes on to say.
                            if text.len() < 4 << 20 {
                                text.push_str(&String::from_utf8_lossy(&bytes));
                            }
                            ui.update_in_place(self.terminal, |view, cx| {
                                view.feed(&bytes);
                                view.show_changes(cx);
                            });
                        }
                        Job::Git { text } => {
                            if !error {
                                text.push_str(&String::from_utf8_lossy(&bytes));
                            }
                        }
                        Job::Language => {}
                    }
                }
            }
            Tell::Exit { process, code } => self.job_ended(ui, process, Some(code)),
            Tell::Failed { process, errno: _ } => self.job_ended(ui, process, None),
        }
        self.after_vim(ui);
    }

    fn job_ended<B: Backend>(&mut self, ui: &mut Ui<B>, process: u32, code: Option<i32>) {
        if self.language.as_ref().is_some_and(|(language, _)| *language == process) {
            self.language = None;
            self.language_gone = true;
            // What it last said may no longer be so.
            self.problems.clear();
            self.mark_problems();
            self.vim.note = Some(if code.is_none() { m::language_missing() } else { m::language_stopped() });
            self.vim.note_is_error = true;
        }
        let Some(at) = self.jobs.iter().position(|(number, _)| *number == process) else { return };
        let (_, job) = self.jobs.remove(at);
        match job {
            Job::Build { text } => {
                if self.build_process == Some(process) {
                    self.build_process = None;
                }
                let mut places = project::places_in_output(&text);
                for hit in &mut places {
                    hit.path = self.path_in_project(&hit.path);
                }
                self.hits = places;
                self.hit_at = usize::MAX;
                let note = match code {
                    Some(0) => m::build_ok(),
                    // What a shell says when there's no such program, and it's said that already.
                    Some(127) => m::not_installed(),
                    Some(code) => m::build_failed(format!("{code}")),
                    None => m::cant_run(),
                };
                // Without the marks that keep what's interpolated in its own direction, which a terminal gives a cell each.
                let line = ui.intl().format(&note).replace(['\u{2068}', '\u{2069}'], "");
                let bytes = format!("\r\n{line}\r\n");
                ui.update_in_place(self.terminal, |view, cx| {
                    view.feed(bytes.as_bytes());
                    view.show_changes(cx);
                });
                self.vim.note = Some(note);
                self.vim.note_is_error = code != Some(0);
            }
            Job::Git { text } => match code {
                Some(0) => self.show_git_status(ui, &text),
                None => {
                    self.vim.note = Some(m::git_missing());
                    self.vim.note_is_error = true;
                }
                _ => {
                    self.vim.note = Some(m::git_failed());
                    self.vim.note_is_error = true;
                }
            },
            Job::Language => {}
        }
    }

    /// A path a Linux program gave, as this program's own directory knows it: programs run in `rundir`, which can be further down.
    fn path_in_project(&self, path: &str) -> String {
        let root = self.vim.options.rootdir.trim_end_matches('/');
        let run = self.vim.options.rundir.trim_end_matches('/');
        if let Some(inside) = path.strip_prefix('/') {
            return inside.strip_prefix(root.trim_start_matches('/')).map_or_else(|| String::from(path), |rest| String::from(rest.trim_start_matches('/')));
        }
        let joined = match run.strip_prefix(root) {
            Some(below) if below.starts_with('/') => format!("{}/{path}", below.trim_start_matches('/')),
            _ => String::from(path),
        };
        // Git can name what's above where it runs.
        let mut parts: Vec<&str> = Vec::new();
        for part in joined.split('/') {
            match part {
                ".." if !parts.is_empty() => {
                    parts.pop();
                }
                "." | "" => {}
                _ => parts.push(part),
            }
        }
        parts.join("/")
    }

    fn git_status(&mut self) {
        // Not --porcelain, whose paths start at the repository, which can be above where this runs.
        let argv = ["git", "status", "--short"].map(String::from).to_vec();
        self.helper_start(None, argv, Job::Git { text: String::new() });
    }

    fn show_git_status<B: Backend>(&mut self, ui: &mut Ui<B>, porcelain: &str) {
        self.show_panel(ui, Panel::Git, m::git_status(), "");
        let mut rows = Vec::new();
        self.panel_rows.clear();
        for line in porcelain.lines() {
            let Some((state, path)) = line.split_at_checked(3) else { continue };
            // What's been renamed goes by its new name.
            let path = path.rsplit(" -> ").next().unwrap_or(path).trim_matches('"');
            rows.push(ListRow::item(String::from(path), format!("{} {}", state.trim(), clean::identifier(path))));
            let place = self.path_in_project(path);
            self.panel_rows.push((place, 0, 0));
        }
        self.fill_panel(ui, rows);
        if self.panel_rows.is_empty() {
            self.vim.note = Some(m::git_clean());
            self.vim.note_is_error = false;
        }
    }

    // The language server.

    /// Tells the language server what's in the Rust file that's showing, if that's changed since it last heard.
    fn tell_language(&mut self, saving: bool) {
        let buffer = self.vim.buffer();
        if self.language_gone || buffer.language != lex::Language::Rust || !self.vim.options.lsp {
            return;
        }
        let Some(path) = buffer.path.clone() else { return };
        let version = buffer.generation;
        let told = self.told_language.iter().position(|(file, _)| *file == path);
        if told.is_some_and(|at| self.told_language[at].1 == version) {
            return;
        }
        // The whole file goes each time, so one this long hears only when it's saved.
        if told.is_some() && !saving && buffer.rope().len_bytes() > TOLD_EACH_KEY {
            return;
        }
        let root = self.vim.options.rootdir.clone();
        if self.language.is_none() {
            let process = self.helper_start(None, vec![String::from("rust-analyzer")], Job::Language);
            let mut client = lsp::Client::new();
            let bytes = client.initialize(&self.vim.options.rundir);
            self.requests.push(Request::Helper(Ask::Input { process, bytes }));
            self.language = Some((process, client));
        }
        let text = self.vim.buffer().text();
        let uri = format!("file://{root}/{path}");
        if let Some((process, client)) = &mut self.language {
            let bytes = client.document(&uri, version, &text, told.is_none());
            let process = *process;
            if !bytes.is_empty() {
                self.requests.push(Request::Helper(Ask::Input { process, bytes }));
            }
        }
        match told {
            Some(at) => self.told_language[at].1 = version,
            None => self.told_language.push((path, version)),
        }
    }

    fn tell_language_saved(&mut self, path: &str) {
        self.tell_language(true);
        let uri = format!("file://{}/{path}", self.vim.options.rootdir);
        if self.told_language.iter().any(|(file, _)| file == path)
            && let Some((process, client)) = &mut self.language
        {
            let bytes = client.saved(&uri);
            let process = *process;
            if !bytes.is_empty() {
                self.requests.push(Request::Helper(Ask::Input { process, bytes }));
            }
        }
    }

    fn language_heard<B: Backend>(&mut self, ui: &mut Ui<B>, process: u32, bytes: &[u8]) {
        let Some((_, client)) = &mut self.language else { return };
        let (heard, reply) = client.feed(bytes);
        if !reply.is_empty() {
            self.requests.push(Request::Helper(Ask::Input { process, bytes: reply }));
        }
        let root = format!("file://{}/", self.vim.options.rootdir);
        let mut changed = false;
        for each in heard {
            if let lsp::Heard::Diagnostics { uri, diagnostics } = each
                && let Some(path) = uri.strip_prefix(&root)
            {
                self.problems.retain(|(file, _)| file != path);
                if !diagnostics.is_empty() {
                    self.problems.push((String::from(path), diagnostics));
                }
                changed = true;
            }
        }
        if changed {
            self.mark_problems();
            if self.panel == Some(Panel::Problems) {
                self.refresh_problems(ui);
            }
        }
    }

    /// Hands each open buffer the lines its gutter marks.
    fn mark_problems(&mut self) {
        let problems = &self.problems;
        self.vim.set_diagnostics(&mut |path| {
            problems.iter().find(|(file, _)| file == path).map_or(Vec::new(), |(_, list)| {
                list.iter().map(|problem| (problem.line, problem.severity)).collect()
            })
        });
    }

    /// The list, if there's a language server to fill it.
    fn ask_problems<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if self.language.is_some() {
            self.show_problems(ui);
        } else {
            self.vim.note = Some(if self.language_gone { m::language_missing() } else { m::language_off() });
            self.vim.note_is_error = true;
        }
    }

    fn show_problems<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.show_panel(ui, Panel::Problems, m::problems(), "");
        self.refresh_problems(ui);
    }

    fn refresh_problems<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let mut rows = Vec::new();
        self.panel_rows.clear();
        self.panel_selected = 0;
        for (path, list) in &self.problems {
            for problem in list {
                let first = problem.message.lines().next().unwrap_or("");
                rows.push(ListRow::item(format!("{path}:{}:{}", problem.line, problem.col), format!("{}:{}: {}", clean::identifier(path), problem.line + 1, clean::block(first))));
                self.panel_rows.push((path.clone(), problem.line, problem.col));
            }
        }
        self.fill_panel(ui, rows);
    }

    /// What the status row has said since the last time this was asked, for a log. A test with no way to read the screen reads this.
    pub fn take_log(&mut self) -> Vec<String> {
        core::mem::take(&mut self.to_log)
    }

    /// Where the directory it was given is on the Linux side.
    pub fn set_files_path(&mut self, path: &str) {
        self.vim.options.rootdir = String::from(path);
        self.vim.options.rundir = String::from(path);
    }

    /// The driver found every file.
    pub fn files_found<B: Backend>(&mut self, ui: &mut Ui<B>, paths: Vec<String>) {
        self.file_index = Some(paths);
        self.panel_changed(ui);
    }

    /// The driver found some of what's being searched for.
    pub fn hits_found<B: Backend>(&mut self, ui: &mut Ui<B>, hits: Vec<Hit>) {
        if self.panel != Some(Panel::Search) || self.hits.len() >= MOST_HITS {
            return;
        }
        let room = MOST_HITS - self.hits.len();
        let selecting = self.hits.is_empty();
        self.hits.extend(hits.into_iter().take(room));
        self.panel_rows = self.hits.iter().map(|hit| (hit.path.clone(), hit.line, hit.col)).collect();
        let rows: Vec<ListRow> = self
            .hits
            .iter()
            .map(|hit| {
                let key = format!("{}:{}:{}", hit.path, hit.line, hit.col);
                let title = format!("{}:{}: {}", clean::identifier(&hit.path), hit.line + 1, clean::block(hit.text.trim_start()));
                ListRow::item(key, title)
            })
            .collect();
        let first = selecting.then(|| self.panel_key(0));
        ui.update(self.panel_list, |list, cx| {
            list.set_rows(cx, rows);
            if let Some(first) = &first {
                list.select_key(first);
            }
        });
    }

    /// A search is over.
    pub fn search_done<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let count = self.hits.len() as i64;
        self.vim.note = Some(m::match_count(count));
        self.vim.note_is_error = false;
        self.update_status(ui);
    }

    /// `:cn` and `:cp`: the next or last search hit.
    fn step_hit<B: Backend>(&mut self, ui: &mut Ui<B>, forward: bool) {
        if self.hits.is_empty() {
            self.vim.note = Some(m::no_hits());
            self.vim.note_is_error = true;
            return;
        }
        // After a build there's no place yet, and the first step goes to its first one.
        let last = self.hits.len() - 1;
        self.hit_at = if forward { self.hit_at.wrapping_add(1).min(last) } else { self.hit_at.saturating_sub(1).min(last) };
        let hit = &self.hits[self.hit_at];
        let (path, line, col) = (hit.path.clone(), hit.line, hit.col);
        self.vim.open_at(&path, line, col);
        // A build's places aren't in the list: the panel is showing its terminal.
        if self.hit_at < self.panel_rows.len() {
            self.panel_selected = self.hit_at;
            let key = self.panel_key(self.hit_at);
            ui.update(self.panel_list, |list, cx| {
                list.select_key(&key);
                list.ensure_visible(cx, &key);
            });
        }
    }

    // The file pane.

    fn toggle_tree<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.tree_open = !self.tree_open;
        ui.set_visible(self.tree_box, self.tree_open);
        if self.tree_open {
            if !self.tree_listings.iter().any(|(folder, _)| folder.is_empty()) {
                self.requests.push(Request::ListTree(String::new()));
            }
            self.show_tree(ui);
        } else {
            self.focus_current(ui);
        }
    }

    fn tree_entries(&self, folder: &str) -> &[FileEntry] {
        self.tree_listings.iter().find(|(place, _)| place == folder).map_or(&[], |(_, entries)| entries)
    }

    /// The rows for a folder and what's open in it, folders first.
    fn tree_rows(&self, ui_compare: &dyn Fn(&str, &str) -> core::cmp::Ordering, folder: &str, depth: u8, rows: &mut Vec<ListRow>) {
        let mut entries: Vec<&FileEntry> = self.tree_entries(folder).iter().filter(|entry| entry.name != ".git").collect();
        entries.sort_by(|a, b| (!a.is_directory).cmp(&!b.is_directory).then_with(|| ui_compare(&a.name, &b.name)).then_with(|| a.name.cmp(&b.name)));
        for entry in entries {
            let path = if folder.is_empty() { entry.name.clone() } else { format!("{folder}/{}", entry.name) };
            let title = clean::identifier(&entry.name).into_owned();
            if entry.is_directory {
                let open = self.tree_folders.contains(&path);
                rows.push(ListRow::disclosure(path.clone(), title, open).depth(depth));
                if open {
                    self.tree_rows(ui_compare, &path, depth + 1, rows);
                }
            } else {
                rows.push(ListRow::item(path, title).depth(depth));
            }
        }
    }

    fn show_tree<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let mut rows = Vec::new();
        let intl = ui.intl();
        self.tree_rows(&|a, b| intl.compare(a, b), "", 0, &mut rows);
        ui.update(self.tree_list, |list, cx| list.set_rows(cx, rows));
    }

    fn tree_toggled<B: Backend>(&mut self, ui: &mut Ui<B>, row: usize) {
        let Some(path) = ui.get(self.tree_list).and_then(|list| list.key_of(row)).map(String::from) else { return };
        match self.tree_folders.iter().position(|place| *place == path) {
            Some(at) => {
                self.tree_folders.remove(at);
            }
            None => {
                if !self.tree_listings.iter().any(|(place, _)| *place == path) {
                    self.requests.push(Request::ListTree(path.clone()));
                }
                self.tree_folders.push(path);
            }
        }
        self.show_tree(ui);
    }

    fn tree_activated<B: Backend>(&mut self, ui: &mut Ui<B>, row: usize) {
        let Some(path) = ui.get(self.tree_list).and_then(|list| list.key_of(row)).map(String::from) else { return };
        if self.tree_folders.contains(&path) || self.tree_listings.iter().any(|(place, _)| *place == path) {
            self.tree_toggled(ui, row);
            return;
        }
        let is_file = self.tree_rows_is_file(&path);
        if is_file {
            self.vim.open_in_tab(&path);
            self.after_vim(ui);
            self.focus_current(ui);
        } else {
            self.tree_toggled(ui, row);
        }
    }

    fn tree_rows_is_file(&self, path: &str) -> bool {
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        self.tree_entries(folder).iter().any(|entry| entry.name == name && !entry.is_directory)
    }

    /// The driver listed a folder for the file pane.
    pub fn tree_listed<B: Backend>(&mut self, ui: &mut Ui<B>, folder: &str, entries: Vec<FileEntry>) {
        self.tree_listings.retain(|(place, _)| place != folder);
        self.tree_listings.push((String::from(folder), entries));
        self.show_tree(ui);
    }

    /// The configuration file's text, read when the program starts.
    pub fn apply_config<B: Backend>(&mut self, ui: &mut Ui<B>, text: &str) {
        let (words, bad) = project::parse_config(text);
        let mut wrong = bad.first().map(|line| *line + 1);
        for word in words {
            if !self.vim.set_option(&word) && wrong.is_none() {
                wrong = Some(0);
            }
        }
        if let Some(line) = wrong {
            self.vim.note = Some(m::bad_config(format!("{line}")));
            self.vim.note_is_error = true;
        }
        let on = self.vim.options.number;
        ui.update(self.bar, |bar, cx| bar.set_checked(cx, LINE_NUMBERS, on));
        self.after_vim(ui);
    }

    // Dialogs.

    fn open_dialog(&mut self) {
        if self.dialog.is_none() && self.wanted_dialog.is_none() {
            self.wanted_dialog = Some(Purpose::Open);
            self.requests.push(Request::ShowFileWindow);
        }
    }

    fn save_as(&mut self) {
        if self.dialog.is_none() && self.wanted_dialog.is_none() {
            let buffer = self.vim.buffer_id();
            self.wanted_dialog = Some(Purpose::SaveAs { buffer, after: After::Nothing });
            self.requests.push(Request::ShowFileWindow);
        }
    }

    /// Opens the window a file dialog needs, as a child of this one.
    pub fn open_file_window<B: Backend>(&mut self, ui: &mut Ui<B>) -> Option<Ui<B>> {
        let purpose = self.wanted_dialog.take()?;
        let title = match purpose {
            Purpose::Open => m::open(),
            Purpose::SaveAs { .. } => m::save_as(),
        };
        let mut window = match ui.open_child(520, 400, &title, Relation::Modal) {
            Ok(window) => window,
            Err(_) => {
                self.vim.note = Some(m::no_room());
                return None;
            }
        };
        let dialog = match purpose {
            Purpose::Open => FileDialog::open(&mut window),
            Purpose::SaveAs { buffer, .. } => {
                let found = self.vim.buffer_at(buffer);
                let path = found.and_then(|buffer| buffer.path.clone());
                let name = path.as_deref().map(|path| path.rsplit('/').next().unwrap_or(path)).unwrap_or("");
                FileDialog::save(&mut window, name, path.as_deref())
            }
        };
        self.dialog = Some((dialog, purpose));
        self.requests.push(Request::List(String::new()));
        Some(window)
    }

    /// The dialog's window has an event.
    pub fn dialog_event<B: Backend>(&mut self, window: &mut Ui<B>, event: Event) {
        let Some((dialog, purpose)) = &mut self.dialog else { return };
        let purpose = *purpose;
        match dialog.handle(window, &event) {
            Some(FileChoice::List(folder)) => self.requests.push(Request::List(folder)),
            Some(FileChoice::Chosen(path)) => {
                self.dialog = None;
                self.requests.push(Request::CloseFileWindow);
                match purpose {
                    Purpose::Open => self.vim.open_in_tab(&path),
                    Purpose::SaveAs { buffer, after } => self.vim.write_to(buffer, &path, after),
                }
            }
            Some(FileChoice::Cancel) => {
                self.dialog = None;
                self.requests.push(Request::CloseFileWindow);
            }
            None => {}
        }
    }

    /// The driver listed a directory for the dialog.
    pub fn dialog_listed<B: Backend>(&mut self, window: &mut Ui<B>, folder: &str, entries: Vec<FileEntry>) {
        if let Some((dialog, _)) = &mut self.dialog {
            dialog.show(window, folder, entries);
        }
    }

    // Files.

    /// The driver read a file.
    pub fn read_done<B: Backend>(&mut self, ui: &mut Ui<B>, buffer: usize, path: &str, result: Result<Vec<u8>, Failure>) {
        match result.and_then(|bytes| Buffer::from_bytes(&bytes).map_err(|_| Failure::NotText)) {
            Ok(read) => self.vim.file_arrived(buffer, read),
            Err(failure) => {
                let why = Self::why(&failure, ui);
                self.vim.note = Some(m::cant_open(String::from(path), why));
                self.vim.note_is_error = true;
                self.vim.forget_buffer_path(buffer);
            }
        }
        self.after_vim(ui);
    }

    /// A file's text, already read and made into a buffer.
    pub fn read_done_buffer<B: Backend>(&mut self, ui: &mut Ui<B>, buffer: usize, read: Buffer) {
        self.vim.file_arrived(buffer, read);
        self.after_vim(ui);
    }

    /// The driver wrote a file.
    pub fn write_done<B: Backend>(&mut self, ui: &mut Ui<B>, buffer: usize, path: &str, result: Result<(), Failure>, after: After) {
        match result {
            Ok(()) => {
                self.vim.note = Some(m::saved(String::from(path)));
                self.vim.note_is_error = false;
                self.vim.file_written(buffer, path, after);
                self.tell_language_saved(path);
            }
            Err(failure) => {
                let why = Self::why(&failure, ui);
                self.vim.note = Some(m::cant_save(String::from(path), why));
                self.vim.note_is_error = true;
            }
        }
        self.after_vim(ui);
    }

    fn why<B: Backend>(failure: &Failure, ui: &Ui<B>) -> String {
        match failure {
            Failure::NotText => ui.intl().format(&m::not_text()),
            Failure::TooLarge => ui.intl().format(&m::too_large()),
            Failure::Other(why) => why.clone(),
        }
    }

    /// A file to open from the start.
    pub fn open_at_start<B: Backend>(&mut self, ui: &mut Ui<B>, path: &str) {
        self.vim.open_here(path);
        self.after_vim(ui);
    }

    // After anything the editor did.

    fn after_vim<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let mut layout = false;
        for effect in core::mem::take(&mut self.vim.effects) {
            match effect {
                Effect::Read { buffer, path } => self.requests.push(Request::Read { buffer, path }),
                Effect::Write { buffer, path, then_close, force: _ } => {
                    if let Some(found) = self.vim.buffer_at(buffer) {
                        self.requests.push(Request::Write { buffer, path, text: found.snapshot(), after: then_close });
                    }
                }
                Effect::AskPath { buffer, then_close } => {
                    if self.dialog.is_none() && self.wanted_dialog.is_none() {
                        self.wanted_dialog = Some(Purpose::SaveAs { buffer, after: then_close });
                        self.requests.push(Request::ShowFileWindow);
                    }
                }
                Effect::Copy(text) => {
                    if let Some(pane) = self.current_pane() {
                        ui.update_in_place(pane, |_, cx| cx.set_clipboard(&text));
                    }
                }
                Effect::Paste => {
                    if let Some(pane) = self.current_pane() {
                        self.paste_for_editor = true;
                        if let Some(Some(text)) = ui.update_in_place(pane, |_, cx| cx.request_paste()) {
                            self.paste_for_editor = false;
                            self.vim.clipboard_arrived(&text);
                        }
                    }
                }
                Effect::Layout => layout = true,
                Effect::Quit => self.closed = true,
                Effect::FindFile => self.open_finder(ui),
                Effect::Grep(pattern) => {
                    self.open_search(ui, &pattern);
                    if !pattern.is_empty() {
                        self.panel_submit(ui);
                    }
                }
                Effect::StepHit { forward } => self.step_hit(ui, forward),
                Effect::ToggleTree => self.toggle_tree(ui),
                Effect::Run(command) => self.run_in_terminal(ui, &command),
                Effect::GitStatus => self.git_status(),
                Effect::Problems => self.ask_problems(ui),
                Effect::ClosePanel => self.close_panel(ui),
            }
        }
        if self.closed {
            return;
        }
        if layout {
            self.reconcile_layout(ui);
        } else {
            self.update_tab_bar(ui);
        }
        self.tell_language(false);
        // The panes that show.
        let current = self.vim.tabs[self.vim.tab].id;
        let showing: Vec<Id<CodeEditor>> = self
            .pages
            .iter()
            .find(|page| page.tab == current)
            .map_or(Vec::new(), |page| page.panes.iter().map(|(_, pane)| *pane).collect());
        let vim = &mut self.vim;
        for pane in showing {
            ui.update_in_place(pane, |pane, cx| {
                if let Some(rows) = pane.take_resized() {
                    vim.set_rows(pane.window, rows);
                    vim.set_cols(pane.window, pane.cols());
                }
                pane.sync(cx, vim);
            });
        }
        // The keyboard goes with the current pane, however it got to be current.
        let window = self.vim.window_id();
        if self.keys_go_to != Some(window) {
            self.keys_go_to = Some(window);
            if !self.field_open && self.panel.is_none() {
                self.focus_current(ui);
            }
        }
        if self.vim.mode == Mode::CmdLine {
            if !self.field_open {
                self.open_field(ui);
            }
        } else if self.field_open {
            self.field_open = false;
            ui.update(self.foot, |foot, _| foot.show(0));
            self.focus_current(ui);
        }
        self.update_status(ui);
    }

    fn update_status<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let mode = self.vim.mode;
        if self.shown_mode != Some(mode) {
            self.shown_mode = Some(mode);
            let text = match mode {
                Mode::Normal => m::mode_normal(),
                Mode::Insert => m::mode_insert(),
                Mode::Replace => m::mode_replace(),
                Mode::Visual(VisualKind::Char) => m::mode_visual(),
                Mode::Visual(VisualKind::Line) => m::mode_visual_line(),
                Mode::Visual(VisualKind::Block) => m::mode_visual_block(),
                Mode::CmdLine => m::mode_command(),
            };
            ui.update(self.mode, |label, _| label.set_message(text));
        }
        if let Some(note) = &self.vim.note {
            let said = ui.intl().format(note).replace(['\u{2068}', '\u{2069}'], "");
            if self.logged.as_deref() != Some(said.as_str()) {
                self.logged = Some(said.clone());
                self.to_log.push(said);
            }
        } else {
            self.logged = None;
        }
        let message = match &self.vim.note {
            Some(note) => ui.intl().format(note),
            None => {
                let pending = self.vim.pending_keys();
                let problem = self.problem_here();
                if !pending.is_empty() {
                    pending
                } else if let Some(problem) = problem {
                    problem
                } else if let Some(register) = self.vim.recording() {
                    ui.intl().format(&m::recording(String::from(register)))
                } else {
                    self.vim.buffer().path.clone().unwrap_or_default()
                }
            }
        };
        if message != self.shown_message {
            self.shown_message = message.clone();
            ui.update(self.message, |label, _| label.set_plain(clean::block(&message).into_owned()));
        }
        let (line, column) = (self.vim.cursor().line + 1, self.vim.screen_column());
        ui.update_in_place(self.ruler, |ruler, cx| ruler.set(cx, line, column));
        let title = self.title(ui.intl());
        let title = ui.intl().format(&title);
        if title != self.shown_title {
            self.shown_title = title.clone();
            let _ = ui.set_title(&title);
        }
    }

    /// What the language server says about the cursor's line, if anything.
    fn problem_here(&self) -> Option<String> {
        let path = self.vim.buffer().path.as_deref()?;
        let line = self.vim.cursor().line;
        let list = &self.problems.iter().find(|(file, _)| file == path)?.1;
        let problem = list.iter().find(|problem| problem.line == line)?;
        Some(String::from(problem.message.lines().next().unwrap_or("")))
    }

    /// The text of the current buffer, for tests.
    pub fn text(&self) -> String {
        self.vim.buffer().text()
    }
}
