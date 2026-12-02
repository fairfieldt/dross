//! Scrawl: a word processor whose files are Markdown. The file's text is the document. The page and
//! the Markdown pane are two views of it, and the program reads and writes files for it.
#![no_std]

extern crate alloc;

pub mod doc;
mod icons;
pub mod model;
pub mod shell;
pub mod spell;
mod tools;

use alloc::{
    collections::{BTreeMap, BTreeSet},
    format,
    rc::Rc,
    string::{String, ToString},
    vec,
    vec::Vec,
};
use core::ops::Range;
use doc::{Alignment, Attr, Block, Kind, Length, Marker, Page, Style};
use model::{Level, Model, Selection};
use oscar_text::{Align as TextAlign, Span, Truncate, clean};
use oscar_ui::{
    Alert, Answer, Backend, Event, FileDialog, Id, Key, Mods, Msg, OpenDialog, Ui,
    widgets::{
        Align, Button, Column, Frame, Icon, Label, MenuBar, MenuEntry, MenuItem, Picture, Place, RichBlock,
        RichColors, RichContent, RichEdit, RichEditor, Row, Ruler, Scroll, Select, Separator, Sheet,
        Split, Stack, TextArea, ToolButton, open_context_menu, primary_shift_shortcut, primary_shortcut,
    },
};
use spell::Dictionary;
pub use tools::ToolKind;
use tools::ToolWindow;

include!(concat!(env!("OUT_DIR"), "/messages.rs"));

pub const WIDTH: u32 = 800;
pub const HEIGHT: u32 = 600;
/// The smallest size the user can make the window: a page across.
pub const MIN_WIDTH: u32 = 760;
pub const MIN_HEIGHT: u32 = 320;
/// Largest file it opens, in bytes.
pub const MAX_FILE: usize = 512 * 1024;
/// How long after the last change it autosaves, in nanoseconds.
pub const AUTOSAVE_AFTER: u64 = 5_000_000_000;
/// The file of the user's own words, in the directory it's given.
pub const WORDS_FILE: &str = ".scrawl-words";
/// How large a picture is kept in memory.
const MAX_PICTURE: u32 = 1600;

/// Logical pixels to an inch. A page fits an 800-pixel window with its scrollbar, and twelve-point
/// text comes out at fourteen pixels.
const PER_INCH: u32 = 84;
/// Fonts for documents, by what they're for, most wanted first.
const SERIF: &str = "TeX Gyre Termes";
const SANS: &str = "TeX Gyre Heros";
const MONO: &str = "IBM Plex Mono";
const FONTS: &[&str] = &[SERIF, SANS, MONO, "Noto Sans", "Noto Sans Mono"];
const SIZES: &[u32] = &[8, 9, 10, 11, 12, 14, 16, 18, 20, 24, 28, 36, 48];
const DEFAULT_SIZE: u32 = 12;
const DIM: u32 = 0x8b918f;
const LINK: u32 = 0x1a4fa0;
const CODE_GROUND: u32 = 0xdedfd8;
const CURRENT_LINE: u32 = 0x2c3436;
const PANE_HEIGHT: u32 = 200;
const PANE_TEXT: u32 = 13;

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
const SHOW_MARKDOWN: u32 = 12;
const PICTURE: u32 = 13;
const FOOTNOTE: u32 = 14;
const RULE: u32 = 15;
const BOLD: u32 = 16;
const ITALIC: u32 = 17;
const UNDERLINE: u32 = 18;
const STRIKE: u32 = 19;
const BULLETS: u32 = 20;
const NUMBERS: u32 = 21;
const ALIGN_LEFT: u32 = 22;
const ALIGN_CENTER: u32 = 23;
const ALIGN_RIGHT: u32 = 24;
const DEFAULT_FONT: u32 = 25;
const NEXT_MISSPELLING: u32 = 26;
const ADD_WORD: u32 = 27;
const IGNORE_WORD: u32 = 28;
const WORD_COUNT: u32 = 29;
const SPELLING: u32 = 30;
/// A style's, a font's and a size's command in the Format menu are these plus which it is.
const STYLE_FIRST: u32 = 40;
const FONT_FIRST: u32 = 50;
const SIZE_FIRST: u32 = 70;
/// A suggested spelling's command is this plus which it is.
const SUGGESTION: u32 = 100;

/// What the window asks of its driver.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Open(String),
    /// Closes any tool's window, and opens this one with `open_tool`.
    OpenTool(ToolKind),
    /// Lists this directory, "" being the top, and answers with `files_listed`.
    ListFiles(String),
    /// Writes the file, after writing what it replaces to the backup.
    Save {
        path: String,
        text: String,
        backup: Option<(String, String)>,
    },
    /// Writes the autosave file, never the document.
    Autosave {
        path: String,
        text: String,
    },
    /// Removes the autosave file: the document is safe.
    DropAutosave(String),
    /// Reads a picture, for [`Scrawl::picture_read`].
    ReadPicture(String),
    /// Copies a picture beside the document and adds it, through [`Scrawl::picture_copied`].
    CopyPicture {
        from: String,
        to: String,
    },
    SaveWords(String),
}

/// Why a file operation failed: the system's words, or one of these.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    NotText,
    TooLarge,
    Other(String),
}

