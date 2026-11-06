//! Choosing a file to open or to save to, in a window of its own, which the program opens with `Ui::open_child` as
//! `Relation::Modal`. The program reads the directories and does the opening: this holds the list, and says what the user
//! asked for.
use crate::{
    Alert, Answer, Backend, Event, Id, Msg, OpenDialog, Ui, m,
    widgets::{Align, Button, Column, Frame, Label, List, ListRow, Row, Scroll, TextArea},
};
use alloc::{format, string::String, vec::Vec};
use core::ops::Range;
use oscar_text::clean;

/// What a directory holds. Names starting with a dot aren't shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEntry {
    pub name: String,
    pub is_directory: bool,
}

/// What the user asked for. Paths are relative to the top: "" is the top itself, and "a/b" is below it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileChoice {
    /// Read this directory, and give it to `show`.
    List(String),
    /// Use this file. When saving, the user has agreed to replace what's there.
    Chosen(String),
    Cancel,
}

pub struct FileDialog {
    place: Id<Label>,
    field: Id<TextArea>,
    scroll: Id<Scroll>,
    list: Id<List>,
    confirm: Id<Button>,
    cancel: Id<Button>,
    folder: String,
    rows: Vec<FileEntry>,
    /// The only files shown, by extension in lower case. Empty shows them all.
    only: &'static [&'static str],
    saving: bool,
    /// When saving, the file that's the document's own, which needs no asking.
    own: Option<String>,
    /// Asking the user about replacing this file.
    asked: Option<(OpenDialog, String)>,
}

impl FileDialog {
    /// For choosing a file that exists. Fills an empty window. Nothing's listed until `show`.
    pub fn open<B: Backend>(window: &mut Ui<B>) -> Self {
        Self::build(window, m::open_file(), false)
    }

    /// For choosing where to save, starting from this name. `own` is the file the document came from, if any.
    pub fn save<B: Backend>(window: &mut Ui<B>, name: &str, own: Option<&str>) -> Self {
        let mut dialog = Self::build(window, m::save_file(), true);
        dialog.own = own.map(|path| String::from(path.trim_start_matches('/')));
        window.update(dialog.field, |field, cx| field.set_text(cx, name));
        dialog
    }

