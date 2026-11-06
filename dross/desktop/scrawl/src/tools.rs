//! The windows above the page, for choosing files, word count and spelling. Each is a `Ui` of its own, which the driver
//! holds and waits on. One is open at a time.
use super::*;
use oscar_ui::{
    FileChoice, FileDialog, FileEntry, Relation,
    widgets::{List, ListRow},
};

/// A window above the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolKind {
    Open,
    SaveAs,
    Picture,
    WordCount,
    Spelling,
}
impl ToolKind {
    pub fn title(self) -> Msg {
        match self {
            ToolKind::Open => m::open_title(),
            ToolKind::SaveAs => m::save_title(),
            ToolKind::Picture => m::picture_title(),
            ToolKind::WordCount => m::count_title(),
            ToolKind::Spelling => m::spell_title(),
        }
    }
    /// What it is to the page. Choosing a file holds up the page. The others work with it, and spelling is about the words
    /// under it, so it goes beside the page if there's room.
    pub fn relation(self) -> Relation {
        match self {
            ToolKind::Open | ToolKind::SaveAs | ToolKind::Picture => Relation::Modal,
            ToolKind::WordCount => Relation::Child,
            ToolKind::Spelling => Relation::Beside,
        }
    }
    /// Its window's size.
    pub fn size(self) -> (u32, u32) {
        match self {
            ToolKind::Open | ToolKind::SaveAs | ToolKind::Picture => (440, 320),
            ToolKind::WordCount => (260, 170),
            ToolKind::Spelling => (400, 270),
        }
    }
}

/// What pictures can be: what `oscar_image` decodes.
const PICTURES: &[&str] = &["png", "jpg", "jpeg"];

pub(crate) enum ToolWindow {
    Files(FileDialog, ToolKind),
    Count(CountWindow),
    Spelling(SpellingWindow),
}

pub(crate) struct CountWindow {
    pages: Id<Label>,
    paragraphs: Id<Label>,
    words: Id<Label>,
    characters: Id<Label>,
    selected: Id<Label>,
    close: Id<Button>,
}

pub(crate) struct SpellingWindow {
    word: Id<Label>,
    field: Id<TextArea>,
    list: Id<List>,
    replace: Id<Button>,
    skip: Id<Button>,
    skip_always: Id<Button>,
    add: Id<Button>,
    close: Id<Button>,
    found: Option<Found>,
    offered: Vec<String>,
}

/// The misspelled word being asked about, which edits on the page may have changed since.
struct Found {
    from: Place,
    to: Place,
    word: String,
}

fn count_row<B: Backend>(window: &mut Ui<B>, column: Id<Column>, name: Msg) -> Id<Label> {
    let row = window.add(column, Row::new().gap(8));
    let label = window.add(row, Label::new(name));
    window.set_flex(label, 1);
    window.add(row, Label::plain(""))
}

fn build_count<B: Backend>(window: &mut Ui<B>) -> CountWindow {
    let column = window.add(window.root(), Column::new().padding(12).gap(6));
    window.set_flex(column, 1);
    let pages = count_row(window, column, m::count_pages());
    let paragraphs = count_row(window, column, m::count_paragraphs());
    let words = count_row(window, column, m::count_words());
    let characters = count_row(window, column, m::count_characters());
    let selected = count_row(window, column, m::count_selected());
    let buttons = window.add(column, Row::new().at_end());
    let close = window.add(buttons, Button::new(m::close_window()).default().cancel());
    window.focus(close);
    CountWindow { pages, paragraphs, words, characters, selected, close }
}

