//! Saving files, from wherever a page offers it: the window that chooses where, and a line along the bottom of this one for
//! each, that says how it's going and can stop it. `Shared::save` asks for it. `crate::files` does the saving.
use alloc::{string::String, vec::Vec};
use super::{QUIET, Shared};
use crate::{
    api::SharedFile,
    files::{Download, SaveProblem, attachment_path, content_path, suggested_name},
    m,
    net::{News, Request},
};
use oscar_text::{Truncate, clean};
use oscar_ui::{
    Backend, Event, FileChoice, FileDialog, FileEntry, Id, Msg, Relation, Ui,
    widgets::{Button, Column, Label, ProgressBar, Row},
};

/// How large the window for choosing is.
const FILE_WINDOW: (u32, u32) = (440, 320);
/// How long a line stays once its file is saved, on the backend's clock.
const SAVED_STAYS: u64 = 6_000_000_000;
const BAR_WIDTH: u32 = 160;

/// A file someone wants saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SaveWanted {
    source: String,
    name: String,
    bytes: Option<u64>,
    sha256: Option<String>,
}
impl SaveWanted {
    pub(super) fn file(file: &SharedFile) -> Self {
        let sha256 = (!file.sha256.is_empty()).then(|| file.sha256.clone());
        Self { source: content_path(&file.id), name: file.name.clone(), bytes: u64::try_from(file.bytes).ok(), sha256 }
    }
    /// A blob's id is its hash, and how long it is comes with it.
    pub(super) fn attachment(blob: &str, name: &str) -> Self {
        Self { source: attachment_path(blob, name), name: String::from(name), bytes: None, sha256: Some(String::from(blob)) }
    }
}

struct Line {
    id: u64,
    name: String,
    target: String,
    row: Id<Row>,
    label: Id<Label>,
    bar: Id<ProgressBar>,
    button: Id<Button>,
    /// It has finished, one way or the other, and its button closes it.
    ended: bool,
    /// When it goes by itself.
    goes_at: Option<u64>,
    percent: Option<u64>,
}

fn problem_words(name: &str, problem: SaveProblem) -> Msg {
    match problem {
        SaveProblem::NoSpace => m::files_failed_space(name),
        SaveProblem::Disk => m::files_failed_disk(name),
        SaveProblem::BadName => m::files_failed_name(name),
        SaveProblem::NoFolder => m::files_failed_no_folder(name),
        SaveProblem::Exists => m::files_failed_exists(name),
        SaveProblem::Changed => m::files_failed_changed(name),
        SaveProblem::Mismatch => m::files_failed_mismatch(name),
        SaveProblem::Refused => m::files_failed_refused(name),
        SaveProblem::Gone => m::files_failed_gone(name),
        SaveProblem::Network => m::files_failed_network(name),
    }
}

/// The folder and the name in a path.
fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

pub(super) struct Saves {
    strip: Id<Column>,
    lines: Vec<Line>,
    next_id: u64,
    /// The window for choosing, while it's open, and what it's choosing for.
    dialog: Option<FileDialog>,
    wanted: Option<SaveWanted>,
    /// What's been listed, until the window can show it.
    listed: Option<(String, Vec<FileEntry>)>,
    /// The folder it's showing and the files in it, which it has asked about replacing.
    showing: (String, Vec<String>),
}

impl Saves {
    /// Goes where the window's bottom is: it's hidden until there's something to say.
    pub(super) fn build<B: Backend>(ui: &mut Ui<B>, under: Id<Column>) -> Self {
        let strip = ui.add(under, Column::new().gap(2));
        ui.set_visible(strip, false);
        Self { strip, lines: Vec::new(), next_id: 1, dialog: None, wanted: None, listed: None, showing: (String::new(), Vec::new()) }
    }

