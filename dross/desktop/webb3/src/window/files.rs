//! The Files section: PARITY.md section 2.9. The files agents shared, with a search and a type to narrow them, and the page of
//! the one open beside them: what's known of it, and what can be shown here. There's no browser, so text, Markdown, PNG and
//! JPEG show, and anything else is for downloading.
use alloc::{string::{String, ToString}, sync::Arc, vec::Vec};
use super::{QUIET, Shared, list::Row, saves::{SaveWanted, Saves}};
use crate::{
    api::SharedFile,
    endpoints::{Answer, Api},
    files::{MAX_TEXT, Preview, merge, preview_of, type_of},
    m, markdown,
    net::{News, Request, file_picture_key},
    route::Route,
    rules, transcript, words,
};
use oscar_text::{Truncate, clean};
use oscar_ui::{
    Backend, Event, FileEntry, Id, Key, Mods, Msg, Ui,
    widgets::{Activated, Align, Block, Button, Column, Document, Frame, Grid, Image, Label, List, ListRow, MenuEntry, MenuItem, Picture, Row as Line, Scroll, Section, Select, Stack, TextArea, open_context_menu},
};

/// A type to narrow the list to: the server's word, and ours.
type Kind = (&'static str, fn() -> Msg);
const KINDS: [Kind; 8] = [
    ("", m::files_all_types),
    ("image", m::files_images),
    ("video", m::files_video),
    ("audio", m::files_audio),
    ("document", m::files_documents),
    ("text", m::files_text),
    ("archive", m::files_archives),
    ("other", m::files_other),
];
/// How long after typing to search, in nanoseconds.
const SEARCH_AFTER: u64 = 200_000_000;
/// How often the list says afresh how old things are.
const AGES_EVERY: u64 = 30_000_000_000;
const MORE: &str = "load more";
const TRY_AGAIN: &str = "try again";
const COPY_LINK: u32 = 0x4641;
const DOWNLOAD: u32 = 0x4642;
const KIND_WIDTH: (u32, u32) = (90, 140);
/// How much of a note shows: what's left of the page is for the file.
const MAX_NOTE: usize = 600;
/// How wide text gets, however wide the window.
const MAX_LINE: u32 = 780;

/// What the list is of.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Scope {
    query: String,
    kind: String,
}

/// Where a file's text or picture has got to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shown {
    /// Its details haven't come, so what can be shown isn't known.
    Nothing,
    Asked,
    Ready,
}

pub(super) struct Files {
    tools: Id<Line>,
    search: Id<TextArea>,
    search_focused: bool,
    kind: Id<Select>,
    title: Id<Label>,
    download: Id<Button>,
    copy_link: Id<Button>,
    details: Id<Grid>,
    size: Id<Label>,
    file_type: Id<Label>,
    by: Id<Label>,
    by_task: Id<Button>,
    machine: (Id<Label>, Id<Label>),
    when: Id<Label>,
    note: (Id<Label>, Id<Label>),
    said: Id<Label>,
    retry: Id<Button>,
    frame: Id<Frame>,
    scroll: Id<Scroll>,
    words: Id<Document>,
    picture: Id<Image>,

    list: Vec<SharedFile>,
    more: bool,
    /// The last load failed, and whether anything has loaded at all.
    failed: bool,
    loaded: bool,
    /// What the list holds, what's on its way and whether another is wanted after it.
    listed: Scope,
    asked: Option<Scope>,
    again: bool,
    loading_more: Option<Scope>,
    search_at: Option<u64>,
    ages_at: Option<u64>,
    showing: bool,

    open: Option<String>,
    file: Option<SharedFile>,
    shown: Shown,
    /// Which file's row the menu is for.
    menu_file: Option<SharedFile>,
    saves: Saves,
}

fn row_of<B: Backend>(ui: &mut Ui<B>, grid: Id<Grid>, name: Msg) -> (Id<Label>, Id<Label>) {
    let name = ui.add(grid, Label::new(name).color(QUIET));
    (name, ui.add(grid, Label::plain("")))
}