fn build_spelling<B: Backend>(window: &mut Ui<B>) -> SpellingWindow {
    let row = window.add(window.root(), Row::new().padding(12).gap(12).align(Align::Stretch));
    window.set_flex(row, 1);
    let left = window.add(row, Column::new().gap(4));
    window.set_flex(left, 1);
    let word = window.add(left, Label::plain("").truncate(Truncate::End));
    window.add(left, Label::new(m::spell_replace_with()));
    let field = window.add(left, TextArea::field().label(m::spell_replace_with()));
    window.add(left, Label::new(m::spell_suggestions()));
    let frame = window.add(left, Frame::sunken().padding(1));
    window.set_flex(frame, 1);
    let scroll = window.add(frame, Scroll::new());
    let list = window.add(scroll, List::new());
    let right = window.add(row, Column::new().gap(4));
    window.set_min_size(right, 96, 0);
    let replace = window.add(right, Button::new(m::spell_replace()).default());
    let skip = window.add(right, Button::new(m::spell_skip()));
    let skip_always = window.add(right, Button::new(m::spell_skip_always()));
    let add = window.add(right, Button::new(m::spell_add()));
    let close = window.add(right, Button::new(m::close_window()).cancel());
    SpellingWindow { word, field, list, replace, skip, skip_always, add, close, found: None, offered: Vec::new() }
}

impl Scrawl {
    /// Opens the window a `Request::OpenTool` asked for, for the driver to hold and wait on. If the window server has no
    /// room for it, this says so or finds another way.
    pub fn open_tool<B: Backend>(&mut self, ui: &mut Ui<B>, tool: ToolKind) -> Option<Ui<B>> {
        let (width, height) = tool.size();
        let opened = ui.open_child(width, height, &tool.title(), tool.relation());
        let Ok(mut window) = opened else {
            self.tool_refused(ui, tool);
            return None;
        };
        self.fill_tool(ui, &mut window, tool);
        Some(window)
    }
    fn fill_tool<B: Backend>(&mut self, ui: &mut Ui<B>, window: &mut Ui<B>, tool: ToolKind) {
        self.tool = Some(match tool {
            ToolKind::Open => self.file_window(FileDialog::open(window), tool),
            ToolKind::SaveAs => {
                let new_name = ui.intl().format(&m::new_file_name());
                let path = self.path.as_deref().unwrap_or(&new_name);
                let name = path.rsplit('/').next().unwrap_or(path);
                let dialog = FileDialog::save(window, name, self.path.as_deref());
                self.file_window(dialog, tool)
            }
            ToolKind::Picture => {
                let dialog = FileDialog::open(window).only(PICTURES);
                self.file_window(dialog.action(window, m::insert_picture()), tool)
            }
            ToolKind::WordCount => ToolWindow::Count(build_count(window)),
            ToolKind::Spelling => {
                let mut spelling = build_spelling(window);
                let _ = window.frame();
                self.show_next_wrong(ui, window, &mut spelling, Place { block: 0, byte: 0 });
                ToolWindow::Spelling(spelling)
            }
        });
        self.tool_stale = true;
        self.sync_tool(ui, window);
    }
    /// Starts in the document's folder.
    fn file_window(&mut self, dialog: FileDialog, tool: ToolKind) -> ToolWindow {
        let path = self.path.as_deref().unwrap_or("").trim_start_matches('/');
        let folder = path.rsplit_once('/').map_or("", |(above, _)| above);
        self.requests.push(Request::ListFiles(String::from(folder)));
        ToolWindow::Files(dialog, tool)
    }
    /// Files can still be chosen by typing a path.
    fn tool_refused<B: Backend>(&mut self, ui: &mut Ui<B>, tool: ToolKind) {
        match tool {
            ToolKind::Open => self.guarded(ui, After::Prompt),
            ToolKind::SaveAs => self.ask_path(ui, Prompt::Save),
            ToolKind::Picture => self.ask_path(ui, Prompt::Picture),
            _ => self.say(ui, Some(m::no_room())),
        }
    }
    /// What a `Request::ListFiles` found, for the window asking.
    pub fn files_listed<B: Backend>(&mut self, window: &mut Ui<B>, folder: &str, entries: Vec<FileEntry>) {
        if let Some(ToolWindow::Files(dialog, _)) = &mut self.tool {
            dialog.show(window, folder, entries);
        }
    }
    /// Whether a window the driver holds should stay. It closes the window if not.
    pub fn tool_open(&self) -> bool {
        self.tool.is_some()
    }
    /// Brings what the tool's window shows up to date with the document. Call this before its `wait`, which paints it.
    pub fn sync_tool<B: Backend>(&mut self, ui: &Ui<B>, window: &mut Ui<B>) {
        if core::mem::take(&mut self.tool_stale)
            && let Some(ToolWindow::Count(count)) = &self.tool
        {
            let (pages, paragraphs, words, characters, selected) = self.counts(ui);
            window.update(count.pages, |l, _| l.set_plain(pages));
            window.update(count.paragraphs, |l, _| l.set_plain(paragraphs));
            window.update(count.words, |l, _| l.set_plain(words));
            window.update(count.characters, |l, _| l.set_plain(characters));
            window.update(count.selected, |l, _| l.set_plain(selected));
        }
    }
    /// What happened in the tool's window.
    pub fn handle_tool<B: Backend>(&mut self, ui: &mut Ui<B>, window: &mut Ui<B>, event: Event) {
        let Some(mut tool) = self.tool.take() else {
            return;
        };
        // The page goes on working with a tool, but not while a file's being chosen.
        if let Event::UnhandledKey { key: Key::Character(c), mods } = event
            && mods.shortcut()
            && !matches!(tool, ToolWindow::Files(..))
        {
            self.shortcut(ui, c, mods.has(Mods::SHIFT));
        }
        let close = match &mut tool {
            ToolWindow::Files(dialog, kind) => match dialog.handle(window, &event) {
                Some(FileChoice::List(folder)) => {
                    self.requests.push(Request::ListFiles(folder));
                    false
                }
                Some(FileChoice::Chosen(path)) => {
                    match kind {
                        ToolKind::SaveAs => self.save_to(path),
                        ToolKind::Picture => self.add_picture(path),
                        _ => {
                            self.chosen = Some(path);
                            self.guarded(ui, After::OpenChosen);
                        }
                    }
                    true
                }
                Some(FileChoice::Cancel) => true,
                None => false,
            },
            ToolWindow::Count(count) => matches!(event, Event::Activated(id) if id == count.close),
            ToolWindow::Spelling(spelling) => {
                self.spelling_event(ui, window, spelling, &event);
                matches!(event, Event::Activated(id) if id == spelling.close)
            }
        };
        // A shortcut there that asks for another window replaces this one when the driver opens it.
        if !close && event != Event::CloseRequested {
            self.tool = Some(tool);
        }
    }