/// Where unsaved changes to a document are kept.
pub fn autosave_path(document: Option<&str>) -> String {
    sibling(document.unwrap_or("untitled"), "autosave")
}
/// Where the last saved version of a document is kept.
pub fn backup_path(document: &str) -> String {
    sibling(document, "bak")
}
fn sibling(path: &str, suffix: &str) -> String {
    match path.rsplit_once('/') {
        Some((above, name)) => format!("{above}/.{name}.{suffix}"),
        None => format!(".{path}.{suffix}"),
    }
}
/// A path relative to the document's directory, as the document's pictures are.
fn beside(document: Option<&str>, relative: &str) -> String {
    match document.and_then(|d| d.rsplit_once('/')) {
        Some((above, _)) if !relative.starts_with('/') => format!("{above}/{relative}"),
        _ => String::from(relative),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum After {
    New,
    Prompt,
    OpenChosen,
    Quit,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Prompt {
    Open,
    Save,
    Picture,
}

const STATUS_PAGE: usize = 0;
const PROMPT_PAGE: usize = 1;

/// What an open alert is asking about.
enum Question {
    /// Losing unsaved changes, for this.
    Discard(After),
    /// Taking this text, autosaved last time, into the document.
    Restore(String),
}

/// The toolbar's buttons and what each does.
struct Tool {
    id: Id<ToolButton>,
    command: u32,
}

/// What's already worked out about a paragraph's words.
#[derive(Clone)]
struct Words {
    count: usize,
    wrong: Vec<Range<usize>>,
}

enum PictureState {
    Waiting,
    Ready(Rc<Picture>),
    Unreadable,
}

fn px(mils: u32) -> u32 {
    mils * PER_INCH / 1000
}
fn mils(pixels: u32) -> u32 {
    pixels * 1000 / PER_INCH
}
/// Points as logical pixels.
fn pts(points: u32) -> u32 {
    points * PER_INCH / 72
}

pub struct Scrawl {
    bar: Id<MenuBar>,
    model: Model,
    page: Id<RichEditor>,
    pane: Id<RichEditor>,
    split: Id<Split>,
    ruler: Id<Ruler>,
    tools: Vec<Tool>,
    style: Id<Select>,
    font: Id<Select>,
    size: Id<Select>,
    fonts: Vec<String>,
    status: Id<Label>,
    page_cell: Id<Label>,
    line_cell: Id<Label>,
    words_cell: Id<Label>,
    foot: Id<Stack>,
    prompt_label: Id<Label>,
    prompt_field: Id<TextArea>,
    prompt_ok: Id<Button>,
    prompt_cancel: Id<Button>,
    prompt: Option<Prompt>,
    asking: Option<(OpenDialog, Question)>,
    path: Option<String>,
    /// The text as last opened or saved.
    saved: String,
    changed: bool,
    requests: Vec<Request>,
    pub closed: bool,
    dictionary: Dictionary,
    analysis: BTreeMap<String, Words>,
    pictures: BTreeMap<String, PictureState>,
    /// Which pane the user is working in.
    in_pane: bool,
    pane_shown: bool,
    /// Where each line of the file starts.
    line_starts: Vec<usize>,
    /// What new text will look like, when chosen before typing.
    pending: Option<Style>,
    /// What was last copied, plain and as Markdown, so pasting it here keeps its formatting.
    copied: Option<(String, String)>,
    /// Paste was chosen, and what it brings hasn't arrived yet: an edit then is the paste, not typing.
    pasting: bool,
    /// The misspelled word a context menu is about, and what it offered.
    context: Option<(Place, Place, String, Vec<String>)>,
    autosave_at: Option<u64>,
    /// Whether an autosave file may be there.
    autosaved: bool,
    /// Whether the status bar has something to say.
    saying: bool,
    /// The Tools menu's window, if one's open, and whether what it shows has gone out of date.
    tool: Option<ToolWindow>,
    tool_stale: bool,
    /// The file chosen in the Open window, until unsaved changes have been dealt with.
    chosen: Option<String>,
    words: usize,
    /// Whether the caret needs bringing into view after the next layout.
    reveal: bool,
}

/// An item whose shortcut is the primary modifier and this key, if it has one.
fn item(label: Msg, key: &str, command: u32) -> MenuEntry {
    let item = MenuItem::new(label, command);
    MenuEntry::Item(if key.is_empty() { item } else { item.shortcut(primary_shortcut(key)) })
}

/// An item that's one choice among several, whose menu shows which.
fn choice(label: impl Into<oscar_ui::widgets::Text>, command: u32) -> MenuEntry {
    MenuEntry::Item(MenuItem::new(label, command).radio())
}

fn tool<B: Backend>(ui: &mut Ui<B>, row: Id<Row>, icon: Icon, label: Msg, command: u32, tools: &mut Vec<Tool>) {
    let key = match command {
        NEW => "N",
        OPEN => "O",
        SAVE => "S",
        UNDO => "Z",
        REDO => "Y",
        CUT => "X",
        COPY => "C",
        PASTE => "V",
        SHOW_MARKDOWN => "M",
        BOLD => "B",
        ITALIC => "I",
        UNDERLINE => "U",
        _ => "",
    };
    let button = ToolButton::new(icon, label);
    let button = if key.is_empty() { button } else { button.shortcut(primary_shortcut(key)) };
    // These two point the way time runs, which is the way the language reads.
    let button = if matches!(command, UNDO | REDO) { button.mirrors() } else { button };
    let id = ui.add(row, button);
    tools.push(Tool { id, command });
}

/// A sunken cell in the status bar, with a label in it that keeps at least this width.
fn status_cell<B: Backend>(ui: &mut Ui<B>, row: Id<Row>, width: u32) -> Id<Label> {
    let face = ui.theme().face;
    let cell = ui.add(row, Frame::sunken().color(face).padding(3));
    ui.set_min_size(cell, width, 0);
    ui.add(cell, Label::plain(""))
}

fn menus(fonts: &[String]) -> MenuBar {
    let styles = [m::body(), m::heading_1(), m::heading_2(), m::heading_3()];
    let styles = styles.into_iter().enumerate().map(|(at, name)| choice(name, STYLE_FIRST + at as u32)).collect();
    let fonts = fonts.iter().enumerate().map(|(at, name)| choice(name.as_str(), FONT_FIRST + at as u32)).collect();
    let sizes = SIZES.iter().enumerate().map(|(at, size)| choice(size.to_string(), SIZE_FIRST + at as u32)).collect();
    MenuBar::new()
        .menu(
            m::file(),
            vec![
                item(m::new(), "N", NEW),
                item(m::open(), "O", OPEN),
                item(m::save(), "S", SAVE),
                MenuEntry::Item(MenuItem::new(m::save_as(), SAVE_AS).shortcut(primary_shift_shortcut("S"))),
                MenuEntry::Separator,
                item(m::quit(), "", QUIT),
            ],
        )
        .menu(
            m::edit(),
            vec![
                item(m::undo(), "Z", UNDO),
                item(m::redo(), "Y", REDO),
                MenuEntry::Separator,
                item(m::cut(), "X", CUT),
                item(m::copy(), "C", COPY),
                item(m::paste(), "V", PASTE),
                MenuEntry::Separator,
                item(m::select_all(), "A", SELECT_ALL),
            ],
        )
        .menu(m::view(), vec![item(m::show_markdown(), "M", SHOW_MARKDOWN)])
        .menu(
            m::insert(),
            vec![
                item(m::picture(), "", PICTURE),
                item(m::footnote(), "", FOOTNOTE),
                item(m::rule(), "", RULE),
            ],
        )
        .menu(
            m::format(),
            vec![
                MenuEntry::Item(MenuItem::new(m::style_menu(), STYLE_FIRST - 1).submenu(styles)),
                MenuEntry::Item(MenuItem::new(m::font_menu(), FONT_FIRST - 1).submenu(fonts)),
                MenuEntry::Item(MenuItem::new(m::size_menu(), SIZE_FIRST - 1).submenu(sizes)),
                MenuEntry::Separator,
                item(m::bold(), "B", BOLD),
                item(m::italic(), "I", ITALIC),
                item(m::underline(), "U", UNDERLINE),
                item(m::strikethrough(), "", STRIKE),
                MenuEntry::Separator,
                item(m::bullets(), "", BULLETS),
                item(m::numbers(), "", NUMBERS),
                MenuEntry::Separator,
                choice(m::align_left(), ALIGN_LEFT),
                choice(m::align_center(), ALIGN_CENTER),
                choice(m::align_right(), ALIGN_RIGHT),
                MenuEntry::Separator,
                item(m::default_font(), "", DEFAULT_FONT),
            ],
        )
        .menu(
            m::tools(),
            vec![
                item(m::word_count(), "", WORD_COUNT),
                item(m::spelling(), "", SPELLING),
                item(m::next_misspelling(), ";", NEXT_MISSPELLING),
            ],
        )
}

impl Scrawl {
    pub fn build<B: Backend>(ui: &mut Ui<B>, dictionary: Dictionary) -> Self {
        let root = ui.add(ui.root(), Column::new().gap(0));
        ui.set_flex(root, 1);
        let fonts: Vec<String> = {
            let known = ui.text_system().families().to_vec();
            FONTS
                .iter()
                .filter(|font| known.iter().any(|k| k == *font))
                .map(|font| String::from(*font))
                .collect()
        };
        let bar = ui.add(root, menus(&fonts));

        let mut tools = Vec::new();
        let row = ui.add(root, Row::new().padding(3).gap(3).align(Align::Center).rule_bottom());
        tool(ui, row, icons::NEW, m::tip_new(), NEW, &mut tools);
        tool(ui, row, icons::OPEN, m::tip_open(), OPEN, &mut tools);
        tool(ui, row, icons::SAVE, m::tip_save(), SAVE, &mut tools);
        ui.add(row, Separator::new());
        tool(ui, row, icons::UNDO, m::tip_undo(), UNDO, &mut tools);
        tool(ui, row, icons::REDO, m::tip_redo(), REDO, &mut tools);
        ui.add(row, Separator::new());
        tool(ui, row, icons::CUT, m::tip_cut(), CUT, &mut tools);
        tool(ui, row, icons::COPY, m::tip_copy(), COPY, &mut tools);
        tool(ui, row, icons::PASTE, m::tip_paste(), PASTE, &mut tools);
        ui.add(row, Separator::new());
        tool(ui, row, icons::BULLETS, m::tip_bullets(), BULLETS, &mut tools);
        tool(ui, row, icons::NUMBERS, m::tip_numbers(), NUMBERS, &mut tools);
        ui.add(row, Separator::new());
        tool(ui, row, icons::PICTURE, m::tip_picture(), PICTURE, &mut tools);
        tool(ui, row, icons::FOOTNOTE, m::tip_footnote(), FOOTNOTE, &mut tools);
        tool(ui, row, icons::MARKDOWN, m::tip_markdown(), SHOW_MARKDOWN, &mut tools);

        let row = ui.add(root, Row::new().padding(3).gap(3).align(Align::Center).rule_bottom());
        let names = [m::body(), m::heading_1(), m::heading_2(), m::heading_3()];
        let levels = names.iter().map(|name| ui.intl().format(name)).collect();
        let style = ui.add(row, Select::new(m::style_label(), levels).in_toolbar());
        let font = ui.add(row, Select::new(m::font_label(), fonts.clone()).in_toolbar());
        let sizes = SIZES.iter().map(|size| size.to_string()).collect();
        let size = ui.add(row, Select::new(m::size_label(), sizes).in_toolbar());
        ui.add(row, Separator::new());
        tool(ui, row, icons::BOLD, m::tip_bold(), BOLD, &mut tools);
        tool(ui, row, icons::ITALIC, m::tip_italic(), ITALIC, &mut tools);
        tool(ui, row, icons::UNDERLINE, m::tip_underline(), UNDERLINE, &mut tools);
        ui.add(row, Separator::new());
        tool(ui, row, icons::LEFT, m::tip_left(), ALIGN_LEFT, &mut tools);
        tool(ui, row, icons::CENTER, m::tip_center(), ALIGN_CENTER, &mut tools);
        tool(ui, row, icons::RIGHT, m::tip_right(), ALIGN_RIGHT, &mut tools);

        let ruler = ui.add(root, Ruler::new(m::ruler(), PER_INCH));

        let split = ui.add(root, Split::new(PANE_HEIGHT));
        ui.set_flex(split, 1);
        ui.update(split, |s, _| s.show_lower(false));
        let page_scroll = ui.add(split, Scroll::new().background(ui.theme().panel));
        let sheet = sheet_of(&Page::default());
        let page = ui.add(page_scroll, RichEditor::new(m::page()).sheet(sheet));
        let theme = *ui.theme();
        let pane_scroll = ui.add(split, Scroll::new().background(theme.terminal));
        let colors = RichColors {
            paper: theme.terminal,
            ink: theme.terminal_ink,
            selection: theme.selection,
            selection_ink: theme.selection_ink,
            caret: theme.accent,
            caret_width: 2,
        };
        let pane = ui.add(pane_scroll, RichEditor::new(m::markdown()).colors(colors));

        let foot = ui.add(root, Stack::new());
        let page_row = ui.add(foot, Row::new().padding(3).gap(3).align(Align::Center).rule_top());
        let page_cell = status_cell(ui, page_row, 90);
        let line_cell = status_cell(ui, page_row, 70);
        let words_cell = status_cell(ui, page_row, 130);
        let status = ui.add(page_row, Label::plain("").truncate(Truncate::Middle).end());
        ui.set_flex(status, 1);
        // It ends where the page's scrollbar starts, past the row's padding and gap.
        let inset = ui.add(page_row, Label::plain(""));
        ui.set_min_size(inset, ui.theme().scrollbar - 6, 0);

        let prompt_row = ui.add(foot, Row::new().padding(4).gap(6).rule_top());
        let prompt_label = ui.add(prompt_row, Label::new(m::open_prompt()));
        let prompt_field = ui.add(prompt_row, TextArea::field().label(m::path()).submit_on_enter());
        ui.set_flex(prompt_field, 1);
        let prompt_cancel = ui.add(prompt_row, Button::new(m::cancel()).cancel());
        let prompt_ok = ui.add(prompt_row, Button::new(m::ok()));

        let mut app = Self {
            bar,
            model: Model::new(""),
            page,
            pane,
            split,
            ruler,
            tools,
            style,
            font,
            size,
            fonts,
            status,
            page_cell,
            line_cell,
            words_cell,
            foot,
            prompt_label,
            prompt_field,
            prompt_ok,
            prompt_cancel,
            prompt: None,
            asking: None,
            path: None,
            saved: String::new(),
            changed: false,
            requests: Vec::new(),
            closed: false,
            dictionary,
            analysis: BTreeMap::new(),
            pictures: BTreeMap::new(),
            in_pane: false,
            pane_shown: false,
            line_starts: vec![0],
            pending: None,
            copied: None,
            pasting: false,
            context: None,
            autosave_at: None,
            autosaved: false,
            saying: false,
            tool: None,
            tool_stale: false,
            chosen: None,
            words: 0,
            reveal: false,
        };
        // Where the page sits is known once it's laid out, and the ruler goes by that.
        app.refresh(ui);
        let _ = ui.frame();
        app.refresh(ui);
        app.sync_status(ui);
        ui.focus(page);
        app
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
    /// The document's text.
    pub fn text(&self) -> &str {
        self.model.source()
    }
    /// When [`Ui::wait`] should next return, in the backend's clock.
    pub fn deadline(&self) -> u64 {
        self.autosave_at.unwrap_or(u64::MAX)
    }
    /// How many words the document has.
    pub fn word_count(&self) -> usize {
        self.words
    }
    /// The window's title now: the file's name, marked if there are unsaved changes.
    pub fn title(&self) -> Msg {
        let name = self.path.as_deref().map(|p| p.rsplit('/').next().unwrap_or(p));
        match (name, self.changed) {
            (None, false) => m::title(),
            (Some(name), false) => m::title_file(name),
            (Some(name), true) => m::title_changed(name),
            (None, true) => m::title_changed("Untitled"),
        }
    }

    /// Makes the page and the pane show the text as it is now.
    fn refresh<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let (page_size, base_font, base_size) = self.page_setup();
        let width = px(page_size.width).saturating_sub(px(page_size.left) + px(page_size.right));
        self.analyze();
        let mut blocks = Vec::with_capacity(self.model.doc().blocks.len());
        let mut wanted: Vec<String> = Vec::new();
        for (index, block) in self.model.doc().blocks.iter().enumerate() {
            let mut laid = self.page_block(block, base_font.as_deref(), base_size, width, &mut wanted);
            // Items sit close together, and a list ends as a paragraph does.
            let next = self.model.doc().blocks.get(index + 1);
            if block.marker.is_some() && next.is_some_and(|n| n.marker.is_some()) {
                laid.below = 4;
            }
            blocks.push(laid);
        }
        // After code, a picture or a line at the end, a paragraph to go to, written when it's typed in.
        if self.model.ends_closed()
            && let Some(mut empty) = doc::parse("x").blocks.into_iter().next()
        {
            empty.runs.clear();
            blocks.push(self.page_block(&empty, base_font.as_deref(), base_size, width, &mut wanted));
        }
        for path in wanted {
            if !self.pictures.contains_key(&path) {
                self.pictures.insert(path.clone(), PictureState::Waiting);
                self.requests.push(Request::ReadPicture(path));
            }
        }
        ui.update(self.page, |page, _| {
            page.set_sheet(sheet_of(&page_size));
            page.set_blocks(blocks);
        });
        if self.pane_shown {
            self.refresh_pane(ui);
        }
        let origin = ui.get(self.page).map_or(0, RichEditor::sheet_left);
        ui.update(self.ruler, |ruler, _| {
            ruler.set_page(origin, px(page_size.width), px(page_size.left), px(page_size.right));
        });
    }
    fn page_setup(&self) -> (Page, Option<String>, u32) {
        let front = self.model.doc().front.as_ref();
        let page = front.map(|f| f.page).unwrap_or_default();
        let (font, size) = match front.and_then(|f| f.font.clone()) {
            Some((font, size)) => (Some(font), size),
            None => (self.default_family(), DEFAULT_SIZE),
        };
        (page, font, size)
    }
    fn default_family(&self) -> Option<String> {
        self.fonts.first().cloned()
    }
    fn code_family(&self) -> Option<String> {
        self.fonts.iter().find(|f| f.contains("Mono")).cloned()
    }
    /// Counts words and finds misspellings in paragraphs not seen before.
    fn analyze(&mut self) {
        let mut next = BTreeMap::new();
        let mut total = 0;
        for block in &self.model.doc().blocks {
            if !matches!(block.kind, Kind::Paragraph | Kind::Heading(_) | Kind::Code) {
                continue;
            }
            let text = block.text();
            let found = match self.analysis.get(&text) {
                Some(found) => found.clone(),
                None => {
                    let words = clean::words(&text);
                    let wrong = if block.is_inline() {
                        words
                            .iter()
                            .filter(|range| !self.dictionary.check(&text[(*range).clone()]))
                            .cloned()
                            .collect()
                    } else {
                        Vec::new()
                    };
                    Words {
                        count: words.len(),
                        wrong,
                    }
                }
            };
            total += found.count;
            next.insert(text, found);
        }
        self.analysis = next;
        self.words = total;
    }
    fn wrong_in(&self, block: &Block) -> Vec<Range<usize>> {
        if !block.is_inline() {
            return Vec::new();
        }
        let mut wrong = self.analysis.get(&block.text()).map_or(Vec::new(), |w| w.wrong.clone());
        // Code and links aren't words someone typed to be read as prose.
        let mut at = 0;
        for run in &block.runs {
            let end = at + run.text.len();
            if run.style.code || run.style.link.is_some() {
                wrong.retain(|r| r.end <= at || r.start >= end);
            }
            at = end;
        }
        wrong
    }
    fn page_block(&self, block: &Block, font: Option<&str>, base: u32, width: u32, wanted: &mut Vec<String>) -> RichBlock {
        let size = match block.kind {
            Kind::Heading(1) => base + 10,
            Kind::Heading(2) => base + 6,
            Kind::Heading(3) => base + 3,
            _ if block.footnote.is_some() => base.saturating_sub(2).max(8),
            Kind::Code | Kind::Raw => base.saturating_sub(1).max(8),
            _ => base,
        };
        let code_font = self.code_family();
        let code = matches!(block.kind, Kind::Code | Kind::Raw);
        let mut out = RichBlock::text("", pts(size));
        out.family = if code { code_font.clone() } else { font.map(String::from) };
        out.mono = code && code_font.is_none();
        out.align = match block.align {
            Alignment::Left => TextAlign::Start,
            Alignment::Center => TextAlign::Center,
            Alignment::Right => TextAlign::End,
        };
        out.indent = block.depth * 26 + block.quote * 18;
        out.bar = block.quote > 0;
        out.below = 9;
        match block.kind {
            Kind::Heading(level) => {
                out.above = 14u32.saturating_sub(u32::from(level) * 2);
                out.below = 7;
            }
            Kind::Code | Kind::Raw => {
                out.background = Some(CODE_GROUND);
            }
            _ => {}
        }
        out.marker = block.marker.as_ref().map(|marker| match marker {
            Marker::Bullet => String::from("•"),
            Marker::Number(number) => format!("{number}."),
        });
        if let Some(note) = block.footnote {
            out.indent += 20;
            out.below = 4;
            if note != 0 {
                out.marker = Some(format!("{note}."));
            }
            // The first note's line sets them apart from the text.
            out.rule_above = note == 1;
            if note == 1 {
                out.above = 16;
            }
        }
        out.content = match &block.kind {
            Kind::Picture { dest, alt, width: asked } => {
                let path = beside(self.path.as_deref(), dest);
                wanted.push(path.clone());
                let picture = match self.pictures.get(&path) {
                    Some(PictureState::Ready(picture)) => Some(picture.clone()),
                    _ => None,
                };
                let (natural_w, natural_h) = picture.as_ref().map_or((width.min(240), 90), |p| (p.width(), p.height()));
                let shown = match asked {
                    Some(Length::Mils(mils)) => px(*mils),
                    Some(Length::Percent(share)) => width * share / 100,
                    None => natural_w,
                }
                .clamp(1, width.max(1));
                let tall = (u64::from(natural_h) * u64::from(shown) / u64::from(natural_w.max(1))).max(1) as u32;
                RichContent::Picture {
                    picture,
                    width: shown,
                    height: tall,
                    name: if alt.is_empty() { dest.clone() } else { alt.clone() },
                }
            }
            Kind::Rule => RichContent::Rule,
            _ => RichContent::Text {
                text: block.text(),
                spans: spans_of(block, code_font.as_deref()),
            },
        };
        out.squiggles = self.wrong_in(block);
        out
    }
    /// The pane's lines, with what doesn't show on the page dimmed.
    fn refresh_pane<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let source = self.model.source();
        let visible = doc::visible_ranges(self.model.doc());
        let mono = self.code_family();
        let mut starts = vec![0];
        let mut lines = Vec::new();
        let mut shown = visible.iter().peekable();
        let mut at = 0;
        for line in source.split('\n') {
            let end = at + line.len();
            let mut spans = Vec::new();
            let mut cursor = at;
            while let Some(range) = shown.peek() {
                if range.end <= cursor {
                    shown.next();
                    continue;
                }
                if range.start >= end {
                    break;
                }
                if range.start > cursor {
                    spans.push(dim(cursor - at..range.start - at));
                }
                cursor = range.end.min(end);
                if range.end > end {
                    break;
                }
                shown.next();
            }
            if cursor < end {
                spans.push(dim(cursor - at..end - at));
            }
            let mut block = RichBlock::text(line, PANE_TEXT);
            block.family = mono.clone();
            block.mono = mono.is_none();
            block.content = RichContent::Text {
                text: String::from(line),
                spans,
            };
            lines.push(block);
            at = end + 1;
            starts.push(at);
        }
        starts.pop();
        self.line_starts = starts;
        ui.update(self.pane, |pane, _| pane.set_blocks(lines));
    }
    fn line_place(&self, at: usize) -> Place {
        let block = self.line_starts.partition_point(|start| *start <= at).saturating_sub(1);
        Place {
            block,
            byte: at - self.line_starts.get(block).copied().unwrap_or(0),
        }
    }
    fn line_offset(&self, place: Place) -> usize {
        self.line_starts.get(place.block).copied().unwrap_or(0) + place.byte
    }
    /// The page's selection, in the file.
    fn page_selection<B: Backend>(&self, ui: &Ui<B>) -> Selection {
        let (from, to) = ui.get(self.page).map_or((Place::default(), Place::default()), RichEditor::ordered);
        (self.in_file(from), self.in_file(to))
    }
    /// A place on the page as a place in the file: the empty paragraph shown after a closing block isn't in it yet,
    /// so it's the end of the file's last block.
    fn in_file(&self, place: Place) -> Place {
        let blocks = &self.model.doc().blocks;
        match blocks.last() {
            Some(last) if place.block >= blocks.len() => Place { block: blocks.len() - 1, byte: last.len() },
            _ => place,
        }
    }
    /// An edit on the page, in the file: one that starts in the paragraph shown after a closing block writes that
    /// paragraph first; one that only runs into it stops at the file's end.
    fn edit_in_file(&mut self, edit: RichEdit) -> RichEdit {
        let len = self.model.doc().blocks.len();
        let (from, to) = match &edit {
            RichEdit::Replace { from, to, .. } | RichEdit::Delete { from, to, .. } | RichEdit::Break { from, to, .. } => (*from, *to),
        };
        if len > 0 && from.block >= len {
            if matches!(edit, RichEdit::Delete { .. }) {
                // Backspace there goes back into the block above, as there's nothing to take away.
                return RichEdit::Delete { from: self.in_file(from), to: self.in_file(from), forward: false };
            }
            self.model.open_end();
            return edit;
        }
        let to = self.in_file(to);
        match edit {
            RichEdit::Replace { from, text, .. } => RichEdit::Replace { from, to, text },
            RichEdit::Delete { from, forward, .. } => RichEdit::Delete { from, to, forward },
            RichEdit::Break { from, hard, .. } => RichEdit::Break { from, to, hard },
        }
    }
    /// Shows the page's selection in the pane, or the pane's on the page.
    fn sync_selection<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if !self.pane_shown {
            return;
        }
        if self.in_pane {
            let Some((anchor, focus)) = ui.get(self.pane).map(RichEditor::selection) else {
                return;
            };
            let a = self.model.place_of(self.line_offset(anchor));
            let b = self.model.place_of(self.line_offset(focus));
            ui.update(self.page, |page, _| page.set_selection(a, b));
            ui.update(self.pane, |pane, _| pane.set_highlight(Some((focus.block, CURRENT_LINE))));
        } else {
            let Some((anchor, focus)) = ui.get(self.page).map(RichEditor::selection) else {
                return;
            };
            let a = self.line_place(self.model.offset_of(anchor));
            let b = self.line_place(self.model.offset_of(focus));
            ui.update(self.pane, |pane, _| {
                pane.set_selection(a, b);
                pane.set_highlight(Some((b.block, CURRENT_LINE)));
            });
        }
    }
    /// Shows what the caret's in: the toolbar's state, and the status bar.
    fn sync_status<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.tool_stale = true;
        let (from, to) = self.page_selection(ui);
        let style = self.pending.clone().unwrap_or_else(|| {
            // Selected text shows what its first character is, not what's before it.
            let place = if from == to { from } else { Place { byte: from.byte + 1, ..from } };
            self.model.style_of(place)
        });
        let block = self.model.doc().blocks.get(from.block);
        let (_, base_font, base_size) = self.page_setup();
        let level = block.map_or(0, |b| match b.kind {
            Kind::Heading(n) if n <= 3 => usize::from(n),
            _ => 0,
        });
        let align = block.map_or(Alignment::Left, |b| b.align);
        let marker = block.and_then(|b| b.marker.clone());
        let font = style.font.clone().or(base_font);
        let font = font.and_then(|name| self.fonts.iter().position(|f| *f == name));
        let size = style.size.unwrap_or(base_size);
        let size = SIZES.iter().position(|s| *s == size);
        ui.update(self.style, |s, _| s.set_chosen(Some(level)));
        ui.update(self.font, |s, _| s.set_chosen(font));
        ui.update(self.size, |s, _| s.set_chosen(size));
        for tool in &self.tools {
            let on = match tool.command {
                BOLD => style.bold,
                ITALIC => style.italic,
                UNDERLINE => style.underline,
                ALIGN_LEFT => align == Alignment::Left,
                ALIGN_CENTER => align == Alignment::Center,
                ALIGN_RIGHT => align == Alignment::Right,
                BULLETS => matches!(marker, Some(Marker::Bullet)),
                NUMBERS => matches!(marker, Some(Marker::Number(_))),
                SHOW_MARKDOWN => self.pane_shown,
                _ => false,
            };
            let id = tool.id;
            if ui.get(id).is_some_and(|t| t.is_on() != on) {
                ui.update(id, |t, _| t.set_on(on));
            }
        }
        let target = if self.in_pane { self.pane } else { self.page };
        let selecting = ui.get(target).map(RichEditor::ordered).is_some_and(|(from, to)| from != to);
        let enabled = [
            (UNDO, self.model.can_undo()),
            (REDO, self.model.can_redo()),
            (CUT, selecting),
            (COPY, selecting),
        ];
        let mut checked = vec![
            (BOLD, style.bold),
            (ITALIC, style.italic),
            (UNDERLINE, style.underline),
            (STRIKE, style.strike),
            (BULLETS, matches!(marker, Some(Marker::Bullet))),
            (NUMBERS, matches!(marker, Some(Marker::Number(_)))),
            (ALIGN_LEFT, align == Alignment::Left),
            (ALIGN_CENTER, align == Alignment::Center),
            (ALIGN_RIGHT, align == Alignment::Right),
            (SHOW_MARKDOWN, self.pane_shown),
        ];
        checked.extend((0..4).map(|at| (STYLE_FIRST + at as u32, level == at)));
        checked.extend((0..self.fonts.len()).map(|at| (FONT_FIRST + at as u32, font == Some(at))));
        checked.extend((0..SIZES.len()).map(|at| (SIZE_FIRST + at as u32, size == Some(at))));
        self.sync_menus(ui, &enabled, &checked);
        for tool in &self.tools {
            if let Some((_, can)) = enabled.iter().find(|(command, _)| *command == tool.command) {
                ui.set_enabled(tool.id, *can);
            }
        }
        let (page, pages, line, selected) = ui.get(self.page).map_or((0, 1, 0, String::new()), |editor| {
            let text = if from == to { String::new() } else { editor.selected_text() };
            (editor.caret_page(), editor.pages(), editor.caret_line(), text)
        });
        let words = self.words.to_string();
        let counted = if from == to {
            ui.intl().format(&m::status_words(words))
        } else {
            let chosen = clean::words(&selected).len().to_string();
            ui.intl().format(&m::status_selected(chosen, words))
        };
        let shown = |text: String| -> String { text.chars().filter(|c| !matches!(c, '\u{2068}' | '\u{2069}')).collect() };
        let page = shown(ui.intl().format(&m::status_page((page + 1).to_string(), pages.to_string())));
        let line = shown(ui.intl().format(&m::status_line((line + 1).to_string())));
        let counted = shown(counted);
        ui.update(self.page_cell, |label, _| label.set_plain(page));
        ui.update(self.line_cell, |label, _| label.set_plain(line));
        ui.update(self.words_cell, |label, _| label.set_plain(counted));
    }
    /// Makes the menus say what can be done now and what's on, touching only what's changed.
    fn sync_menus<B: Backend>(&self, ui: &mut Ui<B>, enabled: &[(u32, bool)], checked: &[(u32, bool)]) {
        let Some(bar) = ui.get(self.bar) else {
            return;
        };
        let differs = |command: u32, wanted: bool, of: fn(&MenuItem) -> bool| {
            bar.item(command).is_some_and(|item| of(item) != wanted)
        };
        let enabled: Vec<(u32, bool)> =
            enabled.iter().copied().filter(|(c, on)| differs(*c, *on, |item| item.enabled)).collect();
        let checked: Vec<(u32, bool)> =
            checked.iter().copied().filter(|(c, on)| differs(*c, *on, |item| item.checked)).collect();
        if !enabled.is_empty() || !checked.is_empty() {
            ui.update(self.bar, |bar, cx| {
                for (command, on) in enabled {
                    bar.set_enabled(cx, command, on);
                }
                for (command, on) in checked {
                    bar.set_checked(cx, command, on);
                }
            });
        }
    }
    /// After the text changed: show it, put the selection where it belongs and keep it in view.
    fn changed_text<B: Backend>(&mut self, ui: &mut Ui<B>, selection: Selection) {
        self.note_change(ui);
        self.refresh(ui);
        let (anchor, focus) = selection;
        ui.update(self.page, |page, _| page.set_selection(anchor, focus));
        self.show_after_edit(ui);
    }
    /// Starts the wait before autosaving. Undone back to what's saved, there's nothing to keep.
    fn note_change<B: Backend>(&mut self, ui: &mut Ui<B>) {
        // "Saved" isn't true for long.
        if core::mem::take(&mut self.saying) {
            ui.update(self.status, |status, _| status.set_plain(""));
        }
        let now = ui.backend().now();
        self.changed = self.model.source() != self.saved;
        self.autosave_at = self.changed.then_some(now.saturating_add(AUTOSAVE_AFTER));
        if !self.changed && self.autosaved {
            self.drop_autosave();
        }
    }
    fn show_after_edit<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.sync_selection(ui);
        self.reveal = true;
        let _ = ui.frame();
        self.reveal_caret(ui);
        self.sync_status(ui);
    }
    fn reveal_caret<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if !core::mem::take(&mut self.reveal) {
            return;
        }
        let target = if self.in_pane { self.pane } else { self.page };
        ui.update(target, |editor, cx| editor.reveal(cx));
        if self.pane_shown && !self.in_pane {
            ui.update(self.pane, |pane, cx| pane.reveal(cx));
        }
    }

    fn apply_page_edits<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let edits = ui.update(self.page, |page, _| page.take_edits()).unwrap_or_default();
        for edit in edits {
            self.in_pane = false;
            let edit = self.edit_in_file(edit);
            let selection = match edit {
                RichEdit::Replace { from, to, text } => self.replace_text(from, to, &text),
                RichEdit::Delete { from, to, forward } => {
                    // What's typed straight after deleting styled text looks like it, as in any word processor: the
                    // whole of a bold word deleted and typed again stays bold. Moving the caret forgets it.
                    let deleted = self.model.doc().blocks.get(from.block).and_then(|block| {
                        let text = block.text();
                        let first = text.get(from.byte..)?.chars().next()?;
                        (from.block != to.block || from.byte + first.len_utf8() <= to.byte)
                            .then(|| self.model.style_of(Place { byte: from.byte + first.len_utf8(), ..from }))
                    });
                    let selection = self.model.delete(from, to, forward);
                    self.pending = deleted.filter(|style| *style != Style::default() && *style != self.model.style_of(selection.1));
                    selection
                }
                RichEdit::Break { from, to, hard } => {
                    // What's typed on the new line looks like what was typed before it, as in any word processor.
                    let style = self.pending.take().unwrap_or_else(|| self.model.style_of(from));
                    let selection = self.model.break_at(from, to, hard);
                    let empty = self.model.doc().blocks.get(selection.1.block).is_some_and(|b| b.len() == 0);
                    if (empty || hard) && style != Style::default() {
                        self.pending = Some(style);
                    }
                    selection
                }
            };
            self.changed_text(ui, selection);
        }
    }
    fn replace_text(&mut self, from: Place, to: Place, text: &str) -> Selection {
        // What Scrawl itself copied goes back with its formatting.
        // Typing one character that happens to be what was copied isn't a paste, hence the length, unless Paste
        // was chosen.
        let pasting = core::mem::take(&mut self.pasting);
        if let Some((plain, markdown)) = &self.copied
            && text == plain
            && (text.len() > 1 || pasting)
        {
            let markdown = markdown.clone();
            return self.model.paste_markdown(from, to, &markdown);
        }
        // Emphasis can't start or end with a space, so a space typed in bold is written outside it, and what's
        // typed after it would be plain. So the style a space is typed in carries on to what follows: Ctrl+B and
        // " word", or bold "world wide", are bold words.
        if !text.is_empty() && text.chars().all(char::is_whitespace) {
            let first = if from == to {
                from
            } else {
                let block = self.model.doc().blocks.get(from.block).map(Block::text).unwrap_or_default();
                let step = block.get(from.byte..).and_then(|t| t.chars().next()).map_or(0, char::len_utf8);
                Place { byte: from.byte + step, ..from }
            };
            let carried = self.pending.clone().unwrap_or_else(|| self.model.style_of(first));
            let selection = self.model.replace(from, to, text, self.pending.clone());
            self.pending = (carried != Style::default()).then_some(carried);
            return selection;
        }
        let style = self.pending.take().filter(|_| !text.is_empty());
        self.model.replace(from, to, text, style)
    }
    fn apply_pane_edits<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let edits = ui.update(self.pane, |pane, _| pane.take_edits()).unwrap_or_default();
        for edit in edits {
            self.in_pane = true;
            let (from, to, text) = match edit {
                RichEdit::Replace { from, to, text } => (from, to, text),
                RichEdit::Delete { from, to, .. } => (from, to, String::new()),
                RichEdit::Break { from, to, .. } => (from, to, String::from("\n")),
            };
            let range = self.line_offset(from)..self.line_offset(to);
            let before = self.page_selection(ui);
            let landed = self.model.edit_source(range, &text, before);
            let place = self.model.place_of(landed);
            self.changed_text_from_pane(ui, landed, place);
        }
    }
    fn changed_text_from_pane<B: Backend>(&mut self, ui: &mut Ui<B>, landed: usize, place: Place) {
        self.note_change(ui);
        self.refresh(ui);
        ui.update(self.page, |page, _| page.set_selection(place, place));
        let line = self.line_place(landed);
        ui.update(self.pane, |pane, _| {
            pane.set_selection(line, line);
            pane.set_highlight(Some((line.block, CURRENT_LINE)));
        });
        self.reveal = true;
        let _ = ui.frame();
        self.reveal_caret(ui);
        self.sync_status(ui);
    }

    /// Turns something on or off: on the selection, or for what's typed next.
    fn format<B: Backend>(&mut self, ui: &mut Ui<B>, attr: Attr) {
        let (from, to) = self.page_selection(ui);
        if from == to {
            let current = self.pending.clone().unwrap_or_else(|| self.model.style_of(from));
            let mut style = current;
            let on = !attr.toggles() || !attr.is_on(&style);
            attr.apply(&mut style, on);
            self.pending = Some(style);
            self.sync_status(ui);
            return;
        }
        self.model.format(from, to, &attr);
        self.changed_text(ui, (from, to));
    }
    fn undo<B: Backend>(&mut self, ui: &mut Ui<B>, redo: bool) {
        let selection = if redo { self.model.redo() } else { self.model.undo() };
        if let Some(selection) = selection {
            // The selection undo gives back is the page's, so it goes from there to the pane; the
            // keyboard stays where it is.
            let in_pane = core::mem::replace(&mut self.in_pane, false);
            self.pending = None;
            self.changed_text(ui, selection);
            self.in_pane = in_pane;
        }
    }
    fn copy<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if self.in_pane {
            ui.update(self.pane, |pane, cx| {
                let text = pane.selected_text();
                if !text.is_empty() {
                    cx.set_clipboard(&text);
                }
            });
            self.copied = None;
            return;
        }
        let (from, to) = self.page_selection(ui);
        if from == to {
            return;
        }
        let markdown = self.model.markdown_of(from, to);
        let plain = ui.update(self.page, |page, cx| {
            let plain = page.selected_text();
            cx.set_clipboard(&plain);
            plain
        });
        self.copied = plain.map(|plain| (plain, markdown));
    }
    fn delete_selection<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let target = if self.in_pane { self.pane } else { self.page };
        let Some((from, to)) = ui.get(target).map(RichEditor::ordered) else {
            return;
        };
        if from == to {
            return;
        }
        if self.in_pane {
            let range = self.line_offset(from)..self.line_offset(to);
            let before = self.page_selection(ui);
            let landed = self.model.edit_source(range, "", before);
            let place = self.model.place_of(landed);
            self.changed_text_from_pane(ui, landed, place);
        } else {
            let selection = self.model.replace(from, to, "", None);
            self.changed_text(ui, selection);
        }
    }
    fn show_pane<B: Backend>(&mut self, ui: &mut Ui<B>, shown: bool) {
        self.pane_shown = shown;
        ui.update(self.split, |split, _| split.show_lower(shown));
        if shown {
            self.refresh_pane(ui);
        } else if self.in_pane {
            self.in_pane = false;
            ui.focus(self.page);
        }
        self.sync_selection(ui);
        self.reveal = true;
        let _ = ui.frame();
        self.reveal_caret(ui);
        self.sync_status(ui);
    }
    /// Goes to the next misspelled word after the caret, and offers what it might be.
    fn next_misspelling<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let (_, start) = self.page_selection(ui);
        let found = self.wrong_after(start).or_else(|| self.wrong_after(Place { block: 0, byte: 0 }));
        let Some((from, to)) = found else {
            return;
        };
        self.select_on_page(ui, from, to);
        self.offer_spellings(ui, from, to, None);
    }
    /// The first misspelled word at or after this place, not going round to the start.
    fn wrong_after(&self, start: Place) -> Option<(Place, Place)> {
        for (block, text) in self.model.doc().blocks.iter().enumerate().skip(start.block) {
            let hit = self.wrong_in(text).into_iter().find(|range| block != start.block || range.start >= start.byte);
            if let Some(range) = hit {
                return Some((Place { block, byte: range.start }, Place { block, byte: range.end }));
            }
        }
        None
    }
    /// Selects these on the page and brings them into view.
    fn select_on_page<B: Backend>(&mut self, ui: &mut Ui<B>, from: Place, to: Place) {
        ui.update(self.page, |page, _| page.set_selection(from, to));
        self.in_pane = false;
        ui.focus(self.page);
        self.reveal = true;
        let _ = ui.frame();
        self.reveal_caret(ui);
        let _ = ui.frame();
    }
    /// The context menu for a stretch of text: spellings if it's misspelled, and the clipboard.
    fn offer_spellings<B: Backend>(&mut self, ui: &mut Ui<B>, from: Place, to: Place, at: Option<(i32, i32)>) {
        let block = self.model.doc().blocks.get(from.block);
        let word = block.map_or(String::new(), |b| {
            String::from(b.text().get(from.byte..to.byte).unwrap_or(""))
        });
        let wrong = !word.is_empty() && !self.dictionary.check(&word);
        let mut entries = Vec::new();
        let mut offered = Vec::new();
        if wrong {
            offered = self.dictionary.suggest(&word);
            for (index, choice) in offered.iter().enumerate() {
                entries.push(MenuEntry::Plain(choice.clone(), SUGGESTION + index as u32));
            }
            if offered.is_empty() {
                entries.push(MenuEntry::Item(MenuItem::new(m::no_suggestions(), SUGGESTION + 99).enabled(false)));
            }
            entries.push(MenuEntry::Separator);
            entries.push(item(m::add_word(), "", ADD_WORD));
            entries.push(item(m::ignore_word(), "", IGNORE_WORD));
            entries.push(MenuEntry::Separator);
        }
        let (start, end) = self.page_selection(ui);
        let selecting = start != end;
        entries.push(MenuEntry::Item(MenuItem::new(m::cut(), CUT).enabled(selecting)));
        entries.push(MenuEntry::Item(MenuItem::new(m::copy(), COPY).enabled(selecting)));
        entries.push(item(m::paste(), "", PASTE));
        self.context = wrong.then_some((from, to, word, offered));
        ui.update(self.page, |page, cx| {
            let (x, y) = at.unwrap_or_else(|| page.caret_point());
            open_context_menu(cx, entries, x, y, at.is_none());
        });
    }
    fn context_menu<B: Backend>(&mut self, ui: &mut Ui<B>, x: i32, y: i32) {
        let Some(editor) = ui.get(self.page) else {
            return;
        };
        let place = editor.place_at(x, y);
        let (from, to) = match editor.word_at(place) {
            Some(word) => (
                Place { block: place.block, byte: word.start },
                Place { block: place.block, byte: word.end },
            ),
            None => (place, place),
        };
        self.offer_spellings(ui, from, to, Some((x, y)));
    }
    fn spelling_command<B: Backend>(&mut self, ui: &mut Ui<B>, command: u32) {
        let Some((from, to, word, offered)) = self.context.take() else {
            return;
        };
        match command {
            ADD_WORD => {
                self.dictionary.add(&word);
                self.analysis.clear();
                self.requests.push(Request::SaveWords(self.dictionary.own_text()));
                self.refresh(ui);
            }
            IGNORE_WORD => {
                self.dictionary.ignore(&word);
                self.analysis.clear();
                self.refresh(ui);
            }
            _ => {
                let index = (command - SUGGESTION) as usize;
                if let Some(choice) = offered.get(index) {
                    let selection = self.model.replace(from, to, choice, None);
                    self.changed_text(ui, selection);
                }
            }
        }
    }

    fn show_foot<B: Backend>(&self, ui: &mut Ui<B>, page: usize) {
        ui.update(self.foot, |foot, _| foot.show(page));
    }
    fn say<B: Backend>(&mut self, ui: &mut Ui<B>, message: Option<Msg>) {
        self.saying = message.is_some();
        ui.update(self.status, |status, _| match message {
            Some(message) => status.set_message(message),
            None => status.set_plain(""),
        });
        self.show_foot(ui, STATUS_PAGE);
    }
    fn back_to_document<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.prompt = None;
        self.show_foot(ui, STATUS_PAGE);
        ui.focus(if self.in_pane { self.pane } else { self.page });
    }
    fn ask_path<B: Backend>(&mut self, ui: &mut Ui<B>, prompt: Prompt) {
        self.prompt = Some(prompt);
        let label = match prompt {
            Prompt::Open => m::open_prompt(),
            Prompt::Save => m::save_prompt(),
            Prompt::Picture => m::picture_prompt(),
        };
        ui.update(self.prompt_label, |l, _| l.set_message(label));
        let start = match (&self.path, prompt) {
            (Some(path), Prompt::Save) => path.clone(),
            (None, Prompt::Save) => ui.intl().format(&m::new_file_name()),
            _ => String::new(),
        };
        self.show_foot(ui, PROMPT_PAGE);
        ui.frame().ok();
        ui.focus(self.prompt_field);
        // The name selected without its extension, so that typing a new one keeps it.
        let name = FileDialog::name_part(&start);
        ui.update(self.prompt_field, |f, cx| {
            f.set_text(cx, &start);
            if prompt == Prompt::Save {
                f.select(cx, name);
            }
        });
    }
    /// Runs `after` now, or asks first if that would lose unsaved changes.
    fn guarded<B: Backend>(&mut self, ui: &mut Ui<B>, after: After) {
        if !self.changed {
            self.proceed(ui, after);
        } else if self.asking.is_none() {
            let question = Alert::new(m::unsaved_title(), m::unsaved()).destructive(m::discard());
            match question.open(ui) {
                Ok(alert) => self.asking = Some((alert, Question::Discard(after))),
                // Nothing's lost without asking.
                Err(_) => self.say(ui, Some(m::no_room())),
            }
        }
    }
    fn drop_autosave(&mut self) {
        self.autosave_at = None;
        self.autosaved = false;
        self.requests.push(Request::DropAutosave(autosave_path(self.path.as_deref())));
    }
    fn proceed<B: Backend>(&mut self, ui: &mut Ui<B>, after: After) {
        match after {
            After::New => {
                self.drop_autosave();
                self.path = None;
                self.load(ui, "");
                self.say(ui, None);
                ui.focus(self.page);
            }
            After::Prompt => self.ask_path(ui, Prompt::Open),
            After::OpenChosen => {
                if let Some(path) = self.chosen.take() {
                    self.requests.push(Request::Open(path));
                }
            }
            After::Quit => {
                self.drop_autosave();
                self.closed = true;
            }
        }
    }
    fn load<B: Backend>(&mut self, ui: &mut Ui<B>, text: &str) {
        self.model.load(text);
        self.saved = String::from(text);
        self.changed = false;
        self.autosave_at = None;
        self.pending = None;
        self.in_pane = false;
        self.refresh(ui);
        let start = Place::default();
        ui.update(self.page, |page, _| page.set_selection(start, start));
        self.show_after_edit(ui);
    }
    fn save(&mut self) {
        match self.path.clone() {
            Some(path) => self.save_to(path),
            None => self.ask_for_tool(ToolKind::SaveAs),
        }
    }
    fn save_to(&mut self, path: String) {
        // The previous version, if it's the file being replaced.
        let backup = (self.path.as_deref() == Some(path.as_str()) && self.saved != self.model.source())
            .then(|| (backup_path(&path), self.saved.clone()));
        self.requests.push(Request::Save {
            path,
            text: String::from(self.model.source()),
            backup,
        });
    }
    fn submit_prompt<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let path = ui.get(self.prompt_field).map(|f| f.text()).unwrap_or_default();
        let path = String::from(path.trim());
        if path.is_empty() {
            return;
        }
        match self.prompt {
            Some(Prompt::Open) => self.requests.push(Request::Open(path)),
            Some(Prompt::Save) => self.save_to(String::from(FileDialog::one_extension(&path))),
            Some(Prompt::Picture) => self.add_picture(path),
            None => {}
        }
        self.back_to_document(ui);
    }
    fn add_picture(&mut self, from: String) {
        let Some(document) = self.path.clone() else {
            return;
        };
        let name = from.rsplit('/').next().unwrap_or(&from);
        let stem = document.rsplit('/').next().unwrap_or(&document);
        let stem = stem.strip_suffix(".md").unwrap_or(stem);
        let to = beside(Some(&document), &format!("{stem}.assets/{name}"));
        self.requests.push(Request::CopyPicture { from, to });
    }
    fn command<B: Backend>(&mut self, ui: &mut Ui<B>, command: u32) {
        match command {
            NEW => self.guarded(ui, After::New),
            OPEN => self.ask_for_tool(ToolKind::Open),
            SAVE => self.save(),
            SAVE_AS => self.ask_for_tool(ToolKind::SaveAs),
            QUIT => self.guarded(ui, After::Quit),
            UNDO => self.undo(ui, false),
            REDO => self.undo(ui, true),
            CUT => {
                self.copy(ui);
                self.delete_selection(ui);
            }
            COPY => self.copy(ui),
            PASTE => {
                self.pasting = !self.in_pane;
                let target = if self.in_pane { self.pane } else { self.page };
                ui.update(target, |editor, cx| editor.paste(cx));
            }
            SELECT_ALL => {
                let target = if self.in_pane { self.pane } else { self.page };
                ui.update(target, |editor, _| {
                    let end = Place { block: usize::MAX, byte: usize::MAX };
                    editor.set_selection(Place::default(), end);
                });
                self.sync_selection(ui);
                self.sync_status(ui);
            }
            SHOW_MARKDOWN => {
                let shown = !self.pane_shown;
                self.show_pane(ui, shown);
            }
            PICTURE => {
                if self.path.is_some() {
                    self.ask_for_tool(ToolKind::Picture);
                } else {
                    self.say(ui, Some(m::save_first()));
                }
            }
            FOOTNOTE => {
                let (_, at) = self.page_selection(ui);
                let selection = self.model.insert_footnote(at);
                self.changed_text(ui, selection);
            }
            RULE => {
                let (_, at) = self.page_selection(ui);
                let selection = self.model.insert_rule(at);
                self.changed_text(ui, selection);
            }
            BOLD => self.format(ui, Attr::Bold),
            ITALIC => self.format(ui, Attr::Italic),
            UNDERLINE => self.format(ui, Attr::Underline),
            STRIKE => self.format(ui, Attr::Strike),
            BULLETS | NUMBERS => {
                let (from, to) = self.page_selection(ui);
                self.model.toggle_list(from, to, command == NUMBERS);
                self.changed_text(ui, (from, to));
            }
            ALIGN_LEFT | ALIGN_CENTER | ALIGN_RIGHT => {
                let (from, to) = self.page_selection(ui);
                let alignment = match command {
                    ALIGN_CENTER => Alignment::Center,
                    ALIGN_RIGHT => Alignment::Right,
                    _ => Alignment::Left,
                };
                self.model.set_alignment(from, to, alignment);
                self.changed_text(ui, (from, to));
            }
            DEFAULT_FONT => {
                let (from, to) = self.page_selection(ui);
                let (_, font, size) = self.page_setup();
                let style = self.pending.clone().unwrap_or_else(|| self.model.style_of(from));
                if let Some(font) = style.font.or(font) {
                    self.model.set_default_font(&font, style.size.unwrap_or(size), (from, to));
                    self.changed_text(ui, (from, to));
                }
            }
            NEXT_MISSPELLING => self.next_misspelling(ui),
            WORD_COUNT => self.ask_for_tool(ToolKind::WordCount),
            SPELLING => self.ask_for_tool(ToolKind::Spelling),
            ADD_WORD | IGNORE_WORD => self.spelling_command(ui, command),
            command if command >= SUGGESTION => self.spelling_command(ui, command),
            command if command >= SIZE_FIRST => self.chose(ui, self.size.into(), (command - SIZE_FIRST) as usize),
            command if command >= FONT_FIRST => self.chose(ui, self.font.into(), (command - FONT_FIRST) as usize),
            command if command >= STYLE_FIRST => self.chose(ui, self.style.into(), (command - STYLE_FIRST) as usize),
            _ => {}
        }
    }
    fn shortcut<B: Backend>(&mut self, ui: &mut Ui<B>, c: char, shift: bool) {
        let command = match (c.to_ascii_lowercase(), shift) {
            ('n', _) => NEW,
            ('o', _) => OPEN,
            ('s', true) => SAVE_AS,
            ('s', false) => SAVE,
            ('z', true) => REDO,
            ('z', false) => UNDO,
            ('y', _) => REDO,
            ('x', _) => CUT,
            ('c', _) => COPY,
            ('v', _) => PASTE,
            ('a', _) => SELECT_ALL,
            ('b', _) => BOLD,
            ('i', _) => ITALIC,
            ('u', _) => UNDERLINE,
            ('m', _) => SHOW_MARKDOWN,
            (';', _) => NEXT_MISSPELLING,
            _ => return,
        };
        self.command(ui, command);
    }
    fn chose<B: Backend>(&mut self, ui: &mut Ui<B>, id: oscar_ui::AnyId, index: usize) {
        if id == self.style {
            let (from, to) = self.page_selection(ui);
            let level = if index == 0 { Level::Body } else { Level::Heading(index as u8) };
            self.model.set_level(from, to, level);
            self.changed_text(ui, (from, to));
        } else if id == self.font {
            if let Some(font) = self.fonts.get(index).cloned() {
                self.format(ui, Attr::Font(font));
            }
        } else if id == self.size
            && let Some(size) = SIZES.get(index)
        {
            self.format(ui, Attr::Size(*size));
        }
    }

    /// Responds to one event from `Ui::wait`. Returns whether the title should change.
    fn ask_for_tool(&mut self, tool: ToolKind) {
        self.tool = None;
        self.requests.push(Request::OpenTool(tool));
    }
    pub fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, event: Event) -> bool {
        let before = (self.changed, self.path.clone());
        if let Some((alert, _)) = &self.asking
            && let Some(answer) = alert.handle(&event)
            && let Some((_, question)) = self.asking.take()
        {
            self.answered(ui, question, answer);
            return before != (self.changed, self.path.clone());
        }
        match event {
            Event::Command(command) => self.command(ui, command),
            Event::Changed(id) if id == self.page => self.apply_page_edits(ui),
            Event::Changed(id) if id == self.pane => self.apply_pane_edits(ui),
            Event::Changed(id) if id == self.ruler => {
                if let Some((left, right)) = ui.get(self.ruler).map(Ruler::margins) {
                    let selection = self.page_selection(ui);
                    self.model.set_margins(mils(left), mils(right), selection);
                    self.changed_text(ui, selection);
                }
            }
            Event::Selected(id) if id == self.page => {
                self.in_pane = false;
                self.pending = None;
                self.sync_selection(ui);
                self.sync_status(ui);
            }
            Event::Selected(id) if id == self.pane => {
                self.in_pane = true;
                self.pending = None;
                self.sync_selection(ui);
                self.sync_status(ui);
            }
            Event::ContextMenu { id, x, y, .. } if id == self.page => self.context_menu(ui, x, y),
            Event::RowChosen(id, index) => self.chose(ui, id, index),
            Event::Activated(id) => {
                if let Some(command) = self.tools.iter().find(|t| id == t.id).map(|t| t.command) {
                    self.command(ui, command);
                } else if id == self.prompt_ok {
                    self.submit_prompt(ui);
                } else if id == self.prompt_cancel {
                    self.back_to_document(ui);
                }
            }
            Event::Submitted(id) if id == self.prompt_field => self.submit_prompt(ui),
            Event::UnhandledKey {
                key: Key::Character(c),
                mods,
            } if mods.shortcut() => self.shortcut(ui, c, mods.has(Mods::SHIFT)),
            Event::UnhandledKey {
                key: Key::Escape, ..
            } if self.prompt.is_some() => self.back_to_document(ui),
            Event::Resized { .. } => {
                let _ = ui.frame();
                self.refresh(ui);
            }
            Event::Timeout => {
                let now = ui.backend().now();
                if self.autosave_at.is_some_and(|at| at <= now) {
                    self.autosave_at = None;
                    if self.changed {
                        self.autosaved = true;
                        self.requests.push(Request::Autosave {
                            path: autosave_path(self.path.as_deref()),
                            text: String::from(self.model.source()),
                        });
                    }
                }
            }
            Event::CloseRequested => self.guarded(ui, After::Quit),
            _ => {}
        }
        before != (self.changed, self.path.clone())
    }

    /// The driver read a file, and what was autosaved for it, if anything was.
    pub fn opened<B: Backend>(&mut self, ui: &mut Ui<B>, path: &str, text: &str, autosave: Option<String>) {
        self.path = Some(String::from(path));
        self.pictures.clear();
        self.load(ui, text);
        self.say(ui, None);
        ui.focus(self.page);
        self.offer_restore(ui, autosave);
    }
    /// At startup with no file: what was autosaved for an untitled document, if anything was.
    pub fn started<B: Backend>(&mut self, ui: &mut Ui<B>, autosave: Option<String>) {
        self.offer_restore(ui, autosave);
    }
    fn offer_restore<B: Backend>(&mut self, ui: &mut Ui<B>, autosave: Option<String>) {
        let Some(text) = autosave.filter(|text| *text != self.saved) else {
            return;
        };
        let question = Alert::new(m::restore_title(), m::restore_prompt()).confirm(m::restore()).other(m::dont_restore());
        match question.open(ui) {
            Ok(alert) => self.asking = Some((alert, Question::Restore(text))),
            // The autosave file stays for next time.
            Err(_) => self.say(ui, Some(m::no_room())),
        }
    }
    fn answered<B: Backend>(&mut self, ui: &mut Ui<B>, question: Question, answer: Answer) {
        match (question, answer) {
            (Question::Discard(after), Answer::Confirm) => self.proceed(ui, after),
            (Question::Restore(text), Answer::Confirm) => {
                let everything = self.model.source().len();
                let start = Place::default();
                self.model.edit_source(0..everything, &text, (start, start));
                self.changed_text(ui, (start, start));
            }
            // Don't Restore gives it up. Just cancelling leaves the autosave file for next time.
            (Question::Restore(_), Answer::Other(_)) => self.drop_autosave(),
            _ => {}
        }
    }
    /// The driver wrote a file.
    pub fn saved<B: Backend>(&mut self, ui: &mut Ui<B>, path: &str, text: &str) {
        let old_autosave = autosave_path(self.path.as_deref());
        self.path = Some(String::from(path));
        self.saved = String::from(text);
        self.changed = self.model.source() != self.saved;
        self.autosave_at = None;
        self.autosaved = false;
        self.requests.push(Request::DropAutosave(old_autosave));
        self.say(ui, Some(m::saved(path)));
    }
    fn why(failure: &Failure, intl: &oscar_intl::Intl) -> String {
        match failure {
            Failure::NotText => intl.format(&m::not_text()),
            Failure::TooLarge => intl.format(&m::too_large()),
            Failure::Other(why) => why.clone(),
        }
    }
    pub fn open_failed<B: Backend>(&mut self, ui: &mut Ui<B>, path: &str, failure: &Failure) {
        let why = Self::why(failure, ui.intl());
        self.say(ui, Some(m::cant_open(path, why)));
    }
    pub fn save_failed<B: Backend>(&mut self, ui: &mut Ui<B>, path: &str, failure: &Failure) {
        let why = Self::why(failure, ui.intl());
        self.say(ui, Some(m::cant_save(path, why)));
    }
    /// The driver read a picture's file, if it could.
    pub fn picture_read<B: Backend>(&mut self, ui: &mut Ui<B>, path: &str, bytes: Option<&[u8]>) {
        let picture = bytes.and_then(|bytes| oscar_image::decode(bytes, MAX_PICTURE, MAX_PICTURE));
        let state = match picture {
            Some(picture) => PictureState::Ready(Rc::new(picture)),
            None => PictureState::Unreadable,
        };
        self.pictures.insert(String::from(path), state);
        self.refresh(ui);
    }
    /// The driver copied a picture beside the document.
    pub fn picture_copied<B: Backend>(&mut self, ui: &mut Ui<B>, to: Option<&str>, from: &str) {
        let Some(to) = to else {
            self.say(ui, Some(m::cant_read_picture(from)));
            return;
        };
        // Relative to the document's directory, as the file should say it.
        let relative = match self.path.as_deref().and_then(|d| d.rsplit_once('/')) {
            Some((above, _)) => to.strip_prefix(above).map_or(to, |t| t.trim_start_matches('/')),
            None => to,
        };
        let alt = to.rsplit('/').next().unwrap_or(to);
        let alt = alt.rsplit_once('.').map_or(alt, |(stem, _)| stem);
        let (_, at) = self.page_selection(ui);
        let selection = self.model.insert_picture(at, relative, alt);
        self.changed_text(ui, selection);
    }
    /// The user's own words, as the driver read them.
    pub fn set_own_words<B: Backend>(&mut self, ui: &mut Ui<B>, text: &str) {
        self.dictionary.set_own(text);
        self.analysis.clear();
        self.refresh(ui);
    }
    /// For tests: where the selection is on the page, as it was made.
    pub fn page_selection_for_tests<B: Backend>(&self, ui: &Ui<B>) -> Selection {
        ui.get(self.page).map_or((Place::default(), Place::default()), RichEditor::selection)
    }
    /// For tests: what the pane shows.
    pub fn pane_shown(&self) -> bool {
        self.pane_shown
    }
    /// For tests: what's marked misspelled.
    pub fn misspelled(&self) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for block in &self.model.doc().blocks {
            let text = block.text();
            for range in self.wrong_in(block) {
                out.insert(String::from(&text[range]));
            }
        }
        out
    }
}