impl Files {
    /// Whether links here open this section. Until then they're copied.
    pub(super) const READY: bool = true;

    /// Adds the section's page and its controls above the list, and how saving files goes along the bottom of `under`.
    pub(super) fn build<B: Backend>(ui: &mut Ui<B>, pages: Id<Stack>, above: Id<Line>, under: Id<Column>) -> Self {
        let search = ui.add(above, TextArea::field().label(m::files_search()).placeholder(m::files_search()));
        ui.set_flex(search, 1);
        ui.report_focus(search);
        let kinds = KINDS.iter().map(|(_, word)| ui.intl().format(&word())).collect();
        let kind = ui.add(above, Select::new(m::files_kind(), kinds).width_between(KIND_WIDTH.0, KIND_WIDTH.1));
        ui.update(kind, |select, _| select.set_chosen(Some(0)));
        ui.set_visible(above, false);

        let page = ui.add(pages, Column::new().gap(6));
        let top = ui.add(page, Line::new().gap(4).align(Align::Center));
        let title = ui.add(top, Label::plain("").truncate(Truncate::End));
        ui.set_flex(title, 1);
        let download = ui.add(top, Button::new(m::files_download()));
        let copy_link = ui.add(top, Button::new(m::copy_link()));
        let details = ui.add(page, Grid::new(2).gap(4));
        let size = row_of(ui, details, m::files_size()).1;
        let file_type = row_of(ui, details, m::files_type()).1;
        ui.add(details, Label::new(m::files_shared_by()).color(QUIET));
        // One or the other, as what's hidden takes no cell.
        let by = ui.add(details, Label::plain(""));
        let by_task = ui.add(details, Button::plain("").link());
        let machine = row_of(ui, details, m::files_machine());
        let when = row_of(ui, details, m::files_shared()).1;
        let note = row_of(ui, details, m::files_note());
        let said = ui.add(page, Label::plain("").color(QUIET));
        let retry = ui.add(page, Button::new(m::files_try_again()));
        ui.set_visible(retry, false);
        let frame = ui.add(page, Frame::sunken());
        ui.set_flex(frame, 1);
        let holder = ui.add(frame, Column::new());
        ui.set_flex(holder, 1);
        let scroll = ui.add(holder, Scroll::new());
        ui.set_flex(scroll, 1);
        let words = ui.add(scroll, Document::new().most_width(MAX_LINE));
        let picture = ui.add(holder, Image::new(m::picture()));
        ui.set_flex(picture, 1);
        ui.set_visible(frame, false);
        Self {
            tools: above,
            search,
            search_focused: false,
            kind,
            title,
            download,
            copy_link,
            details,
            size,
            file_type,
            by,
            by_task,
            machine,
            when,
            note,
            said,
            retry,
            frame,
            scroll,
            words,
            picture,
            list: Vec::new(),
            more: false,
            failed: false,
            loaded: false,
            listed: Scope::default(),
            asked: None,
            again: false,
            loading_more: None,
            search_at: None,
            ages_at: None,
            showing: false,
            open: None,
            file: None,
            shown: Shown::Nothing,
            menu_file: None,
            saves: Saves::build(ui, under),
        }
    }

    fn scope<B: Backend>(&self, ui: &Ui<B>) -> Scope {
        let query = ui.get(self.search).map_or(String::new(), |search| search.text().trim().to_string());
        let chosen = ui.get(self.kind).and_then(Select::chosen).unwrap_or(0);
        Scope { query, kind: KINDS.get(chosen).map_or("", |(kind, _)| *kind).to_string() }
    }

    /// Reads the newest page. One at a time.
    fn load<B: Backend>(&mut self, ui: &Ui<B>, shared: &mut Shared) {
        if self.asked.is_some() {
            self.again = true;
            return;
        }
        let scope = self.scope(ui);
        shared.ask(Request::Api(Api::Files { query: scope.query.clone(), kind: scope.kind.clone(), before: None, limit: None }));
        self.asked = Some(scope);
    }