    /// The document's pages, paragraphs, words and characters, and the words selected.
    fn counts<B: Backend>(&self, ui: &Ui<B>) -> (String, String, String, String, String) {
        let (mut paragraphs, mut characters) = (0, 0);
        for block in &self.model.doc().blocks {
            let text = block.text();
            if matches!(block.kind, Kind::Paragraph | Kind::Heading(_) | Kind::Code) && !text.is_empty() {
                paragraphs += 1;
                characters += text.chars().count();
            }
        }
        let (pages, selected) = ui.get(self.page).map_or((1, 0), |editor| (editor.pages(), clean::words(&editor.selected_text()).len()));
        (pages.to_string(), paragraphs.to_string(), self.words.to_string(), characters.to_string(), selected.to_string())
    }

    fn spelling_event<B: Backend>(&mut self, ui: &mut Ui<B>, window: &mut Ui<B>, spelling: &mut SpellingWindow, event: &Event) {
        match *event {
            Event::RowChosen(id, row) if id == spelling.list => {
                if let Some(choice) = spelling.offered.get(row) {
                    window.update(spelling.field, |f, cx| f.set_text(cx, choice));
                }
            }
            Event::Submitted(id) if id == spelling.field => self.spelling_replace(ui, window, spelling),
            Event::RowActivated(id, _) if id == spelling.list => self.spelling_replace(ui, window, spelling),
            Event::Activated(id) if id == spelling.replace => self.spelling_replace(ui, window, spelling),
            Event::Activated(id) if id == spelling.skip => {
                let after = spelling.found.as_ref().map(|found| self.place_after(found));
                if let Some(after) = after {
                    self.show_next_wrong(ui, window, spelling, after);
                }
            }
            Event::Activated(id) if id == spelling.skip_always => {
                if let Some(found) = &spelling.found {
                    self.dictionary.ignore(&found.word);
                    let from = found.from;
                    self.analysis.clear();
                    self.refresh(ui);
                    self.show_next_wrong(ui, window, spelling, from);
                }
            }
            Event::Activated(id) if id == spelling.add => {
                if let Some(found) = &spelling.found {
                    self.dictionary.add(&found.word);
                    let from = found.from;
                    self.analysis.clear();
                    self.requests.push(Request::SaveWords(self.dictionary.own_text()));
                    self.refresh(ui);
                    self.show_next_wrong(ui, window, spelling, from);
                }
            }
            _ => {}
        }
    }