    /// Opens the window that chooses where to save what's wanted, for the program to hold. See `App::open_file_window`.
    pub(super) fn open_window<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) -> Option<Ui<B>> {
        let wanted = shared.save_wanted.take()?;
        let opened = ui.open_child(FILE_WINDOW.0, FILE_WINDOW.1, &m::files_save_title(), Relation::Modal);
        let Ok(mut window) = opened else {
            shared.say(ui, m::files_no_room());
            return None;
        };
        self.dialog = Some(FileDialog::save(&mut window, &suggested_name(&wanted.name), None));
        self.wanted = Some(wanted);
        self.listed = None;
        shared.ask(Request::ListFiles(String::new()));
        Some(window)
    }

    /// Whether the window for choosing is this one's.
    pub(super) fn window_open(&self) -> bool {
        self.dialog.is_some()
    }

    pub(super) fn listed(&mut self, folder: &str, entries: &[FileEntry]) {
        if self.dialog.is_some() {
            self.listed = Some((String::from(folder), entries.to_vec()));
        }
    }

    /// Shows what's been listed.
    pub(super) fn sync_window<B: Backend>(&mut self, window: &mut Ui<B>) {
        if let (Some(dialog), Some((folder, entries))) = (&mut self.dialog, self.listed.take()) {
            let files = entries.iter().filter(|entry| !entry.is_directory && !entry.name.starts_with('.')).map(|entry| entry.name.clone()).collect();
            self.showing = (folder.clone(), files);
            dialog.show(window, &folder, entries);
        }
    }

    /// What happened in its window. `false` once the window should close.
    pub(super) fn window_event<B: Backend>(&mut self, ui: &mut Ui<B>, window: &mut Ui<B>, shared: &mut Shared, event: &Event) -> bool {
        let Some(dialog) = &mut self.dialog else { return false };
        match dialog.handle(window, event) {
            Some(FileChoice::List(folder)) => shared.ask(Request::ListFiles(folder)),
            Some(FileChoice::Chosen(path)) => {
                self.dialog = None;
                if let Some(wanted) = self.wanted.take() {
                    self.start(ui, shared, wanted, path);
                }
            }
            Some(FileChoice::Cancel) => {
                self.dialog = None;
                self.wanted = None;
            }
            None => {}
        }
        self.dialog.is_some()
    }

    fn start<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, wanted: SaveWanted, target: String) {
        let (folder, name) = split(&target);
        if self.lines.iter().any(|line| !line.ended && line.target == target) {
            return shared.say(ui, m::files_already_saving(clean::identifier(name).as_ref()));
        }
        // The window asks about what it lists. Anything else that's there isn't replaced, as nobody has been asked.
        let replace = folder == self.showing.0 && self.showing.1.iter().any(|file| file == name);
        let name = clean::identifier(name).into_owned();
        let bytes = wanted.bytes;
        let id = self.next_id;
        self.next_id += 1;
        shared.ask(Request::Download(alloc::boxed::Box::new(Download {
            id,
            source: wanted.source,
            target: target.clone(),
            bytes,
            sha256: wanted.sha256,
            replace,
        })));
        let row = ui.add(self.strip, Row::new().gap(8));
        let label = ui.add(row, Label::new(m::files_saving(name.as_str())).truncate(Truncate::End));
        ui.set_flex(label, 1);
        let bar = ProgressBar::new(m::files_saving(name.as_str()));
        let bar = ui.add(row, if bytes.is_some() { bar } else { bar.indeterminate() });
        ui.set_min_size(bar, BAR_WIDTH, 0);
        let button = ui.add(row, Button::new(m::cancel()));
        ui.set_visible(self.strip, true);
        self.lines.push(Line { id, name, target, row, label, bar, button, ended: false, goes_at: None, percent: None });
    }

    fn remove<B: Backend>(&mut self, ui: &mut Ui<B>, at: usize) {
        let line = self.lines.remove(at);
        ui.remove(line.row);
        if self.lines.is_empty() {
            ui.set_visible(self.strip, false);
        }
    }

    /// A line finishes. Its bar goes, and its button closes it.
    fn end<B: Backend>(ui: &mut Ui<B>, line: &mut Line, words: Msg) {
        line.ended = true;
        ui.update(line.label, |label, _| {
            label.set_color(QUIET);
            label.set_message(words);
        });
        ui.set_visible(line.bar, false);
        ui.update(line.button, |button, _| button.set_message(m::close()));
    }

    /// Whether the event was one of this strip's.
    pub(super) fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        let Event::Activated(id) = event else { return false };
        let Some(at) = self.lines.iter().position(|line| id == line.button) else { return false };
        let line = &self.lines[at];
        if !line.ended {
            shared.ask(Request::CancelDownload(line.id));
        }
        self.remove(ui, at);
        true
    }

    pub(super) fn news<B: Backend>(&mut self, ui: &mut Ui<B>, news: &News) {
        let now = ui.backend().now();
        match news {
            News::Downloading { id, done, total } => {
                let Some(line) = self.lines.iter_mut().find(|line| line.id == *id) else { return };
                let percent = total.filter(|total| *total > 0).map(|total| (u128::from(*done) * 100 / u128::from(total)) as u64);
                ui.update(line.bar, |bar, _| match total {
                    Some(total) => bar.set_progress(*done, *total),
                    None => bar.set_indeterminate(),
                });
                if percent != line.percent {
                    line.percent = percent;
                    if let Some(percent) = percent {
                        let words = m::files_saving_percent(line.name.as_str(), percent as i64);
                        ui.update(line.label, |label, _| label.set_message(words));
                    }
                }
            }
            News::Downloaded(id) => {
                let Some(line) = self.lines.iter_mut().find(|line| line.id == *id) else { return };
                let words = m::files_saved(line.name.as_str());
                Self::end(ui, line, words);
                line.goes_at = Some(now.saturating_add(SAVED_STAYS));
            }
            News::DownloadFailed { id, problem } => {
                let Some(line) = self.lines.iter_mut().find(|line| line.id == *id) else { return };
                let words = problem_words(&line.name, *problem);
                Self::end(ui, line, words);
            }
            _ => {}
        }
    }

    pub(super) fn wake_at(&self) -> Option<u64> {
        self.lines.iter().filter_map(|line| line.goes_at).min()
    }

    pub(super) fn tick<B: Backend>(&mut self, ui: &mut Ui<B>, now: u64) {
        while let Some(at) = self.lines.iter().position(|line| line.goes_at.is_some_and(|goes| goes <= now)) {
            self.remove(ui, at);
        }
    }
}