    fn load_more<B: Backend>(&mut self, ui: &Ui<B>, shared: &mut Shared) {
        let Some(last) = self.list.last().filter(|_| self.loading_more.is_none()) else { return };
        let scope = self.scope(ui);
        shared.ask(Request::Api(Api::Files { query: scope.query.clone(), kind: scope.kind.clone(), before: Some(last.id.clone()), limit: None }));
        self.loading_more = Some(scope);
        shared.list_stale = true;
    }

    /// This section's page has come on show, or another's has.
    pub(super) fn set_showing<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, showing: bool) {
        if showing == self.showing {
            return;
        }
        self.showing = showing;
        ui.set_visible(self.tools, showing);
        self.ages_at = showing.then(|| ui.backend().now().saturating_add(AGES_EVERY));
        if showing {
            self.load(ui, shared);
        } else {
            self.search_at = None;
        }
    }

    /// `route` has become the place on show.
    pub(super) fn show<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, route: &Route) {
        let Route::Files(id) = route else { return };
        if self.open == *id {
            return;
        }
        self.open = id.clone();
        self.file = id.as_ref().and_then(|id| self.list.iter().find(|file| file.id == *id)).cloned();
        self.shown = Shown::Nothing;
        ui.set_visible(self.frame, false);
        ui.update(self.words, |words, _| words.set_sections(Vec::new()));
        ui.update(self.picture, |picture, _| picture.set_picture(None));
        ui.update(self.scroll, |scroll, cx| scroll.scroll_to(cx, 0));
        let Some(id) = id else { return };
        shared.ask(Request::Api(Api::File(id.clone())));
        self.say(ui, m::files_loading());
        self.render(ui, shared);
    }

    fn say<B: Backend>(&self, ui: &mut Ui<B>, words: Msg) {
        ui.update(self.said, |said, _| said.set_message(words));
        ui.set_visible(self.said, true);
    }

    /// Fills the page from what's known of the file, and asks for what can be shown of it.
    fn render<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let known = self.file.clone();
        ui.set_visible(self.details, known.is_some());
        ui.set_visible(self.download, known.is_some());
        ui.set_visible(self.copy_link, self.open.is_some());
        ui.set_visible(self.retry, false);
        let Some(file) = known else {
            ui.update(self.title, |title, _| title.set_plain(""));
            ui.set_visible(self.frame, false);
            return;
        };
        let name = clean::identifier(&file.name).into_owned();
        ui.update(self.title, |title, _| {
            title.set_tooltip(name.clone());
            title.set_plain(name);
        });
        let intl = ui.intl();
        let size = intl.format(&words::file_size(intl, u64::try_from(file.bytes).unwrap_or(0)));
        let kind = type_word(ui, &file);
        ui.update(self.size, |label, _| label.set_plain(size));
        ui.update(self.file_type, |label, _| label.set_plain(kind));
        let uploader = clean::identifier(&file.uploader).into_owned();
        let task = file.session_id.is_some();
        ui.set_visible(self.by, !task);
        ui.set_visible(self.by_task, task);
        ui.update(self.by, |label, _| label.set_plain(uploader.clone()));
        ui.update(self.by_task, |button, _| button.set_plain(uploader));
        let machine = file.machine.as_deref().filter(|machine| !machine.is_empty()).map(|machine| clean::identifier(machine).into_owned());
        ui.set_visible(self.machine.0, machine.is_some());
        ui.set_visible(self.machine.1, machine.is_some());
        ui.update(self.machine.1, |label, _| label.set_plain(machine.unwrap_or_default()));
        ui.update(self.when, |label, _| label.set_plain(transcript::full_date(file.created_at)));
        let note = file.note.as_deref().filter(|note| !note.trim().is_empty());
        ui.set_visible(self.note.0, note.is_some());
        ui.set_visible(self.note.1, note.is_some());
        let note = note.unwrap_or("");
        let shown = clean::display(&note[..note.floor_char_boundary(MAX_NOTE)]).into_owned();
        ui.update(self.note.1, |label, _| label.set_plain(shown));
        if self.shown == Shown::Nothing {
            self.start_preview(ui, shared, &file);
        }
    }

    /// Asks for what can be shown of a file, whose details have come.
    fn start_preview<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, file: &SharedFile) {
        self.shown = Shown::Asked;
        let bytes = usize::try_from(file.bytes).unwrap_or(usize::MAX);
        match preview_of(file) {
            Preview::None => {
                self.shown = Shown::Ready;
                self.say(ui, m::files_no_preview());
                ui.set_visible(self.frame, false);
            }
            Preview::Picture => {
                self.say(ui, m::files_loading_preview());
                shared.ask(Request::FilePicture(file.id.clone()));
            }
            Preview::Text | Preview::Markdown => {
                self.say(ui, m::files_loading_preview());
                shared.ask(Request::FileStart { id: file.id.clone(), limit: (bytes > MAX_TEXT).then_some(MAX_TEXT) });
            }
        }
    }

    /// The start of the file open, which is cut off if there's more.
    fn show_text<B: Backend>(&mut self, ui: &mut Ui<B>, bytes: Vec<u8>) {
        let Some(file) = self.file.clone() else { return };
        self.shown = Shown::Ready;
        let more = usize::try_from(file.bytes).unwrap_or(usize::MAX) > bytes.len();
        let Some(text) = text_of(bytes, more) else {
            self.say(ui, m::files_cant_preview());
            ui.set_visible(self.frame, false);
            return;
        };
        let blocks = match preview_of(&file) {
            Preview::Markdown => markdown::blocks(&text),
            _ => text_blocks(&text),
        };
        ui.update(self.words, |words, _| words.set_sections(vec![Section { key: String::from("file"), blocks }]));
        ui.update(self.scroll, |scroll, cx| scroll.scroll_to(cx, 0));
        ui.set_visible(self.scroll, true);
        ui.set_visible(self.picture, false);
        ui.set_visible(self.frame, true);
        if more {
            let intl = ui.intl();
            let size = intl.format(&words::file_size(intl, text.len() as u64));
            self.say(ui, m::files_first_part(size.as_str()));
        } else {
            ui.set_visible(self.said, false);
        }
    }

    /// A picture came for something, or won't.
    pub(super) fn picture_arrived<B: Backend>(&mut self, ui: &mut Ui<B>, key: &str, picture: &Option<Arc<Picture>>) {
        if self.open.as_deref().is_none_or(|open| file_picture_key(open) != key) {
            return;
        }
        self.shown = Shown::Ready;
        match picture {
            Some(picture) => {
                ui.update(self.picture, |image, _| image.set_picture(Some(picture.clone())));
                ui.set_visible(self.scroll, false);
                ui.set_visible(self.picture, true);
                ui.set_visible(self.frame, true);
                ui.set_visible(self.said, false);
            }
            None => {
                self.say(ui, m::files_cant_preview());
                ui.set_visible(self.frame, false);
            }
        }
    }

    pub(super) fn news<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, news: &News) {
        self.saves.news(ui, news);
        match news {
            News::Stale | News::File if self.showing => self.load(ui, shared),
            News::Answer(Answer::Files { list, first: true }) => {
                let asked = self.asked.take().unwrap_or_default();
                let current = self.scope(ui);
                if asked == current {
                    let fresh = if self.listed == asked && self.loaded { merge(&self.list, self.more, list.clone()) } else { list.clone() };
                    self.list = fresh.files;
                    self.more = fresh.more;
                    self.failed = false;
                    self.loaded = true;
                    self.listed = asked;
                    shared.list_stale = true;
                }
                if core::mem::take(&mut self.again) {
                    self.load(ui, shared);
                }
            }
            News::Answer(Answer::Files { list, first: false }) => {
                let asked = self.loading_more.take();
                if asked.as_ref() == Some(&self.listed) && asked.as_ref() == Some(&self.scope(ui)) {
                    for file in &list.files {
                        if !self.list.iter().any(|known| known.id == file.id) {
                            self.list.push(file.clone());
                        }
                    }
                    self.more = list.more;
                    self.failed = false;
                }
                shared.list_stale = true;
            }
            News::ApiFailed { call: Api::Files { before: None, .. }, .. } => {
                let asked = self.asked.take().unwrap_or_default();
                let current = self.scope(ui);
                if asked == current {
                    self.failed = true;
                    if self.listed != asked {
                        self.list.clear();
                        self.more = false;
                        self.listed = asked;
                    }
                    shared.list_stale = true;
                }
                if core::mem::take(&mut self.again) {
                    self.load(ui, shared);
                }
            }
            News::ApiFailed { call: Api::Files { .. }, .. } => {
                self.loading_more = None;
                self.failed = true;
                shared.list_stale = true;
            }
            News::Answer(Answer::File(file)) if self.open.as_deref() == Some(file.id.as_str()) => {
                self.file = Some(file.clone());
                self.render(ui, shared);
            }
            News::ApiFailed { call: Api::File(id), status, .. } if self.open.as_deref() == Some(id.as_str()) => {
                if *status == Some(404) {
                    self.open = None;
                    self.file = None;
                    shared.say(ui, m::files_gone());
                    shared.close_detail(Route::Files(None));
                } else if self.file.is_none() {
                    self.say(ui, m::files_load_failed());
                    ui.set_visible(self.retry, true);
                }
            }
            News::FileStart { id, bytes } if self.open.as_deref() == Some(id.as_str()) => match bytes {
                Some(bytes) => self.show_text(ui, bytes.clone()),
                None => {
                    self.shown = Shown::Ready;
                    self.say(ui, m::files_cant_preview());
                    ui.set_visible(self.frame, false);
                }
            },
            _ => {}
        }
    }

    /// Whether the event was this section's.
    pub(super) fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        if self.saves.handle(ui, shared, event) {
            return true;
        }
        match event {
            Event::Changed(id) if id == self.search => self.search_at = Some(ui.backend().now().saturating_add(SEARCH_AFTER)),
            Event::FocusChanged(id, focused) if id == self.search => self.search_focused = focused,
            Event::UnhandledKey { key: Key::Escape, .. } if self.search_focused && ui.get(self.search).is_some_and(|search| !search.text().is_empty()) => {
                ui.update(self.search, |search, cx| search.set_text(cx, ""));
                self.search_at = None;
                self.load(ui, shared);
            }
            Event::UnhandledKey { key: Key::Character('f' | 'F'), mods } if mods.shortcut() && self.showing => ui.focus(self.search),
            Event::RowChosen(id, row) if id == self.kind => {
                ui.update(self.kind, |select, _| select.set_chosen(Some(row)));
                self.load(ui, shared);
            }
            Event::RowActivated(id, row) if id == shared.list && self.showing => match ui.get(shared.list).and_then(|list| list.key_of(row)) {
                Some(MORE) => self.load_more(ui, shared),
                Some(TRY_AGAIN) => self.load(ui, shared),
                _ => return false,
            },
            Event::ContextMenu { id, row: Some(row), x, y } if id == shared.list && self.showing => self.open_menu(ui, shared, row, x, y, false),
            Event::UnhandledKey { key: Key::Menu, .. } if self.showing => self.open_selected_menu(ui, shared),
            Event::UnhandledKey { key: Key::Function(10), mods } if self.showing && mods.has(Mods::SHIFT) => self.open_selected_menu(ui, shared),
            Event::Command(COPY_LINK) => {
                if let Some(file) = self.menu_file.take() {
                    self.copy_link(ui, shared, &file.id);
                }
            }
            Event::Command(DOWNLOAD) => {
                if let Some(file) = self.menu_file.take() {
                    shared.save(SaveWanted::file(&file));
                }
            }
            Event::Activated(id) if id == self.download => {
                if let Some(file) = &self.file {
                    shared.save(SaveWanted::file(file));
                }
            }
            Event::Activated(id) if id == self.copy_link => {
                if let Some(open) = self.open.clone() {
                    self.copy_link(ui, shared, &open);
                }
            }
            Event::Activated(id) if id == self.by_task => {
                if let Some(task) = self.file.as_ref().and_then(|file| file.session_id.clone()) {
                    shared.go_to(Route::task(&task));
                }
            }
            Event::Activated(id) if id == self.retry => {
                if let Some(open) = self.open.clone() {
                    ui.set_visible(self.retry, false);
                    self.say(ui, m::files_loading());
                    shared.ask(Request::Api(Api::File(open)));
                }
            }
            Event::Activated(id) if id == self.words => {
                if let Some(Activated::Link(url)) = ui.update(self.words, |words, _| words.take_activated()).flatten() {
                    shared.follow(ui, self.words, &url);
                }
            }
            Event::UnhandledKey { key: Key::PageUp, .. } if self.showing && self.open.is_some() => ui.update(self.scroll, |scroll, cx| scroll.page(cx, -1)).unwrap_or(()),
            Event::UnhandledKey { key: Key::PageDown, .. } if self.showing && self.open.is_some() => ui.update(self.scroll, |scroll, cx| scroll.page(cx, 1)).unwrap_or(()),
            _ => return false,
        }
        true
    }

    fn copy_link<B: Backend>(&self, ui: &mut Ui<B>, shared: &Shared, id: &str) {
        let link = format!("{}{}", shared.origin, Route::Files(Some(id.to_string())).to_hash());
        ui.update(self.title, |_, cx| cx.set_clipboard(&link));
        shared.say(ui, m::link_copied());
    }

    /// The keyboard's way to a row's menu: the row selected, just below where its text starts.
    fn open_selected_menu<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &Shared) {
        let Some(row) = ui.get(shared.list).and_then(List::selected) else { return };
        let Some(info) = ui.describe().into_iter().find(|info| info.id == shared.list) else { return };
        let Some(place) = info.items.get(row).map(|item| item.rect) else { return };
        self.open_menu(ui, shared, row, place.x - info.rect.x + 12, place.y - info.rect.y + place.h as i32, true);
    }

    fn open_menu<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &Shared, row: usize, x: i32, y: i32, by_keyboard: bool) {
        let key = ui.get(shared.list).and_then(|list| list.key_of(row)).map(String::from);
        let file = key.and_then(|key| self.list.iter().find(|file| Route::Files(Some(file.id.clone())).to_hash() == key).cloned());
        let Some(file) = file else { return };
        self.menu_file = Some(file);
        let entries = vec![MenuEntry::Item(MenuItem::new(m::files_download(), DOWNLOAD)), MenuEntry::Item(MenuItem::new(m::copy_link(), COPY_LINK))];
        ui.update(shared.list, |_, cx| open_context_menu(cx, entries, x, y, by_keyboard));
    }

    /// What the list beside the page shows for this route.
    pub(super) fn rows<B: Backend>(&self, ui: &Ui<B>, shared: &Shared) -> Vec<Row> {
        let intl = ui.intl();
        let word = |message: Msg| intl.format(&message);
        let mut rows = Vec::with_capacity(self.list.len() + 2);
        if self.failed {
            rows.push(Row::message(word(m::files_failed())));
            rows.push(Row::of(ListRow::action(TRY_AGAIN, word(m::files_try_again())), None));
        } else if self.list.is_empty() && self.loaded {
            let filtered = !self.listed.query.is_empty() || !self.listed.kind.is_empty();
            rows.push(Row::message(word(if filtered { m::files_no_match() } else { m::files_empty() })));
        } else if !self.loaded {
            rows.push(Row::message(word(m::files_loading())));
        }
        for file in &self.list {
            let detail = word(m::files_row_detail(
                intl.format(&words::file_size(intl, u64::try_from(file.bytes).unwrap_or(0))).as_str(),
                type_word(ui, file).as_str(),
                clean::identifier(&file.uploader).as_ref(),
            ));
            let age = rules::age(Some(file.created_at), shared.now()).map_or(String::new(), |age| intl.format(&words::age(age)));
            let name = clean::identifier(&file.name).into_owned();
            let mut row = Row::item(name.clone(), detail, Route::Files(Some(file.id.clone()))).trailing(age);
            row.shown.tooltip = name;
            rows.push(row);
        }
        if self.more {
            let words = if self.loading_more.is_some() { m::files_loading() } else { m::files_load_more() };
            rows.push(Row::of(ListRow::action(MORE, word(words)), None));
        }
        rows
    }

    /// The window's title while a file is open.
    pub(super) fn title_words(&self) -> Option<String> {
        self.file.as_ref().map(|file| clean::identifier(&file.name).into_owned())
    }

    /// When `tick` should run, on the backend's clock.
    pub(super) fn wake_at(&self) -> Option<u64> {
        [self.search_at, self.ages_at, self.saves.wake_at()].into_iter().flatten().min()
    }

    pub(super) fn tick<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, now: u64) {
        self.saves.tick(ui, now);
        if self.search_at.is_some_and(|at| at <= now) {
            self.search_at = None;
            self.load(ui, shared);
        }
        if self.ages_at.is_some_and(|at| at <= now) {
            self.ages_at = Some(now.saturating_add(AGES_EVERY));
            shared.list_stale = true;
        }
    }

    // The window that chooses where to save, for `App`.

    pub(super) fn open_save_window<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) -> Option<Ui<B>> {
        self.saves.open_window(ui, shared)
    }
    pub(super) fn save_window_open(&self) -> bool {
        self.saves.window_open()
    }
    pub(super) fn listed(&mut self, folder: &str, entries: &[FileEntry]) {
        self.saves.listed(folder, entries);
    }
    pub(super) fn sync_save_window<B: Backend>(&mut self, window: &mut Ui<B>) {
        self.saves.sync_window(window);
    }
    pub(super) fn save_window_event<B: Backend>(&mut self, ui: &mut Ui<B>, window: &mut Ui<B>, shared: &mut Shared, event: &Event) -> bool {
        self.saves.window_event(ui, window, shared, event)
    }
}

/// What's said of a file's type: its extension if it has a short one.
fn type_word<B: Backend>(ui: &Ui<B>, file: &SharedFile) -> String {
    type_of(file).unwrap_or_else(|| ui.intl().format(&words::file_kind(&file.kind)))
}

/// Text from a file, if that's what it is. A file cut off may have lost the end of its last character.
fn text_of(bytes: Vec<u8>, cut_off: bool) -> Option<String> {
    match String::from_utf8(bytes) {
        Ok(text) => Some(text),
        Err(error) if cut_off && error.utf8_error().error_len().is_none() => {
            let valid = error.utf8_error().valid_up_to();
            let mut bytes = error.into_bytes();
            bytes.truncate(valid);
            String::from_utf8(bytes).ok()
        }
        Err(_) => None,
    }
}

/// A text file, a block for each line. A line longer than can be laid out is cut.
fn text_blocks(text: &str) -> Vec<Block> {
    const MAX_LINE_BYTES: usize = 16 << 10;
    text.lines()
        .map(|line| {
            let line = &line[..line.floor_char_boundary(MAX_LINE_BYTES)];
            Block { text: clean::block(line).into_owned(), mono: true, ..Block::default() }
        })
        .collect()
}
