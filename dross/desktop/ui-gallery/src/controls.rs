//! One window with every control in it, each doing what a program would have it do. Tests drive it through semantics,
//! `golden.rs` draws its pages, and `oscar-controls` shows it on dross.
use crate::m;
use alloc::{format, string::String, sync::Arc, vec, vec::Vec};
use oscar_ui::{
    Action, Alert, Answer, AnyId, AnyWindow, Backend, BackendError, Dialog, Event, FileChoice, FileDialog, FileEntry, Id, Intl,
    Key, Mods, Msg, OpenDialog, Relation, Ui,
    widgets::{
        Align, Block, Button, Checkbox, Column, Document, Frame, Grid, Icon, IconView, Image, Label, List, ListRow, Mark, MenuBar,
        MenuButton, MenuEntry, MenuItem, NumberField, Picture, Place, ProgressBar, RadioGroup, RichBlock, RichContent, RichEdit, RichEditor, Row,
        Ruler, Scroll, Section, Select, Separator, Sheet, Slider, Split, Stack, TabBar, TextArea, ToolButton, open_context_menu,
    },
};
use oscar_text::Truncate;

pub const CONTROLS_WIDTH: u32 = 640;
pub const CONTROLS_HEIGHT: u32 = 520;

pub const ARROW: Icon = Icon([
    0x0000, 0x0000, 0x0100, 0x0300, 0x0700, 0x0F00, 0x1FFC, 0x3FFC, 0x1FFC, 0x0F00, 0x0700, 0x0300, 0x0100,
    0x0000, 0x0000, 0x0000,
]);

pub const CORNER: Icon = Icon([
    0x0000, 0x7F00, 0x7F00, 0x7F00, 0x7F00, 0x7F00, 0x7F00, 0x7F00, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000,
]);

const SHEET: Sheet = Sheet { width: 420, height: 300, left: 36, right: 36, top: 24, bottom: 24 };
/// A ruler's pixels to an inch.
const PER_INCH: u32 = 48;

// What the menus' lines say when they're used.
const NEW: u32 = 1;
const OPEN: u32 = 2;
const SAVE: u32 = 3;
const QUIT: u32 = 4;
const WRAP: u32 = 10;
const RULER: u32 = 11;
const SMALL: u32 = 12;
const MEDIUM: u32 = 13;
const LARGER: u32 = 14;
const SMALLER: u32 = 15;
const ALERT: u32 = 20;
const QUESTION: u32 = 21;
const FORM: u32 = 22;
const RENAME: u32 = 30;
const REMOVE: u32 = 31;

/// What's asked at the moment, in a window over this one.
enum Asked {
    Alert(OpenDialog),
    Question(OpenDialog),
    Form(OpenDialog, Id<TextArea>),
}

/// The window's controls, and what it shows of them.
pub struct Controls<B: Backend> {
    bar: Id<MenuBar>,
    tool_undo: Id<ToolButton>,
    tool_bold: Id<ToolButton>,
    tool_size: Id<Select>,
    tabs: Id<TabBar>,
    pages: Id<Stack>,
    status: Id<Label>,
    name: Id<TextArea>,
    size: Id<Select>,
    volume: Id<Slider>,
    done: Id<ProgressBar>,
    busy: Id<ProgressBar>,
    picture: Id<Image>,
    alert: Id<Button>,
    question: Id<Button>,
    form: Id<Button>,
    open: Id<Button>,
    more: Id<MenuButton>,
    list: Id<List>,
    open_group: bool,
    document: Id<Document>,
    ruler: Id<Ruler>,
    editor: Id<RichEditor>,
    /// What's in the editor, as a program holds it.
    words: Vec<RichBlock>,
    asked: Option<Asked>,
    files: Option<(Ui<B>, FileDialog)>,
    any: AnyWindow,
    /// What the status line last said, for a log.
    said: String,
}