    /// Whether the word asked about is still where it was: the user may have edited the page since.
    fn still_there(&self, found: &Found) -> bool {
        let block = self.model.doc().blocks.get(found.from.block);
        block.is_some_and(|b| b.text().get(found.from.byte..found.to.byte) == Some(found.word.as_str()))
    }
    /// Where to look next: past the word, or from where it was if it has moved.
    fn place_after(&self, found: &Found) -> Place {
        if self.still_there(found) { found.to } else { found.from }
    }

    fn spelling_replace<B: Backend>(&mut self, ui: &mut Ui<B>, window: &mut Ui<B>, spelling: &mut SpellingWindow) {
        let Some(found) = &spelling.found else {
            return;
        };
        let mut after = self.place_after(found);
        let choice = window.get(spelling.field).map_or(String::new(), |f| f.text());
        if self.still_there(found) && !choice.is_empty() && choice != found.word {
            let selection = self.model.replace(found.from, found.to, &choice, None);
            self.changed_text(ui, selection);
            after = selection.1;
        }
        self.show_next_wrong(ui, window, spelling, after);
    }

    /// Selects the next misspelled word at or after `after` on the page and asks about it, or says there are none.
    fn show_next_wrong<B: Backend>(&mut self, ui: &mut Ui<B>, window: &mut Ui<B>, spelling: &mut SpellingWindow, after: Place) {
        let wrong = self.wrong_after(after);
        let found = wrong.and_then(|(from, to)| {
            let text = self.model.doc().blocks.get(from.block)?.text();
            Some(Found { from, to, word: String::from(text.get(from.byte..to.byte)?) })
        });
        spelling.offered = found.as_ref().map_or(Vec::new(), |f| self.dictionary.suggest(&f.word));
        let first = spelling.offered.first().cloned();
        let rows = spelling.offered.iter().map(|choice| ListRow::item(choice.clone(), choice.clone())).collect();
        window.update(spelling.list, |list, cx| {
            list.set_rows(cx, rows);
            match &first {
                Some(first) => list.select_key(first),
                None => list.clear_selection(),
            }
        });
        let start = first.or_else(|| found.as_ref().map(|f| f.word.clone())).unwrap_or_default();
        window.update(spelling.field, |f, cx| {
            f.set_text(cx, &start);
            f.select_all(cx);
        });
        let some = found.is_some();
        window.set_enabled(spelling.field, some);
        for button in [spelling.replace, spelling.skip, spelling.skip_always, spelling.add] {
            window.set_enabled(button, some);
        }
        let loaded = self.dictionary.is_loaded();
        match &found {
            Some(f) => {
                let word = m::spell_not_found(f.word.as_str());
                window.update(spelling.word, |l, _| l.set_message(word));
                window.focus(spelling.field);
                let (from, to) = (f.from, f.to);
                self.select_on_page(ui, from, to);
            }
            None => {
                let message = if loaded { m::spell_done() } else { m::no_word_list() };
                window.update(spelling.word, |l, _| l.set_message(message));
                window.focus(spelling.close);
            }
        }
        spelling.found = found;
    }
}