fn dim(range: Range<usize>) -> Span {
    Span {
        range,
        color: Some(DIM),
        ..Span::default()
    }
}

fn sheet_of(page: &Page) -> Sheet {
    Sheet {
        width: px(page.width),
        height: px(page.height),
        left: px(page.left),
        right: px(page.right),
        top: px(page.top),
        bottom: px(page.bottom),
    }
}

/// How a block's runs draw.
fn spans_of(block: &Block, code_font: Option<&str>) -> Vec<Span> {
    let mut spans = Vec::new();
    let mut at = 0;
    for run in &block.runs {
        let end = at + run.text.len();
        let style = &run.style;
        if *style != Style::default() {
            let code = style.code;
            spans.push(Span {
                range: at..end,
                bold: style.bold || matches!(block.kind, Kind::Heading(_)),
                italic: style.italic,
                underline: style.underline || style.link.is_some(),
                strike: style.strike,
                mono: code && code_font.is_none(),
                color: style.link.is_some().then_some(LINK),
                family: style.font.clone().or_else(|| if code { code_font.map(String::from) } else { None }),
                size: style.size.map(pts),
            });
        } else if matches!(block.kind, Kind::Heading(_)) {
            spans.push(Span {
                range: at..end,
                bold: true,
                ..Span::default()
            });
        }
        at = end;
    }
    spans
}