fn sizes<B: Backend>(ui: &Ui<B>) -> Vec<String> {
    vec![ui.intl().format(&m::small()), ui.intl().format(&m::medium()), ui.intl().format(&m::large())]
}

/// Colors that go a different way down and across, so that it shows if a picture turns around or stretches.
fn picture(width: u32, height: u32) -> Arc<Picture> {
    let at = |x: u32, y: u32| (x * 255 / width) << 16 | (y * 255 / height) << 8 | 0x40;
    let pixels = (0..height).flat_map(|y| (0..width).map(move |x| at(x, y))).collect();
    Arc::new(Picture::new(width, height, pixels).expect("as many pixels as it says"))
}

fn file_entries() -> Vec<FileEntry> {
    let file = |name: &str| FileEntry { name: name.into(), is_directory: false };
    vec![
        FileEntry { name: "Pictures".into(), is_directory: true },
        file("report.txt"),
        file("مرحبا بالعالم.txt"),
        file("notes.md"),
    ]
}

fn menus() -> MenuBar {
    let item = |label, command| MenuEntry::Item(MenuItem::new(label, command));
    let zoom = vec![
        MenuEntry::Item(MenuItem::new(m::item_larger(), LARGER).shortcut("Ctrl++")),
        MenuEntry::Item(MenuItem::new(m::item_smaller(), SMALLER).enabled(false)),
    ];
    MenuBar::new()
        .menu(
            m::menu_file(),
            vec![
                MenuEntry::Item(MenuItem::new(m::item_new(), NEW).shortcut("Ctrl+N")),
                MenuEntry::Item(MenuItem::new(m::item_open(), OPEN).shortcut("Ctrl+O")),
                MenuEntry::Item(MenuItem::new(m::item_save(), SAVE).enabled(false)),
                MenuEntry::Separator,
                item(m::item_quit(), QUIT),
            ],
        )
        .menu(
            m::menu_view(),
            vec![
                MenuEntry::Item(MenuItem::new(m::item_wrap(), WRAP).checked(true)),
                item(m::item_ruler(), RULER),
                MenuEntry::Separator,
                MenuEntry::Item(MenuItem::new(m::small(), SMALL).radio()),
                MenuEntry::Item(MenuItem::new(m::medium(), MEDIUM).radio().checked(true)),
                MenuEntry::Separator,
                MenuEntry::Item(MenuItem::new(m::item_zoom(), 0).submenu(zoom)),
            ],
        )
        .menu(
            m::menu_ask(),
            vec![item(m::item_alert(), ALERT), item(m::item_question(), QUESTION), item(m::item_form(), FORM)],
        )
}

fn row_menu() -> Vec<MenuEntry> {
    vec![
        MenuEntry::Item(MenuItem::new(m::item_rename(), RENAME)),
        MenuEntry::Item(MenuItem::new(m::item_remove(), REMOVE)),
    ]
}

fn rows(intl: &Intl, open: bool) -> Vec<ListRow> {
    let says = |message: Msg| intl.format(&message);
    let mut rows = vec![
        ListRow::heading("recent", says(m::heading())).trailing("3"),
        ListRow::item("report", "report.txt").mark(Mark::Dot(0x2255aa)).trailing(says(m::row_age())).detail(says(m::row_detail())),
        ListRow::item("arabic", "مرحبا بالعالم.txt").badge(12),
        ListRow::disclosure("folder", says(m::folder()), open),
    ];
    if open {
        rows.push(ListRow::item("inside", says(m::list_item())).depth(1).mark(Mark::Icon(ARROW, 0x8a3324)));
    }
    rows.push(ListRow::action("more", says(m::show_more())));
    rows.push(ListRow::message("end", says(m::no_items())));
    rows
}

