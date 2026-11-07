//! Notes, under Webb: its list, and the page of the one open beside it, to read and to edit. PARITY.md section 3.5.
use alloc::{collections::BTreeMap, string::{String, ToString}, vec::Vec};
use super::{QUIET, Shared, list::Row as ListEntry};
use crate::{
    api::Note,
    endpoints::{Answer, Api},
    m, markdown,
    net::{News, Request},
    route::Route,
    rules,
    webb_rules::{NoteDrafts, note_draft_from_text, note_draft_to_text, note_matches},
    words,
};
use oscar_text::Truncate;
use oscar_ui::{
    Answer as Said, Backend, Dialog, Event, Id, Key, OpenDialog, Ui,
    widgets::{Activated, Button, Column, Document, Frame, Label, ListRow, Row, Scroll, Section, Stack, TextArea},
};

/// The most a note holds, as the server has it.
const NOTE_MAX: usize = 100_000;
/// The most of a draft that's kept between runs, which a `Store` holds whole. Past this it's kept only while this runs: a
/// part of a note, saved over the note, would lose the rest of it.
const MAX_KEPT: usize = 60_000;
/// How wide a note gets, however wide the window.
const MAX_LINE: u32 = 780;

fn draft_key(path: &str) -> String {
    format!("note:{path}")
}

pub(super) struct Notes {
    above_list: Id<Row>,
    filter: Id<TextArea>,
    filter_focused: bool,
    new: Id<Button>,
    title: Id<Label>,
    meta: Id<Label>,
    reading: Id<Frame>,
    scroll: Id<Scroll>,
    words: Id<Document>,
    editor: Id<TextArea>,
    edit: Id<Button>,
    save: Id<Button>,
    cancel: Id<Button>,
    list: Vec<Note>,
    loaded: bool,
    /// Why the list couldn't be had, if it couldn't.
    failed: Option<String>,
    /// A list is on its way, and whether another is wanted after it.
    loading: bool,
    again: bool,
    /// Whether this section is the one on show.
    showing: bool,
    /// The note open, by its path, and what's known of it.
    open: Option<String>,
    note: Option<Note>,
    drafts: NoteDrafts,
    /// The note whose draft is in the editor, which is what the user sees: nothing else changes it.
    editing: Option<String>,
    /// What's on its way to being saved, by path.
    saving: BTreeMap<String, String>,
    asking: Option<(OpenDialog, Id<TextArea>)>,
}

impl Notes {
    pub(super) fn build<B: Backend>(ui: &mut Ui<B>, pages: Id<Stack>, above_list: Id<Column>) -> Self {
        let row = ui.add(above_list, Row::new().gap(4));
        let filter = ui.add(row, TextArea::field().label(m::notes_filter()).placeholder(m::notes_filter()));
        ui.set_flex(filter, 1);
        ui.report_focus(filter);
        let new = ui.add(row, Button::new(m::notes_new()));
        ui.set_visible(row, false);

        let page = ui.add(pages, Column::new().gap(6));
        let title = ui.add(page, Label::plain("").truncate(Truncate::End));
        let meta = ui.add(page, Label::plain("").truncate(Truncate::End).color(QUIET));
        let reading = ui.add(page, Frame::sunken());
        ui.set_flex(reading, 1);
        let scroll = ui.add(reading, Scroll::new());
        let words = ui.add(scroll, Document::new().most_width(MAX_LINE));
        let editor = ui.add(page, TextArea::document().label(m::notes_editor()).max_bytes(NOTE_MAX));
        ui.set_flex(editor, 1);
        ui.set_visible(editor, false);
        let buttons = ui.add(page, Row::new().gap(4));
        let edit = ui.add(buttons, Button::new(m::notes_edit()));
        let save = ui.add(buttons, Button::new(m::notes_save()));
        let cancel = ui.add(buttons, Button::new(m::cancel()));
        ui.set_visible(save, false);
        ui.set_visible(cancel, false);
        Self {
            above_list: row,
            filter,
            filter_focused: false,
            new,
            title,
            meta,
            reading,
            scroll,
            words,
            editor,
            edit,
            save,
            cancel,
            list: Vec::new(),
            loaded: false,
            failed: None,
            loading: false,
            again: false,
            showing: false,
            open: None,
            note: None,
            drafts: NoteDrafts::default(),
            editing: None,
            saving: BTreeMap::new(),
            asking: None,
        }
    }