    /// Shows only files with these extensions, in lower case, and folders.
    pub fn only(mut self, extensions: &'static [&'static str]) -> Self {
        self.only = extensions;
        self
    }

    /// Says this on the main button instead.
    pub fn action<B: Backend>(self, window: &mut Ui<B>, action: Msg) -> Self {
        window.update(self.confirm, |button, _| button.set_message(action));
        self
    }

    fn build<B: Backend>(window: &mut Ui<B>, action: Msg, saving: bool) -> Self {
        let row = window.add(window.root(), Row::new().padding(12).gap(12).align(Align::Stretch));
        window.set_flex(row, 1);
        let left = window.add(row, Column::new().gap(4));
        window.set_flex(left, 1);
        let place = window.add(left, Label::new(m::folder_path("/")));
        window.add(left, Label::new(m::file_name()));
        let field = window.add(left, TextArea::field().label(m::file_name()));
        let frame = window.add(left, Frame::sunken().padding(1));
        window.set_flex(frame, 1);
        let scroll = window.add(frame, Scroll::new());
        let list = window.add(scroll, List::new());
        let right = window.add(row, Column::new().gap(4));
        window.set_min_size(right, 96, 0);
        let confirm = window.add(right, Button::new(action).default());
        let cancel = window.add(right, Button::new(m::cancel()).cancel());
        window.focus(field);
        Self {
            place,
            field,
            scroll,
            list,
            confirm,
            cancel,
            folder: String::new(),
            rows: Vec::new(),
            only: &[],
            saving,
            own: None,
            asked: None,
        }
    }

    /// Lists a directory, folders first, with a way up unless it's the top. A name being saved to stays, ready to replace.
    pub fn show<B: Backend>(&mut self, window: &mut Ui<B>, folder: &str, mut entries: Vec<FileEntry>) {
        let only = self.only;
        let wanted = |name: &str| {
            let extension = name.rsplit_once('.').map_or(String::new(), |(_, extension)| extension.to_ascii_lowercase());
            only.is_empty() || only.contains(&extension.as_str())
        };
        entries.retain(|entry| !entry.name.starts_with('.') && (entry.is_directory || wanted(&entry.name)));
        // Names the language can't tell apart still keep one order.
        let intl = window.intl();
        entries.sort_by(|a, b| {
            (!a.is_directory)
                .cmp(&!b.is_directory)
                .then_with(|| intl.compare(&a.name, &b.name))
                .then_with(|| a.name.cmp(&b.name))
        });
        if !folder.is_empty() {
            entries.insert(0, FileEntry { name: String::from(".."), is_directory: true });
        }
        let rows = entries
            .iter()
            .map(|entry| match entry.is_directory {
                true => ListRow::item(entry.name.clone(), format!("{}/", clean::identifier(&entry.name))),
                false => ListRow::item(entry.name.clone(), clean::identifier(&entry.name).into_owned()),
            })
            .collect();
        window.update(self.list, |list, cx| {
            list.set_rows(cx, rows);
            list.clear_selection();
        });
        window.update(self.scroll, |scroll, cx| scroll.scroll_to(cx, 0));
        let saving = self.saving;
        window.update(self.field, |field, cx| {
            let name = if saving { field.text() } else { String::new() };
            field.set_text(cx, &name);
            if saving {
                field.select(cx, Self::name_part(&name));
            }
        });
        self.folder = String::from(folder);
        self.rows = entries;
        self.show_place(window);
        window.focus(self.field);
    }

    /// Takes the window's event, and says what the user asked for, if anything.
    pub fn handle<B: Backend>(&mut self, window: &mut Ui<B>, event: &Event) -> Option<FileChoice> {
        if let Some((alert, _)) = &self.asked
            && let Some(answer) = alert.handle(event)
        {
            let (_, path) = self.asked.take()?;
            return (answer == Answer::Confirm).then_some(FileChoice::Chosen(path));
        }
        match *event {
            Event::RowChosen(id, row) if id == self.list => {
                let entry = self.rows.get(row)?;
                // A folder isn't a file name. Saving keeps the name, to save there.
                let name = match (entry.is_directory, self.saving) {
                    (true, true) => None,
                    (true, false) => Some(""),
                    (false, _) => Some(entry.name.as_str()),
                };
                if let Some(name) = name {
                    window.update(self.field, |field, cx| field.set_text(cx, name));
                }
                self.show_place(window);
                None
            }
            Event::RowActivated(id, row) if id == self.list => {
                let entry = self.rows.get(row)?;
                if entry.is_directory {
                    return Some(FileChoice::List(self.path_of(&entry.name)));
                }
                self.choose(window, &entry.name.clone())
            }
            // Typing is about the name, not the row.
            Event::Changed(id) if id == self.field => {
                window.update(self.list, |list, _| list.clear_selection());
                self.show_place(window);
                None
            }
            Event::Submitted(id) if id == self.field => self.submit(window),
            Event::Activated(id) if id == self.confirm => self.submit(window),
            Event::Activated(id) if id == self.cancel => Some(FileChoice::Cancel),
            Event::CloseRequested => Some(FileChoice::Cancel),
            _ => None,
        }
    }

    fn path_of(&self, name: &str) -> String {
        match (name, self.folder.as_str()) {
            ("..", folder) => String::from(folder.rsplit_once('/').map_or("", |(above, _)| above)),
            (name, "") => String::from(name),
            (name, folder) => format!("{folder}/{name}"),
        }
    }

    /// A selected folder is gone into. Otherwise it's what's typed, or the row that's selected.
    fn submit<B: Backend>(&mut self, window: &mut Ui<B>) -> Option<FileChoice> {
        let selected = window.get(self.list).and_then(List::selected).and_then(|row| self.rows.get(row));
        if let Some(entry) = selected.filter(|entry| entry.is_directory) {
            return Some(FileChoice::List(self.path_of(&entry.name)));
        }
        let typed = window.get(self.field).map_or(String::new(), |field| field.text());
        let name = match typed.trim() {
            "" => selected?.name.clone(),
            name => String::from(name),
        };
        self.choose(window, &name)
    }

    /// Uses this name, unless it's a folder, or it would replace a file the user hasn't agreed to.
    fn choose<B: Backend>(&mut self, window: &mut Ui<B>, name: &str) -> Option<FileChoice> {
        // Enter again before the question appeared.
        if self.asked.is_some() {
            return None;
        }
        let name = if self.saving { Self::one_extension(name) } else { name };
        // A leading slash starts from the top.
        let path = name.strip_prefix('/').map_or_else(|| self.path_of(name), String::from);
        if self.rows.iter().any(|entry| entry.is_directory && entry.name == name) {
            return Some(FileChoice::List(path));
        }
        let replaces = self.saving
            && self.rows.iter().any(|entry| !entry.is_directory && entry.name == name)
            && self.own.as_deref() != Some(path.as_str());
        if replaces {
            let shown = clean::identifier(name);
            let question = Alert::new(m::replace_title(), m::replace_prompt(shown.as_ref())).destructive(m::replace_file());
            match question.open(window) {
                Ok(alert) => self.asked = Some((alert, path)),
                // Nothing's replaced without asking.
                Err(_) => {
                    window.update(self.place, |place, _| place.set_message(m::no_room()));
                }
            }
            return None;
        }
        Some(FileChoice::Chosen(path))
    }

    fn show_place<B: Backend>(&self, window: &mut Ui<B>) {
        let place = format!("/{}", clean::identifier(&self.folder));
        window.update(self.place, |label, _| label.set_message(m::folder_path(place)));
    }

    /// Which bytes of a path are the file's name, without its directory or extension.
    pub fn name_part(path: &str) -> Range<usize> {
        let start = path.rfind('/').map_or(0, |at| at + 1);
        let end = path[start..].rfind('.').filter(|at| *at > 0).map_or(path.len(), |at| start + at);
        start..end
    }

    /// Typing an extension as well as the one kept for you still means the one.
    pub fn one_extension(name: &str) -> &str {
        match name.rsplit_once('.') {
            Some((stem, extension)) if !extension.is_empty() && stem.strip_suffix(extension).is_some_and(|s| s.ends_with('.')) => stem,
            _ => name,
        }
    }
}