fn document_blocks(intl: &Intl) -> Vec<Block> {
    let says = |message: Msg| intl.format(&message);
    let link = says(m::link_text());
    vec![
        Block { size: Some(18), ..Block::plain(says(m::heading())) },
        Block { above: 6, ..Block::plain(says(m::paragraph())) },
        Block { above: 6, links: vec![(0..link.len(), "link".into())], ..Block::plain(link) },
        Block { above: 6, quote: 1, ..Block::plain(says(m::quotation())) },
        Block { above: 6, mono: true, copy: Some("let total = 1;".into()), ..Block::plain(says(m::code_line())) },
    ]
}

fn paper_blocks(intl: &Intl) -> Vec<RichBlock> {
    vec![
        RichBlock { below: 8, ..RichBlock::text(intl.format(&m::heading()), 18) },
        RichBlock::text(intl.format(&m::paragraph()), 13),
    ]
}

impl<B: Backend> Controls<B> {
    /// Fills an empty window.
    pub fn build(ui: &mut Ui<B>) -> Self {
        let root = ui.root();
        let bar = ui.add(root, menus());
        let tools = ui.add(root, Row::new().padding(4).gap(2).rule_bottom());
        let tool_undo = ui.add(tools, ToolButton::new(ARROW, m::undo()).mirrors().shortcut("Ctrl+Z"));
        let tool_bold = ui.add(tools, ToolButton::new(CORNER, m::show_hidden()));
        ui.add(tools, Separator::new());
        let tool_size = ui.add(tools, Select::new(m::size(), sizes(ui)).in_toolbar());
        ui.update(tool_size, |s, _| s.set_chosen(Some(1)));
        let tabs = ui.add(root, TabBar::new().fixed());
        let names = [m::tab_choices(), m::tab_text(), m::tab_lists(), m::tab_paper(), m::tab_pictures()];
        let names = names.map(|name| ui.intl().format(&name));
        ui.update(tabs, |t, _| {
            for name in &names {
                t.push(name);
            }
        });
        let pages = ui.add(root, Stack::new());
        ui.set_flex(pages, 1);

        // What doesn't fit in a window, with larger fonts or more words than these, scrolls.
        let view = ui.add(pages, Scroll::new());
        let page = ui.add(view, Column::new().padding(8));
        let form = ui.add(page, Grid::new(2));
        ui.add(form, Label::new(m::name()));
        let name = ui.add(form, TextArea::field().label(m::name()).placeholder(m::type_a_name()));
        ui.set_flex(name, 1);
        ui.add(form, Label::new(m::password()));
        let secret = ui.add(form, TextArea::secret().label(m::password()));
        ui.set_flex(secret, 1);
        ui.add(form, Label::new(m::copies()));
        ui.add(form, NumberField::new(m::copies()).range(1, 99).with_value(1));
        ui.add(form, Label::new(m::size()));
        let size = ui.add(form, Select::new(m::size(), sizes(ui)).placeholder(m::choose_one()));
        ui.add(form, Label::new(m::volume()));
        let volume = ui.add(form, Slider::new(m::volume(), 0, 100).with_value(30));
        ui.set_flex(volume, 1);
        ui.add(form, Label::new(m::copying()));
        let done = ui.add(form, ProgressBar::new(m::copying()));
        ui.set_flex(done, 1);
        ui.update(done, |b, _| b.set_progress(30, 100));
        ui.add(form, Label::new(m::working()));
        let busy = ui.add(form, ProgressBar::new(m::working()).indeterminate());
        ui.set_flex(busy, 1);
        let group = ui.add(page, Frame::raised().padding(6));
        let choices = ui.add(group, Row::new().gap(16).align(Align::Start));
        let checks = ui.add(choices, Column::new().gap(2));
        ui.set_flex(checks, 1);
        ui.add(checks, Checkbox::new(m::show_hidden()).detail(m::hidden_detail()));
        let mixed = ui.add(checks, Checkbox::new(m::read_only()));
        ui.update(mixed, |c, _| c.set_mixed());
        let radio = RadioGroup::new(m::size(), [m::small(), m::large()]).details([Some(m::small_detail()), None]).with_chosen(0);
        let radio = ui.add(choices, radio);
        ui.set_flex(radio, 1);
        let buttons = ui.add(page, Row::new().wrap().gap(4));
        let alert = ui.add(buttons, Button::new(m::item_alert_button()));
        let question = ui.add(buttons, Button::new(m::item_question_button()));
        let form = ui.add(buttons, Button::new(m::item_form_button()));
        let open = ui.add(buttons, Button::new(m::open_it()).link());
        let more = ui.add(buttons, MenuButton::new(m::more(), row_menu()));

        let page = ui.add(pages, Column::new().padding(8));
        ui.add(page, Label::new(m::wrap_note()));
        ui.add(page, Label::new(m::cut_note()).truncate(Truncate::End).tooltip(m::cut_note()));
        let parts = ui.add(page, Split::new(90).label(m::split_bar()));
        ui.set_flex(parts, 1);
        let long = ui.add(parts, TextArea::document().label(m::details()));
        let paragraph = ui.intl().format(&m::paragraph());
        ui.update(long, |a, cx| a.set_text(cx, &[paragraph.as_str(); 8].join("\n")));
        ui.add(parts, TextArea::lines(2, 4).label(m::notes()).placeholder(m::add_notes()));

        let page = ui.add(pages, Split::side_by_side(240).label(m::split_bar()));
        let frame = ui.add(page, Frame::sunken().padding(1));
        let view = ui.add(frame, Scroll::new());
        let list = ui.add(view, List::new().label(m::notes()));
        let listed = rows(ui.intl(), true);
        ui.update(list, |l, cx| {
            l.set_rows(cx, listed);
            l.select_key("report");
        });
        let frame = ui.add(page, Frame::sunken().padding(1));
        let view = ui.add(frame, Scroll::new());
        let document = ui.add(view, Document::new());
        let blocks = document_blocks(ui.intl());
        ui.update(document, |d, _| d.set_sections(vec![Section { key: "one".into(), blocks }]));

        let page = ui.add(pages, Column::new());
        let ruler = ui.add(page, Ruler::new(m::ruler(), PER_INCH));
        let view = ui.add(page, Scroll::new().background(ui.theme().panel));
        ui.set_flex(view, 1);
        let editor = ui.add(view, RichEditor::new(m::page()).sheet(SHEET));
        let words = paper_blocks(ui.intl());
        ui.update(editor, |e, _| e.set_blocks(words.clone()));

        let page = ui.add(pages, Row::new().padding(8).gap(12).align(Align::Start));
        let picture_in = picture(200, 100);
        let picture = ui.add(page, Image::new(m::picture_name()).picture(picture_in).max_size(160, 120).clickable());
        ui.add(page, Image::new(m::picture_name()).fixed_size(100, 60));
        ui.add(page, IconView::new(ARROW).mirrors().label(m::undo()));
        ui.add(page, IconView::new(CORNER).color(0x8a3324).label(m::save()));

        let line = ui.add(root, Row::new().padding(4).rule_top());
        let status = ui.add(line, Label::plain("").truncate(Truncate::End));
        ui.set_flex(status, 1);
        ui.focus(name);
        Self {
            bar,
            tool_undo,
            tool_bold,
            tool_size,
            tabs,
            pages,
            status,
            name,
            size,
            volume,
            done,
            busy,
            picture,
            alert,
            question,
            form,
            open,
            more,
            list,
            open_group: true,
            document,
            ruler,
            editor,
            words,
            asked: None,
            files: None,
            any: AnyWindow::new(),
            said: String::new(),
        }
    }