    fn load(&mut self, shared: &mut Shared) {
        if self.loading {
            self.again = true;
        } else {
            self.loading = true;
            shared.ask(Request::Api(Api::Notes));
        }
    }

    /// A place of this section has come on show, with the note at `Some(Some(path))`, or another section has.
    pub(super) fn show<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, place: Option<Option<&str>>) {
        let entered = !self.showing && place.is_some();
        self.showing = place.is_some();
        ui.set_visible(self.above_list, self.showing);
        if entered {
            self.load(shared);
        }
        let Some(path) = place else { return };
        let Some(path) = path else {
            self.open = None;
            self.note = None;
            self.editing = None;
            return;
        };
        if self.open.as_deref() == Some(path) {
            return;
        }
        self.open = Some(path.to_string());
        self.note = self.list.iter().find(|note| note.path == path).cloned();
        self.editing = None;
        if self.drafts.find(path).is_none()
            && let Some(kept) = shared.store.draft(&draft_key(path)).and_then(note_draft_from_text)
        {
            self.drafts.restore(path, kept);
        }
        shared.ask(Request::Api(Api::Note(path.to_string())));
        self.render(ui, shared);
    }

    /// Fills the page from the note and its draft, if it has one.
    fn render<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &Shared) {
        let Some(path) = self.open.clone() else { return };
        let saving = self.drafts.find(&path).is_some_and(|draft| draft.saving);
        let draft = self.drafts.find(&path).map(|draft| draft.text.clone());
        ui.update(self.title, |title, _| title.set_plain(path.clone()));
        let meta = self.note.as_ref().filter(|note| note.version != 0).map_or(String::new(), |note| {
            let by = match note.updated_by.as_str() {
                "you" => ui.intl().format(&m::you()),
                "webb" => ui.intl().format(&m::webb_name()),
                other => other.to_string(),
            };
            let age = rules::age(Some(note.updated_at), shared.now()).map(|age| ui.intl().format(&words::age(age)));
            age.map_or(by.clone(), |age| format!("{by} · {age}"))
        });
        ui.update(self.meta, |label, _| label.set_plain(meta));
        let editing = draft.is_some();
        ui.set_visible(self.reading, !editing);
        ui.set_visible(self.editor, editing);
        ui.set_visible(self.edit, !editing);
        ui.set_visible(self.save, editing);
        ui.set_visible(self.cancel, editing);
        ui.set_enabled(self.save, !saving);
        ui.set_enabled(self.cancel, !saving);
        ui.set_enabled(self.edit, self.note.as_ref().is_some_and(|note| note.content.is_some()));
        match draft {
            Some(text) => {
                // What's being typed stays: only coming to this draft puts it in the editor.
                if self.editing.as_deref() != Some(path.as_str()) {
                    self.editing = Some(path);
                    ui.update(self.editor, |editor, cx| editor.set_text(cx, &text));
                    ui.focus(self.editor);
                }
            }
            None => {
                self.editing = None;
                let content = self.note.as_ref().and_then(|note| note.content.clone()).unwrap_or_default();
                // The server keeps a note to `NOTE_MAX`.
                let body = vec![Section { key: String::from("note"), blocks: markdown::blocks(&content) }];
                ui.update(self.words, |document, _| document.set_sections(body));
            }
        }
    }

    /// Keeps a draft for the next run, or stops keeping one that's over.
    fn keep_draft(&self, shared: &mut Shared, path: &str) {
        let kept = self.drafts.find(path).map(note_draft_to_text).filter(|text| text.len() <= MAX_KEPT);
        shared.store.set_draft(&draft_key(path), kept.as_deref().unwrap_or(""));
    }

    fn ask_for_path<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let mut form = Dialog::new(ui, m::notes_new()).confirm(m::notes_create());
        let body = form.body();
        let column = form.window().add(body, Column::new().gap(4));
        form.window().add(column, Label::new(m::notes_path()));
        let field = form.window().add(column, TextArea::field().label(m::notes_path()).placeholder(m::notes_path_example()));
        form.window().focus(field);
        self.asking = form.open(ui).ok().map(|dialog| (dialog, field));
    }

    pub(super) fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        if let Some((dialog, field)) = &self.asking
            && let Some(answer) = dialog.handle(&event)
        {
            let path = ui.get(*field).map_or(String::new(), |field| field.text().trim().to_string());
            // Nothing to make, so it stays until there is or it's canceled.
            if answer == Said::Confirm && path.is_empty() {
                return true;
            }
            dialog.close(ui);
            self.asking = None;
            if answer == Said::Confirm {
                shared.ask(Request::Api(Api::WriteNote { path, content: String::new(), version: 0 }));
            }
            return true;
        }
        match event {
            Event::Activated(id) if id == self.new => self.ask_for_path(ui),
            Event::Activated(id) if id == self.edit => {
                if let Some(note) = self.note.clone().filter(|note| note.content.is_some()) {
                    self.drafts.begin(&note);
                    self.keep_draft(shared, &note.path);
                    self.render(ui, shared);
                }
            }
            Event::Activated(id) if id == self.save => self.save_draft(ui, shared),
            Event::Activated(id) if id == self.cancel => {
                let Some(path) = self.open.clone() else { return true };
                self.drafts.cancel(&path);
                self.keep_draft(shared, &path);
                self.render(ui, shared);
                shared.ask(Request::Api(Api::Note(path)));
            }
            Event::Activated(id) if id == self.words => {
                if let Some(Activated::Link(url)) = ui.update(self.words, |document, _| document.take_activated()).flatten() {
                    shared.follow(ui, self.words, &url);
                }
            }
            Event::Changed(id) if id == self.editor => {
                let Some(path) = self.editing.clone() else { return true };
                let text = ui.get(self.editor).map_or(String::new(), |editor| editor.text());
                self.drafts.set_text(&path, &text);
                self.keep_draft(shared, &path);
            }
            Event::Changed(id) if id == self.filter => shared.list_stale = true,
            Event::FocusChanged(id, focused) if id == self.filter => self.filter_focused = focused,
            Event::UnhandledKey { key: Key::Escape, .. } if self.filter_focused && !self.filter_text(ui).is_empty() => {
                ui.update(self.filter, |filter, cx| filter.set_text(cx, ""));
                shared.list_stale = true;
            }
            Event::UnhandledKey { key: Key::PageUp, .. } if self.reads() => ui.update(self.scroll, |scroll, cx| scroll.page(cx, -1)).unwrap_or(()),
            Event::UnhandledKey { key: Key::PageDown, .. } if self.reads() => ui.update(self.scroll, |scroll, cx| scroll.page(cx, 1)).unwrap_or(()),
            _ => return false,
        }
        true
    }

    /// Whether a note is open to read.
    fn reads(&self) -> bool {
        self.showing && self.open.is_some() && self.editing.is_none()
    }

    fn filter_text<B: Backend>(&self, ui: &Ui<B>) -> String {
        ui.get(self.filter).map_or(String::new(), |filter| filter.text())
    }

    fn save_draft<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let Some(path) = self.open.clone() else { return };
        let Some((content, version)) = self.drafts.start_save(&path) else { return };
        self.saving.insert(path.clone(), content.clone());
        shared.say_plain(ui, "");
        shared.ask(Request::Api(Api::WriteNote { path, content, version }));
        self.render(ui, shared);
    }

    pub(super) fn news<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, news: &News) {
        match news {
            // Coming back to this section looks again.
            News::Stale | News::Note(_) if self.showing => self.load(shared),
            News::Answer(Answer::Notes(list)) => {
                self.loading = false;
                self.loaded = true;
                self.list = list.clone();
                shared.list_stale = true;
                if core::mem::take(&mut self.again) {
                    self.load(shared);
                }
                self.look_again(shared);
            }
            News::ApiFailed { call: Api::Notes, why, .. } => {
                self.loading = false;
                self.failed = Some(why.clone());
                shared.list_stale = true;
                if core::mem::take(&mut self.again) {
                    self.load(shared);
                }
                shared.say_plain(ui, why);
            }
            News::Answer(Answer::Note(note)) => {
                if self.open.as_ref() == Some(&note.path) && self.note.as_ref().is_none_or(|known| known.content.is_none() || note.version >= known.version) {
                    self.note = Some(note.clone());
                    self.render(ui, shared);
                }
            }
            News::Answer(Answer::NoteGone(path)) => {
                if self.open.as_ref() == Some(path) {
                    // What's on the page stays, to read and to save, which makes it again.
                    if self.drafts.find(path).is_some() || self.note.as_ref().is_some_and(|note| note.content.is_some()) {
                        self.drafts.note_deleted(path);
                        self.keep_draft(shared, path);
                        if let Some(note) = &mut self.note {
                            note.version = 0;
                        }
                        shared.say(ui, m::notes_deleted());
                        self.render(ui, shared);
                    } else {
                        self.open = None;
                        self.note = None;
                        self.editing = None;
                        shared.say(ui, m::notes_gone(path.as_str()));
                        shared.close_detail(Route::Notes(None));
                    }
                }
            }
            News::ApiFailed { call: Api::Note(path), why, .. } => {
                if self.open.as_ref() == Some(path) {
                    shared.say_plain(ui, why);
                }
            }
            News::Answer(Answer::NoteSaved(note)) => self.saved(ui, shared, note),
            News::ApiFailed { call: Api::WriteNote { path, .. }, why, .. } => {
                // The draft stays, whatever went wrong, with the words the user wrote.
                self.saving.remove(path);
                self.drafts.failed(path);
                if self.open.as_ref() == Some(path) {
                    self.render(ui, shared);
                }
                shared.say_plain(ui, why);
            }
            _ => {}
        }
    }

    /// A write took: a save of the draft, or a new note, which then opens.
    fn saved<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, note: &Note) {
        match self.list.iter_mut().find(|known| known.path == note.path) {
            Some(known) => *known = note.clone(),
            None => self.list.insert(0, note.clone()),
        }
        shared.list_stale = true;
        match self.saving.remove(&note.path) {
            Some(submitted) => {
                self.drafts.saved(&note.path, &submitted, note);
                self.keep_draft(shared, &note.path);
                if self.open.as_ref() == Some(&note.path) {
                    self.note = Some(note.clone());
                    self.render(ui, shared);
                }
            }
            None => shared.go_to(Route::Notes(Some(note.path.clone()))),
        }
    }

    /// Goes by a new list to see if the note open has changed. Not in the list, it's gone or the list is older than it, and
    /// the note itself says which. What's being edited stays: its save will say if it's changed.
    fn look_again(&self, shared: &mut Shared) {
        let Some(path) = self.open.as_ref().filter(|_| self.showing) else { return };
        let listed = self.list.iter().find(|note| note.path == *path);
        let same = listed.is_some_and(|listed| self.note.as_ref().is_some_and(|note| note.version == listed.version));
        if !same && (listed.is_none() || self.drafts.find(path).is_none()) {
            shared.ask(Request::Api(Api::Note(path.clone())));
        }
    }

    /// The notes that match, or what to say if none do.
    pub(super) fn rows<B: Backend>(&self, ui: &Ui<B>, shared: &Shared) -> Vec<ListEntry> {
        if !self.loaded && self.list.is_empty() {
            return self.failed.iter().filter(|why| !why.is_empty()).map(|why| ListEntry::of(ListRow::message("failed why", why.clone()).title_lines(3), None)).collect();
        }
        let filter = self.filter_text(ui);
        let mut rows: Vec<ListEntry> = self
            .list
            .iter()
            .filter(|note| note_matches(note, &filter))
            .map(|note| {
                let by = match note.updated_by.as_str() {
                    "you" => ui.intl().format(&m::you()),
                    "webb" => ui.intl().format(&m::webb_name()),
                    other => other.to_string(),
                };
                let age = rules::age(Some(note.updated_at), shared.now()).map_or(String::new(), |age| ui.intl().format(&words::age(age)));
                ListEntry::item(note.path.clone(), by, Route::Notes(Some(note.path.clone()))).trailing(age)
            })
            .collect();
        if rows.is_empty() {
            let words = if self.list.is_empty() { m::notes_empty() } else { m::notes_no_match() };
            rows.push(ListEntry::message(ui.intl().format(&words)));
        }
        rows
    }
}