    /// What the status line last said, without the marks that isolate values.
    pub fn said(&self) -> &str {
        &self.said
    }

    /// The file window, if it's open.
    pub fn file_window(&mut self) -> Option<&mut Ui<B>> {
        self.files.as_mut().map(|(window, _)| window)
    }

    /// Serves this window and any file window until the deadline passes. False once the user has closed it.
    pub fn serve(&mut self, ui: &mut Ui<B>, deadline: u64) -> Result<bool, BackendError> {
        loop {
            let event = match &mut self.files {
                Some((window, _)) => {
                    let (from, event) = self.any.wait(&mut [ui, window], deadline).map_err(|(_, error)| error)?;
                    if from == 1 {
                        self.file_event(ui, &event);
                        continue;
                    }
                    event
                }
                None => ui.wait(deadline)?,
            };
            if event == Event::Timeout {
                return Ok(true);
            }
            if !self.handle(ui, event) {
                return Ok(false);
            }
        }
    }

    fn say(&mut self, ui: &mut Ui<B>, message: Msg) {
        self.said = ui.intl().format(&message).replace(['\u{2068}', '\u{2069}'], "");
        ui.update(self.status, |label, _| label.set_message(message));
    }

    /// Says what a control is now, from what it says of itself.
    fn say_value(&mut self, ui: &mut Ui<B>, id: AnyId) {
        let Some(info) = ui.describe().into_iter().find(|info| info.id == id) else {
            return;
        };
        self.say(ui, m::status_value(info.name, info.value));
    }

    fn say_used(&mut self, ui: &mut Ui<B>, id: AnyId) {
        let Some(info) = ui.describe().into_iter().find(|info| info.id == id) else {
            return;
        };
        self.say(ui, m::status_used(info.name));
    }

    fn show_page(&mut self, ui: &mut Ui<B>, index: usize) {
        ui.update(self.tabs, |tabs, _| tabs.select(index));
        ui.update(self.pages, |pages, _| pages.show(index));
        // Only now does the sheet have a place for the ruler to go over, past a scrollbar if that's on this side.
        if ui.frame().is_ok() {
            let beside = ui.describe().into_iter().find(|info| info.id == self.editor).map_or(0, |info| info.rect.x);
            let origin = beside + ui.get(self.editor).map_or(0, RichEditor::sheet_left);
            ui.update(self.ruler, |ruler, _| ruler.set_page(origin, SHEET.width, SHEET.left, SHEET.right));
        }
    }

    fn ask_alert(&mut self, ui: &mut Ui<B>) {
        let alert = Alert::new(m::full_title(), m::full_message()).detail(m::full_detail());
        self.asked = alert.open(ui).ok().map(Asked::Alert);
    }

    fn ask_question(&mut self, ui: &mut Ui<B>) {
        let question = Alert::new(m::replace_title(), m::replace_prompt("report.txt")).destructive(m::replace());
        self.asked = question.open(ui).ok().map(Asked::Question);
    }

    fn ask_form(&mut self, ui: &mut Ui<B>) {
        let mut form = Dialog::new(ui, m::new_folder()).confirm(m::create());
        let body = form.body();
        let window = form.window();
        let grid = window.add(body, Grid::new(2));
        window.add(grid, Label::new(m::name()));
        let name = window.add(grid, TextArea::field().label(m::name()));
        window.set_flex(name, 1);
        window.focus(name);
        self.asked = form.open(ui).ok().map(|dialog| Asked::Form(dialog, name));
    }

    /// True if this was an answer to what's asked.
    fn answered(&mut self, ui: &mut Ui<B>, event: &Event) -> bool {
        let answer = match &self.asked {
            Some(Asked::Alert(dialog) | Asked::Question(dialog) | Asked::Form(dialog, _)) => dialog.handle(event),
            None => None,
        };
        let Some(answer) = answer else {
            return false;
        };
        match self.asked.take() {
            Some(Asked::Alert(_)) => self.say(ui, m::status_answer(ui.intl().format(&m::full_title()))),
            Some(Asked::Question(_)) if answer == Answer::Confirm => self.say(ui, m::status_replaced("report.txt")),
            Some(Asked::Question(_)) => self.say(ui, m::status_kept("report.txt")),
            Some(Asked::Form(dialog, field)) => {
                let name = ui.get(field).map_or(String::new(), TextArea::text);
                dialog.close(ui);
                if answer == Answer::Confirm {
                    self.say(ui, m::status_created(name));
                }
            }
            None => {}
        }
        true
    }

    fn open_files(&mut self, ui: &mut Ui<B>) {
        // No room for a window is something the status line can say.
        let Ok(mut window) = ui.open_child(460, 280, &m::open(), Relation::Modal) else {
            self.say(ui, m::status_no_room());
            return;
        };
        let mut dialog = FileDialog::open(&mut window);
        dialog.show(&mut window, "", file_entries());
        self.files = Some((window, dialog));
    }

    fn file_event(&mut self, ui: &mut Ui<B>, event: &Event) {
        let Some((window, dialog)) = &mut self.files else {
            return;
        };
        match dialog.handle(window, event) {
            Some(FileChoice::List(folder)) => {
                let entries = if folder.is_empty() { file_entries() } else { vec![FileEntry { name: "desk.png".into(), is_directory: false }] };
                dialog.show(window, &folder, entries);
            }
            Some(FileChoice::Chosen(path)) => {
                self.files = None;
                self.say(ui, m::status_opened(path));
            }
            Some(FileChoice::Cancel) => self.files = None,
            None => {}
        }
    }

    /// Takes in what the user typed on the paper.
    fn apply_edits(&mut self, ui: &mut Ui<B>) {
        let edits = ui.update(self.editor, |editor, _| editor.take_edits()).unwrap_or_default();
        if edits.is_empty() {
            return;
        }
        let mut caret = Place::default();
        for edit in edits {
            caret = apply_edit(&mut self.words, edit);
        }
        let words = self.words.clone();
        ui.update(self.editor, |editor, _| {
            editor.set_blocks(words);
            editor.set_selection(caret, caret);
        });
        self.say(ui, m::status_value(ui.intl().format(&m::page()), format!("{} {}", caret.block, caret.byte)));
    }

    fn command(&mut self, ui: &mut Ui<B>, command: u32) -> bool {
        match command {
            QUIT => return false,
            OPEN => self.open_files(ui),
            ALERT => self.ask_alert(ui),
            QUESTION => self.ask_question(ui),
            FORM => self.ask_form(ui),
            WRAP | RULER | SMALL | MEDIUM => {
                let on = ui.get(self.bar).and_then(|bar| bar.item(command)).is_some_and(|item| !item.checked);
                ui.update(self.bar, |bar, cx| match command {
                    WRAP | RULER => bar.set_checked(cx, command, on),
                    _ => {
                        bar.set_checked(cx, SMALL, command == SMALL);
                        bar.set_checked(cx, MEDIUM, command == MEDIUM);
                    }
                });
                self.say(ui, m::status_command(command as i64));
            }
            _ => self.say(ui, m::status_command(command as i64)),
        }
        true
    }

    /// What the program does with an event from this window. False if that's the end of it.
    pub fn handle(&mut self, ui: &mut Ui<B>, event: Event) -> bool {
        if self.answered(ui, &event) {
            return true;
        }
        match event {
            Event::CloseRequested => return false,
            Event::Command(command) => return self.command(ui, command),
            Event::TabSelected(id, index) if id == self.tabs => self.show_page(ui, index),
            // Going between pages from wherever the keyboard is, as a program with tabs has.
            Event::UnhandledKey { key: key @ (Key::PageDown | Key::PageUp), mods } if mods == Mods(Mods::CTRL) => {
                let count = ui.get(self.tabs).map_or(1, TabBar::len);
                let now = ui.get(self.tabs).map_or(0, TabBar::selected);
                let next = if key == Key::PageDown { now + 1 } else { now + count - 1 };
                self.show_page(ui, next % count);
                let name = ui.describe().into_iter().find(|i| i.id == self.tabs).map_or(String::new(), |i| i.name);
                self.say(ui, m::status_used(name));
            }
            Event::Activated(id) if id == self.alert => self.ask_alert(ui),
            Event::Activated(id) if id == self.question => self.ask_question(ui),
            Event::Activated(id) if id == self.form => self.ask_form(ui),
            Event::Activated(id) if id == self.open => self.open_files(ui),
            Event::Activated(id) => self.say_used(ui, id),
            Event::Changed(id) if id == self.editor => self.apply_edits(ui),
            Event::Changed(id) if id == self.volume => {
                let value = ui.get(self.volume).map_or(0, Slider::value);
                ui.update(self.done, |bar, _| bar.set_progress(value as u64, 100));
                self.say_value(ui, id);
            }
            Event::Changed(id) => self.say_value(ui, id),
            Event::RowChosen(id, row) if id == self.size || id == self.tool_size => {
                ui.update(self.size, |select, _| select.set_chosen(Some(row)));
                ui.update(self.tool_size, |select, _| select.set_chosen(Some(row)));
                self.say_value(ui, id);
            }
            Event::RowToggled(id, _) if id == self.list => {
                self.open_group = !self.open_group;
                let listed = rows(ui.intl(), self.open_group);
                ui.update(self.list, |list, cx| list.set_rows(cx, listed));
            }
            Event::RowChosen(id, _) | Event::RowActivated(id, _) if id == self.list => self.say_value(ui, id),
            Event::ContextMenu { id, x, y, .. } if id == self.list => {
                ui.update(self.list, |_, cx| open_context_menu(cx, row_menu(), x, y, false));
            }
            _ => {}
        }
        true
    }

    /// The button that opens an alert, a question and a form, for tests.
    pub fn asking_buttons(&self) -> [Id<Button>; 3] {
        [self.alert, self.question, self.form]
    }

    /// The controls that a test finds by handle, as they have no words of their own to find them by.
    pub fn parts(&self) -> [AnyId; 11] {
        [
            self.tool_undo.into(),
            self.tool_bold.into(),
            self.name.into(),
            self.size.into(),
            self.volume.into(),
            self.done.into(),
            self.busy.into(),
            self.picture.into(),
            self.more.into(),
            self.document.into(),
            self.ruler.into(),
        ]
    }

    /// Goes to a page, as the tab does.
    pub fn go_to(&mut self, ui: &mut Ui<B>, index: usize) {
        ui.invoke(self.tabs.into(), Action::Choose(index));
    }
}

/// The text of a block on the paper, all of which here is text.
fn words_of(block: &mut RichBlock) -> &mut String {
    match &mut block.content {
        RichContent::Text { text, .. } => text,
        // Nothing here puts a picture on the paper.
        _ => unreachable!(),
    }
}

/// Makes an edit to the blocks, and says where the caret goes.
fn apply_edit(blocks: &mut Vec<RichBlock>, edit: RichEdit) -> Place {
    let (from, to, typed) = match edit {
        RichEdit::Replace { from, to, text } => (from, to, Some(text)),
        RichEdit::Delete { from, to, .. } => (from, to, Some(String::new())),
        RichEdit::Break { from, to, .. } => (from, to, None),
    };
    let last = blocks.len().saturating_sub(1);
    let (first, end) = (from.block.min(last), to.block.min(last));
    // What's after the stretch joins what's before it.
    let tail = words_of(&mut blocks[end]);
    let after = String::from(&tail[to.byte.min(tail.len())..]);
    blocks.drain(first + 1..=end);
    let block = &mut blocks[first];
    let words = words_of(block);
    words.truncate(from.byte.min(words.len()));
    match typed {
        Some(typed) => {
            words.push_str(&typed);
            let byte = words.len();
            words.push_str(&after);
            Place { block: first, byte }
        }
        None => {
            let mut next = block.clone();
            *words_of(&mut next) = after;
            blocks.insert(first + 1, next);
            Place { block: first + 1, byte: 0 }
        }
    }
}
