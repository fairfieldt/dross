//! The message box. An `Editor` is what a message is written in: its words, its large pastes, its files, and sending those
//! files up. New task has one. A `Composer` is an `Editor` for a task: what the task runs with, and sending, stopping and
//! finding out what became of a send. The task page has one, and so can any page showing a task.
//!
//! The host gives a `Composer` a column to add itself to, then calls `open` and `leave` as its task changes, `set_session`
//! with the task's row whenever it's heard, and `handle`, `news`, `wake_at` and `tick` as for a section. After `handle` and
//! `news`, `take_sent` says what has just gone, to show as on its way, and `restore` puts back a send that was taken back.
//! Everything else is its own, including its draft in the store. It hears a task's commands from whatever asked for them.
use alloc::{collections::{BTreeMap, VecDeque}, string::{String, ToString}, sync::Arc, vec::Vec};
use super::{MAX_INPUT, QUIET, Shared, transcript_view::MAX_LINE};
use crate::api::{AgentModels, Command, Session};
use crate::endpoints::{Answer, Api, Message, OutPart, TaskOptions};
use crate::net::{Attached, FileProblem, News, Request, is_inline_image};
use crate::pastes::{self, Expansion, Size};
use crate::pending::stop_pending;
use crate::rules::{ComposerRules, composer};
use crate::task_settings::{Settings, efforts_of, match_model, model_info, patch, session_settings};
use crate::{image, m};
use oscar_intl::{Intl, Msg};
use oscar_text::Truncate;
use oscar_ui::{
    AnyId, Backend, Container, Dialog, Event, FileChoice, FileDialog, FileEntry, Id, OpenDialog, Relation, Ui,
    widgets::{Align, Button, Checkbox, Column, Frame, Icon, Image, Label, Picture, ProgressBar, Row, Scroll, Select, TextArea, ToolButton},
};
use serde_json::{Value, json};

/// After a send or a Stop, Stop waits this long, so that a double press can't stop what was just sent.
const STOP_GUARD: u64 = 600_000_000;
/// All the files of a message, in bytes.
const MAX_MESSAGE: u64 = 50 << 20;
/// A picture on a file's card, and in its viewer.
const CARD_PICTURE: (u32, u32) = (64, 48);
const VIEWER: (u32, u32) = (640, 480);
const SETTING_WIDTH: (u32, u32) = (84, 180);
/// The most room what's attached takes, so that a few of them don't take the page. Past this they scroll.
const CARDS_HEIGHT: u32 = 124;
/// A cross.
const REMOVE: Icon = Icon([
    0x0000, 0x0000, 0x0000, 0x0c30, 0x0e70, 0x07e0, 0x03c0, 0x0180, 0x03c0, 0x07e0, 0x0e70, 0x0c30, 0x0000, 0x0000, 0x0000, 0x0000,
]);
const FILE_WINDOW: (u32, u32) = (480, 360);

/// A file in a draft. What's kept is where it is: its bytes aren't read until they're sent, so a draft stays small, and
/// nothing goes to the server until the user sends it.
#[derive(Clone)]
pub(super) struct Attachment {
    pub(super) name: String,
    pub(super) media_type: String,
    pub(super) size: u64,
    /// In the program's files. `None` if it's only on the server, as one from a send taken back is.
    pub(super) path: Option<String>,
    pub(super) blob: Option<String>,
    picture: Option<Arc<Picture>>,
}
impl Attachment {
    fn json(&self) -> Value {
        json!({"name": self.name, "mediaType": self.media_type, "size": self.size, "path": self.path, "blob": self.blob})
    }
    fn parse(value: &Value) -> Option<Self> {
        let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_string);
        Some(Self {
            name: text("name")?,
            media_type: text("mediaType")?,
            size: value.get("size").and_then(Value::as_u64).unwrap_or(0),
            path: text("path"),
            blob: text("blob"),
            picture: None,
        })
    }
    /// One from what was sent, which only the server has now.
    pub(super) fn from_part(part: &Value) -> Option<Self> {
        let text = |key: &str| part.get(key).and_then(Value::as_str).map(str::to_string);
        if !matches!(part.get("type")?.as_str()?, "image" | "file") {
            return None;
        }
        Some(Self {
            name: text("name").unwrap_or_else(|| "file".to_string()),
            media_type: text("mediaType").unwrap_or_else(|| "application/octet-stream".to_string()),
            size: 0,
            path: None,
            blob: Some(text("blob")?),
            picture: None,
        })
    }
    fn part(&self, blob: String) -> OutPart {
        let (name, media_type) = (Some(self.name.clone()), self.media_type.clone());
        if is_inline_image(&self.media_type) { OutPart::Image { blob, media_type, name } } else { OutPart::File { blob, media_type, name } }
    }
}

/// How a size is said.
fn size_words(intl: &Intl, bytes: u64) -> Msg {
    let tenths = |count: u64| format!("{}.{}", intl.number((count / 10) as i64), count % 10);
    match Size::of(bytes) {
        Size::Bytes(count) => m::composer_size_bytes(count as i64),
        Size::Kb(count) => m::composer_size_kb(tenths(count).as_str()),
        Size::Mb(count) => m::composer_size_mb(tenths(count).as_str()),
    }
}

fn name_of(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// One option of a `Picker`.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Choice {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) enabled: bool,
}
impl Choice {
    pub(super) fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self { id: id.into(), name: name.into(), enabled: true }
    }
}

/// A `Select` of things the server names, with their ids beside it. Two with the same name are still two.
pub(super) struct Picker {
    pub(super) select: Id<Select>,
    choices: Vec<Choice>,
    chosen: Option<String>,
}
impl Picker {
    pub(super) fn add<B: Backend, C: Container>(ui: &mut Ui<B>, parent: Id<C>, label: Msg, select: fn(Select) -> Select) -> Self {
        let plain = Select::new(label.clone(), Vec::new()).placeholder(label.clone()).tooltip(label);
        Self { select: ui.add(parent, select(plain)), choices: Vec::new(), chosen: None }
    }
    /// One beside others, the size of what it says.
    pub(super) fn setting<B: Backend, C: Container>(ui: &mut Ui<B>, parent: Id<C>, label: Msg) -> Self {
        Self::add(ui, parent, label, |select| select.width_between(SETTING_WIDTH.0, SETTING_WIDTH.1))
    }
    /// Shows these, with this one chosen. Its popup and what it's showing are left alone if nothing's changed, as what's
    /// chosen changes far more often than what's offered.
    pub(super) fn fill<B: Backend>(&mut self, ui: &mut Ui<B>, choices: Vec<Choice>, chosen: Option<&str>) {
        if choices != self.choices {
            let names = choices.iter().map(|choice| choice.name.clone()).collect();
            ui.update(self.select, |select, _| {
                select.set_options(names);
                for (at, _) in choices.iter().enumerate().filter(|(_, choice)| !choice.enabled) {
                    select.set_option_enabled(at, false);
                }
            });
            self.choices = choices;
        }
        self.choose(ui, chosen);
    }
    pub(super) fn choose<B: Backend>(&mut self, ui: &mut Ui<B>, chosen: Option<&str>) {
        let at = chosen.and_then(|id| self.choices.iter().position(|choice| choice.id == id));
        self.chosen = at.and_then(|at| self.choices.get(at)).map(|choice| choice.id.clone());
        ui.update(self.select, |select, _| select.set_chosen(at));
    }
    /// The id of a row of it.
    pub(super) fn id_of(&self, row: usize) -> Option<&str> {
        self.choices.get(row).map(|choice| choice.id.as_str())
    }
    pub(super) fn chosen(&self) -> Option<&str> {
        self.chosen.as_deref()
    }
    pub(super) fn has_choices(&self) -> bool {
        !self.choices.is_empty()
    }
}

/// What a task runs with may be something no longer offered, which shows but can't be chosen again.
fn with_current(mut choices: Vec<Choice>, current: Option<&str>) -> Vec<Choice> {
    if let Some(current) = current.filter(|current| !choices.iter().any(|choice| choice.id == *current)) {
        choices.push(Choice { id: current.to_string(), name: current.to_string(), enabled: false });
    }
    choices
}

pub(super) fn model_choices(models: &AgentModels) -> Vec<Choice> {
    models.models.iter().map(|model| Choice::new(model.id.clone(), model.name.clone().unwrap_or_else(|| model.id.clone()))).collect()
}
pub(super) fn permission_choices(models: &AgentModels) -> Vec<Choice> {
    models.permission_modes.iter().map(|mode| Choice::new(mode.id.clone(), mode.name.clone())).collect()
}
pub(super) fn plain_choices(names: &[String]) -> Vec<Choice> {
    names.iter().map(|name| Choice::new(name.clone(), name.clone())).collect()
}

/// A file's row, under the message.
struct Card {
    root: Id<Frame>,
    open: Option<Id<Button>>,
    remove: Id<ToolButton>,
}
/// A paste's row. Its token in the message is what it stands for.
struct Chip {
    root: Id<Frame>,
    paste: pastes::Pasted,
    open: Id<Button>,
    edit: Id<Button>,
    remove: Id<ToolButton>,
}

/// A window over this one, showing something in full.
struct Viewer {
    dialog: OpenDialog,
    /// What Copy gives, if it has that button, and the file it's waiting to show.
    copy: Option<(Id<Button>, String)>,
    text: Option<Id<TextArea>>,
    waiting: Option<String>,
}

/// What the editor heard, for what's using it.
pub(super) enum Heard {
    Nothing,
    /// Something changed that may change what can be done.
    Changed,
    /// All its files have gone up.
    Uploaded,
    /// A file didn't go up, for this reason. The draft is as it was.
    UploadFailed(String),
}

/// Sends a draft's files up, one at a time, and ends with their blobs. It works from a copy of the list: what was left behind
/// when the page moved on still goes.
pub(super) struct Uploads {
    owner: String,
    files: Vec<Attachment>,
    /// Bytes of the files already there, and of them all.
    done: u64,
    total: u64,
    /// The one going now.
    sent: (u64, u64),
}
impl Uploads {
    fn new(owner: &str, files: Vec<Attachment>) -> Self {
        let total = files.iter().filter(|file| file.blob.is_none()).map(|file| file.size).sum();
        Self { owner: owner.to_string(), files, done: 0, total, sent: (0, 1) }
    }
    /// Asks for the next one to go up. `false` if they're all up.
    pub(super) fn next(&mut self, shared: &mut Shared) -> bool {
        let Some(file) = self.files.iter().find(|file| file.blob.is_none()) else { return false };
        let Some(path) = file.path.clone() else { return false };
        shared.ask(Request::Upload { owner: self.owner.clone(), path, media_type: file.media_type.clone() });
        self.sent = (0, 1);
        true
    }
    /// How far along it all is, in bytes.
    pub(super) fn progress(&self) -> (u64, u64) {
        let share = (self.total.saturating_sub(self.done) as u128 * self.sent.0 as u128 / self.sent.1.max(1) as u128) as u64;
        (self.done + share.min(self.total.saturating_sub(self.done)), self.total)
    }
    pub(super) fn parts(&self) -> Vec<OutPart> {
        self.files.iter().filter_map(|file| Some(file.part(file.blob.clone()?))).collect()
    }
    /// News of these files, if it is.
    pub(super) fn hear(&mut self, shared: &mut Shared, news: &News) -> Heard {
        match news {
            News::Uploading { owner, sent, total, .. } if *owner == self.owner => {
                self.sent = (*sent, *total);
                Heard::Changed
            }
            News::Uploaded { owner, path, blob } if *owner == self.owner => {
                if let Some(file) = self.files.iter_mut().find(|file| file.blob.is_none() && file.path.as_ref() == Some(path)) {
                    file.blob = Some(blob.clone());
                    self.done += file.size;
                }
                if self.next(shared) { Heard::Changed } else { Heard::Uploaded }
            }
            News::UploadFailed { owner, path, why } if *owner == self.owner => Heard::UploadFailed(if why.is_empty() { name_of(path).to_string() } else { why.clone() }),
            _ => Heard::Nothing,
        }
    }
}

/// A message being written: its words, what's folded out of them, and its files.
pub(super) struct Editor {
    pub(super) input: Id<TextArea>,
    cards_scroll: Id<Scroll>,
    cards: Id<Column>,
    progress: Id<ProgressBar>,
    attach: Id<Button>,
    /// The draft it's showing.
    key: Option<String>,
    /// Every paste there has been in this draft, so that Undo can bring one back. What's saved is only what the words have.
    pastes: BTreeMap<String, String>,
    files: Vec<Attachment>,
    /// What else is saved with the draft: `Composer`'s send on its way.
    pending: Option<Value>,
    shown_files: Vec<Card>,
    chips: Vec<Chip>,
    /// The pastes the words had when last saved.
    saved_pastes: Vec<String>,
    locked: bool,
    viewer: Option<Viewer>,
}

impl Editor {
    /// Adds what's written in to `parent`, and the button that attaches to `actions`.
    pub(super) fn build<B: Backend>(ui: &mut Ui<B>, parent: Id<Column>, actions: Id<Row>, input: TextArea) -> Self {
        let cards_scroll = ui.add(parent, Scroll::new().at_most(CARDS_HEIGHT));
        ui.set_visible(cards_scroll, false);
        let cards = ui.add(cards_scroll, Column::new().gap(4));
        let input = ui.add(parent, input.max_bytes(MAX_INPUT).submit_on_enter().paste_to_program());
        let progress = ui.add(parent, ProgressBar::new(m::composer_progress()));
        ui.set_visible(progress, false);
        let attach = ui.add(actions, Button::new(m::composer_attach()));
        Self {
            input,
            cards_scroll,
            cards,
            progress,
            attach,
            key: None,
            pastes: BTreeMap::new(),
            files: Vec::new(),
            pending: None,
            shown_files: Vec::new(),
            chips: Vec::new(),
            saved_pastes: Vec::new(),
            locked: false,
            viewer: None,
        }
    }

    /// Shows a draft, as it was left.
    pub(super) fn open<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, key: &str) {
        self.key = Some(key.to_string());
        let text = shared.store.draft(key).unwrap_or("").to_string();
        ui.update(self.input, |input, cx| input.set_text(cx, &text));
        let parts = shared.store.draft_parts(key);
        self.pastes = parts.and_then(|parts| parts.get("pastes")).and_then(Value::as_object).map_or(BTreeMap::new(), |pastes| {
            pastes.iter().filter_map(|(id, raw)| Some((id.clone(), raw.as_str()?.to_string()))).collect()
        });
        self.files = parts.and_then(|parts| parts.get("files")).and_then(Value::as_array).map_or(Vec::new(), |files| files.iter().filter_map(Attachment::parse).collect());
        self.pending = parts.and_then(|parts| parts.get("pending")).filter(|pending| !pending.is_null()).cloned();
        self.saved_pastes = pastes::present(&text, &self.pastes).into_iter().map(|paste| paste.id).collect();
        self.show_parts(ui);
        // Pictures aren't kept. They're read again.
        for file in &self.files {
            match (&file.path, &file.blob) {
                (Some(path), _) if image::readable(&file.media_type) => shared.ask(Request::Attach { owner: key.to_string(), path: path.clone() }),
                (None, Some(blob)) if image::readable(&file.media_type) => shared.ask(Request::Image(blob.clone())),
                _ => {}
            }
        }
    }

    /// Stops showing a draft, which is saved as it stands.
    pub(super) fn close<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.key = None;
        self.pastes.clear();
        self.files.clear();
        self.pending = None;
        ui.update(self.input, |input, cx| input.set_text(cx, ""));
        self.show_parts(ui);
        self.show_progress(ui, None);
    }

    pub(super) fn text<B: Backend>(&self, ui: &Ui<B>) -> String {
        ui.get(self.input).map_or(String::new(), TextArea::text)
    }
    /// Whether there's anything to send.
    pub(super) fn has_content<B: Backend>(&self, ui: &Ui<B>) -> bool {
        !self.files.is_empty() || !self.text(ui).trim().is_empty()
    }
    /// Whether a file chosen for it is still being looked at, which it must be before it can go.
    pub(super) fn reading(&self, shared: &Shared) -> bool {
        self.key.as_ref().is_some_and(|key| shared.attaching.iter().any(|(owner, _)| owner == key))
    }
    /// What's sent for the words as they stand.
    pub(super) fn expansion<B: Backend>(&self, ui: &Ui<B>) -> Expansion {
        pastes::expand(&pastes::normalize_line_breaks(&self.text(ui)), &self.pastes)
    }
    /// While it's being sent, or until what became of that is known, nothing in it changes.
    pub(super) fn set_locked<B: Backend>(&mut self, ui: &mut Ui<B>, locked: bool) {
        if self.locked != locked {
            self.locked = locked;
            ui.update(self.input, |input, _| input.set_read_only(locked));
            self.show_parts(ui);
        }
        ui.set_enabled(self.attach, !locked);
    }
    pub(super) fn show_attach<B: Backend>(&self, ui: &mut Ui<B>, shown: bool) {
        ui.set_visible(self.attach, shown);
    }

    fn parts_json<B: Backend>(&self, ui: &Ui<B>) -> Option<Value> {
        let pastes = pastes::prune(&self.text(ui), &self.pastes);
        if pastes.is_empty() && self.files.is_empty() && self.pending.is_none() {
            return None;
        }
        let files: Vec<Value> = self.files.iter().map(Attachment::json).collect();
        Some(json!({"pastes": pastes, "files": files, "pending": self.pending}))
    }

    /// Saves the draft as it stands.
    pub(super) fn save<B: Backend>(&mut self, ui: &Ui<B>, shared: &mut Shared) {
        let Some(key) = self.key.clone() else { return };
        let text = self.text(ui);
        shared.store.set_draft(&key, &text);
        self.saved_pastes = pastes::present(&text, &self.pastes).into_iter().map(|paste| paste.id).collect();
        self.save_parts(ui, shared);
    }
    fn save_parts<B: Backend>(&mut self, ui: &Ui<B>, shared: &mut Shared) {
        if let Some(key) = &self.key {
            shared.store.set_draft_parts(key, self.parts_json(ui));
        }
    }
    /// Says what's on its way, or that nothing is, along with the draft.
    pub(super) fn set_pending<B: Backend>(&mut self, ui: &Ui<B>, shared: &mut Shared, pending: Option<Value>) {
        self.pending = pending;
        self.save_parts(ui, shared);
    }
    pub(super) fn pending(&self) -> Option<&Value> {
        self.pending.as_ref()
    }
    /// Empties it, for what's been sent.
    pub(super) fn clear<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        self.pastes.clear();
        self.files.clear();
        self.pending = None;
        self.saved_pastes.clear();
        ui.update(self.input, |input, cx| input.set_text(cx, ""));
        if let Some(key) = &self.key {
            shared.store.set_draft(key, "");
            shared.store.set_draft_parts(key, None);
        }
        self.show_parts(ui);
    }
    /// What's going up, in order.
    pub(super) fn uploads(&self) -> Option<Uploads> {
        Some(Uploads::new(self.key.as_deref()?, self.files.clone()))
    }
    /// A message taken back: its words go before what's there, and its files before these.
    pub(super) fn restore<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, words: &str, files: Vec<Attachment>) {
        let there = self.text(ui);
        let text = if there.trim().is_empty() { words.to_string() } else { format!("{words}\n\n{there}") };
        ui.update(self.input, |input, cx| input.set_text(cx, &text));
        for file in &files {
            if let (true, Some(blob)) = (image::readable(&file.media_type), &file.blob) {
                shared.ask(Request::Image(blob.clone()));
            }
        }
        self.files.splice(0..0, files);
        self.save(ui, shared);
        self.show_parts(ui);
    }

    /// Redraws what's under the words.
    fn show_parts<B: Backend>(&mut self, ui: &mut Ui<B>) {
        for card in self.shown_files.drain(..) {
            ui.remove(card.root);
        }
        for chip in self.chips.drain(..) {
            ui.remove(chip.root);
        }
        for paste in pastes::present(&self.text(ui), &self.pastes) {
            let chip = self.add_chip(ui, paste);
            self.chips.push(chip);
        }
        for at in 0..self.files.len() {
            let card = self.add_card(ui, at);
            self.shown_files.push(card);
        }
        ui.set_visible(self.cards_scroll, !self.chips.is_empty() || !self.shown_files.is_empty());
    }

    fn add_chip<B: Backend>(&self, ui: &mut Ui<B>, paste: pastes::Pasted) -> Chip {
        let root = ui.add(self.cards, Frame::sunken().padding(4));
        let column = ui.add(root, Column::new().gap(2));
        let top = ui.add(column, Row::new().gap(6).align(Align::Center));
        let label = m::composer_paste_label(paste.id.as_str());
        let open = ui.add(top, Button::new(label.clone()).link());
        let size = size_words(ui.intl(), paste.raw.len() as u64);
        let size = ui.intl().format(&size);
        let meta = ui.add(top, Label::new(m::composer_paste_meta(paste.lines() as i64, size.as_str())).color(QUIET).truncate(Truncate::End));
        ui.set_flex(meta, 1);
        let edit = ui.add(top, Button::new(m::composer_edit_paste()).link());
        let remove = ui.add(top, ToolButton::new(REMOVE, m::composer_remove_name(ui.intl().format(&label).as_str())));
        ui.add(column, Label::plain(paste.preview.as_str()).color(QUIET).truncate(Truncate::End));
        for button in [AnyId::from(edit), AnyId::from(remove)] {
            ui.set_enabled(button, !self.locked);
        }
        Chip { root, paste, open, edit, remove }
    }

    fn add_card<B: Backend>(&self, ui: &mut Ui<B>, at: usize) -> Card {
        let file = &self.files[at];
        let root = ui.add(self.cards, Frame::sunken().padding(4));
        let row = ui.add(root, Row::new().gap(6).align(Align::Center));
        if let Some(picture) = &file.picture {
            ui.add(row, Image::new(file.name.as_str()).picture(picture.clone()).max_size(CARD_PICTURE.0, CARD_PICTURE.1));
        }
        let words = ui.add(row, Column::new().gap(0));
        ui.set_flex(words, 1);
        ui.add(words, Label::plain(file.name.as_str()).truncate(Truncate::End));
        let size = if file.size > 0 { size_words(ui.intl(), file.size) } else { m::composer_attached() };
        ui.add(words, Label::new(size).color(QUIET));
        let viewable = file.picture.is_some() || (file.path.is_some() && file.media_type.starts_with("text/"));
        let open = viewable.then(|| ui.add(row, Button::new(m::composer_open())));
        let remove = ui.add(row, ToolButton::new(REMOVE, m::composer_remove_name(file.name.as_str())));
        ui.set_enabled(remove, !self.locked);
        Card { root, open, remove }
    }

    /// Replaces a paste's token, as one step to undo. What's folded stays known, so Undo brings its row back.
    fn replace_token<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, paste: &pastes::Pasted, editing: bool) {
        let text = self.text(ui);
        let token = paste.token();
        let Some(start) = text.find(&token) else { return };
        let end = start + token.len();
        let (with, also) = if editing {
            let words = pastes::normalize_line_breaks(&paste.raw);
            (words, pastes::absorbed_break(&paste.raw, &text, end))
        } else {
            (String::new(), pastes::removed_break(&text, start, end))
        };
        // Nothing's cut short to fit: it stays as it is.
        if text.len() - (end + also - start) + with.len() > MAX_INPUT {
            return shared.say(ui, m::composer_too_long_to_edit());
        }
        ui.update(self.input, |input, cx| {
            input.replace(cx, start..end + also, &with);
        });
        ui.focus(self.input);
        self.edited(ui, shared);
    }

    fn pasted<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let Some(raw) = ui.update(self.input, |input, _| input.take_pasted()).flatten() else { return };
        if self.locked {
            return;
        }
        let found = pastes::inspect(&raw);
        if found.too_large {
            return shared.say(ui, m::composer_paste_too_large());
        }
        let range = ui.get(self.input).map_or(0..0, TextArea::selection);
        if found.should_fold {
            let held: usize = self.pastes.values().map(String::len).sum();
            if held + raw.len() > pastes::MAX_ALL {
                return shared.say(ui, m::composer_pastes_too_large());
            }
            let paste = pastes::create(&raw, &self.pastes);
            let token = paste.token();
            self.pastes.insert(paste.id, raw);
            let (with, caret) = pastes::insertion(&token, &self.text(ui), range.end);
            let at = range.start + caret;
            ui.update(self.input, |input, cx| {
                input.replace(cx, range, &with);
                input.select(cx, at..at);
            });
        } else {
            ui.update(self.input, |input, cx| {
                input.replace(cx, range, &raw);
            });
        }
        self.edited(ui, shared);
    }

    /// The words changed.
    fn edited<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let text = self.text(ui);
        let now: Vec<String> = pastes::present(&text, &self.pastes).into_iter().map(|paste| paste.id).collect();
        if self.chips.iter().map(|chip| &chip.paste.id).ne(now.iter()) {
            self.show_parts(ui);
        }
        let Some(key) = self.key.clone() else { return };
        shared.store.set_draft(&key, &text);
        if now != self.saved_pastes {
            self.saved_pastes = now;
            self.save_parts(ui, shared);
        }
    }

    fn remove_file<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, at: usize) {
        if at < self.files.len() {
            self.files.remove(at);
            self.save_parts(ui, shared);
            self.show_parts(ui);
            ui.focus(self.input);
        }
    }

    /// Opens a window over this one to show something in full. `copy` adds a way to copy it.
    fn view<B: Backend>(
        &mut self,
        ui: &mut Ui<B>,
        shared: &Shared,
        title: Msg,
        fill: impl FnOnce(&mut Dialog) -> (Option<Id<TextArea>>, Option<Id<Button>>),
        copy: Option<String>,
        waiting: Option<String>,
    ) {
        let mut form = Dialog::new(ui, title).max_size(VIEWER.0 + 40, VIEWER.1 + 120).dismiss(m::composer_close());
        let (text, copy_button) = fill(&mut form);
        match form.open(ui) {
            Ok(dialog) => self.viewer = Some(Viewer { dialog, copy: copy_button.zip(copy), text, waiting }),
            Err(_) => shared.say(ui, m::composer_no_room()),
        }
    }

    fn view_paste<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &Shared, paste: pastes::Pasted) {
        let label = m::composer_paste_label(paste.id.as_str());
        let raw = paste.raw.clone();
        self.view(
            ui,
            shared,
            label.clone(),
            |form| {
                let body = form.body();
                let window = form.window();
                let text = window.add(body, TextArea::lines(10, 20).label(label).read_only().max_bytes(pastes::MAX_RAW * 3));
                window.update(text, |text, cx| text.set_text(cx, &raw));
                let row = window.add(body, Row::new());
                let copy = window.add(row, Button::new(m::composer_copy_original()));
                (Some(text), Some(copy))
            },
            Some(paste.raw.clone()),
            None,
        );
    }

    fn view_file<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, at: usize) {
        let Some(file) = self.files.get(at).cloned() else { return };
        let title = m::composer_viewing(file.name.as_str());
        if let Some(picture) = file.picture.clone() {
            self.view(
                ui,
                shared,
                title,
                |form| {
                    let body = form.body();
                    form.window().add(body, Image::new(file.name.as_str()).picture(picture).max_size(VIEWER.0, VIEWER.1));
                    (None, None)
                },
                None,
                None,
            );
        } else if let (Some(path), Some(owner)) = (file.path.clone(), self.key.clone()) {
            let label = title.clone();
            self.view(
                ui,
                shared,
                title,
                |form| {
                    let body = form.body();
                    (Some(form.window().add(body, TextArea::lines(10, 20).label(label).read_only())), None)
                },
                None,
                Some(path.clone()),
            );
            shared.ask(Request::ReadText { owner, path });
        }
    }

    /// Takes the page's events. `true` if it was one of its own.
    pub(super) fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        if let Some(viewer) = &self.viewer {
            if viewer.dialog.handle(&event).is_some() {
                viewer.dialog.close(ui);
                self.viewer = None;
                return true;
            }
            if let (Event::Activated(id), Some((copy, raw))) = (event, &viewer.copy)
                && id == *copy
            {
                let raw = raw.clone();
                let copy = *copy;
                ui.update(copy, |_, cx| cx.set_clipboard(&raw));
                return true;
            }
        }
        match event {
            Event::Changed(id) if id == self.input => self.edited(ui, shared),
            Event::Pasted(id) if id == self.input => self.pasted(ui, shared),
            Event::Activated(id) if id == self.attach => {
                if !self.locked && let Some(key) = &self.key {
                    shared.file_for = Some(key.clone());
                }
            }
            Event::Activated(id) => {
                if let Some(at) = self.shown_files.iter().position(|card| id == card.remove) {
                    self.remove_file(ui, shared, at);
                } else if let Some(at) = self.shown_files.iter().position(|card| card.open.is_some_and(|open| id == open)) {
                    self.view_file(ui, shared, at);
                } else if let Some(paste) = self.chips.iter().find(|chip| id == chip.open).map(|chip| chip.paste.clone()) {
                    self.view_paste(ui, shared, paste);
                } else if let Some(paste) = self.chips.iter().find(|chip| id == chip.edit).map(|chip| chip.paste.clone()) {
                    self.replace_token(ui, shared, &paste, true);
                } else if let Some(paste) = self.chips.iter().find(|chip| id == chip.remove).map(|chip| chip.paste.clone()) {
                    self.replace_token(ui, shared, &paste, false);
                } else {
                    return false;
                }
            }
            _ => return false,
        }
        true
    }

    /// News of this draft's files.
    pub(super) fn hear<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, news: &News) -> Heard {
        let Some(key) = self.key.clone() else { return Heard::Nothing };
        match news {
            News::Attached(attached) if attached.owner == key => {
                self.attached(ui, shared, attached);
                Heard::Changed
            }
            News::AttachFailed { owner, path, problem } if *owner == key => {
                // One a restored draft has stays, and says so when it's sent.
                if !self.files.iter().any(|file| file.path.as_ref() == Some(path)) {
                    match problem {
                        FileProblem::TooLarge => shared.say(ui, m::composer_file_too_large()),
                        FileProblem::Unreadable => shared.say(ui, m::composer_cant_read(name_of(path))),
                    }
                }
                Heard::Changed
            }
            News::TextRead { owner, path, text } if *owner == key => {
                if let Some(viewer) = &mut self.viewer
                    && viewer.waiting.as_ref() == Some(path)
                    && let Some(field) = viewer.text
                {
                    viewer.waiting = None;
                    ui.update(field, |field, cx| field.set_text(cx, text));
                }
                Heard::Nothing
            }
            News::Image { blob, picture: Some(picture) } => {
                let mut found = false;
                for file in self.files.iter_mut().filter(|file| file.path.is_none() && file.blob.as_ref() == Some(blob)) {
                    file.picture = Some(picture.clone());
                    found = true;
                }
                if found {
                    self.show_parts(ui);
                }
                Heard::Nothing
            }
            _ => Heard::Nothing,
        }
    }

    fn attached<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, attached: &Attached) {
        // A restored draft's file, whose picture wasn't kept. It may have changed since.
        if let Some(file) = self.files.iter_mut().find(|file| file.path.as_ref() == Some(&attached.path)) {
            file.picture = attached.picture.clone();
            file.size = attached.size;
            file.media_type = attached.media_type.clone();
            self.save_parts(ui, shared);
            self.show_parts(ui);
            return;
        }
        let total: u64 = self.files.iter().map(|file| file.size).sum();
        if total + attached.size > MAX_MESSAGE {
            return shared.say(ui, m::composer_file_too_large());
        }
        self.files.push(Attachment {
            name: name_of(&attached.path).to_string(),
            media_type: attached.media_type.clone(),
            size: attached.size,
            path: Some(attached.path.clone()),
            blob: None,
            picture: attached.picture.clone(),
        });
        self.save_parts(ui, shared);
        self.show_parts(ui);
    }

    pub(super) fn show_progress<B: Backend>(&self, ui: &mut Ui<B>, progress: Option<(u64, u64)>) {
        ui.set_visible(self.progress, progress.is_some());
        if let Some((done, total)) = progress {
            ui.update(self.progress, |bar, _| bar.set_progress(done, total.max(1)));
        }
    }
}

/// What a send is doing.
#[derive(Clone, PartialEq, Debug)]
enum Phase {
    /// Its files are going up.
    Uploading,
    /// It's been asked, by this id.
    Sending { client_id: String, payload: Value, checking: bool },
    /// No answer that says whether it arrived. Only the same id may go again.
    Unconfirmed { client_id: String, payload: Value },
}

/// A send that isn't finished, whether its task is on show or not.
struct Flight {
    session: String,
    phase: Phase,
    uploads: Option<Uploads>,
    expansion: Expansion,
}

/// A message on its way, so that what shows the task can show it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Sent {
    pub(super) session: String,
    pub(super) payload: Value,
    pub(super) client_id: String,
}

/// Which setting changed.
enum Change {
    Model(String),
    Effort(String),
    Permission(String),
    Fast(bool),
}

/// The message box of a task.
pub(super) struct Composer {
    pane: Id<Column>,
    editing: Id<Column>,
    pub(super) editor: Editor,
    settings: Id<Row>,
    model: Picker,
    effort: Picker,
    permission: Picker,
    fast: Id<Checkbox>,
    note: Id<Label>,
    check: Id<Button>,
    send: Id<Button>,
    stop: Id<Button>,
    /// The task open, and its row if it's been heard of.
    open: Option<String>,
    session: Option<Session>,
    /// What it's been sent, newest first, as far as what shows the task has asked.
    commands: Vec<Command>,
    flights: Vec<Flight>,
    /// Until when Stop waits, and the id of the last Stop.
    stop_guard: Option<u64>,
    stopping: Option<String>,
    /// A change of setting on its way: its id and what it asks for.
    configuring: Option<(String, TaskOptions)>,
    /// The last change of setting that has been sent, to say if it fails.
    configured: Option<String>,
    /// What went wrong last, until something else happens.
    problem: Option<Msg>,
    /// Whether there was anything to send when last looked at.
    had_content: bool,
    sent: VecDeque<Sent>,
}

/// What a machine offers for a task's harness, if it has said.
fn offered<'a>(shared: &'a Shared, session: &Session) -> Option<&'a AgentModels> {
    let machine = shared.machines.iter().find(|machine| Some(&machine.id) == session.machine_id.as_ref())?;
    machine.models.get(session.harness.as_deref()?)
}

impl Composer {
    pub(super) fn build<B: Backend>(ui: &mut Ui<B>, parent: Id<Column>) -> Self {
        // As wide as the lines of what it's under.
        let pane = ui.add(parent, Column::new().gap(4).most_width(MAX_LINE));
        let editing = ui.add(pane, Column::new().gap(4));
        let settings = ui.add(pane, Row::new().gap(4).wrap());
        ui.set_visible(settings, false);
        let model = Picker::setting(ui, settings, m::composer_model());
        let effort = Picker::setting(ui, settings, m::composer_effort());
        let fast = ui.add(settings, Checkbox::new(m::composer_fast()));
        let permission = Picker::setting(ui, settings, m::composer_permissions());
        let actions = ui.add(pane, Row::new().gap(4));
        let note = ui.add(actions, Label::plain("").color(QUIET));
        ui.set_flex(note, 1);
        let input = TextArea::lines(2, 6).label(m::message()).placeholder(m::message());
        let editor = Editor::build(ui, editing, actions, input);
        let check = ui.add(actions, Button::new(m::composer_check_delivery()));
        ui.set_visible(check, false);
        let send = ui.add(actions, Button::new(m::send()));
        let stop = ui.add(actions, Button::new(m::stop()));
        ui.set_visible(stop, false);
        ui.set_visible(pane, false);
        Self {
            pane,
            editing,
            editor,
            settings,
            model,
            effort,
            permission,
            fast,
            note,
            check,
            send,
            stop,
            open: None,
            session: None,
            commands: Vec::new(),
            flights: Vec::new(),
            stop_guard: None,
            stopping: None,
            configuring: None,
            configured: None,
            problem: None,
            had_content: false,
            sent: VecDeque::new(),
        }
    }

    /// Where the words go, to give it focus.
    pub(super) fn input(&self) -> Id<TextArea> {
        self.editor.input
    }

    /// Shows a task's draft, and what's become of any send it has.
    pub(super) fn open<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, id: &str) {
        self.leave(ui);
        self.open = Some(id.to_string());
        self.editor.open(ui, shared, id);
        // A send from before a restart, which may have arrived. Only Check delivery sends it, by the same id.
        if !self.flights.iter().any(|flight| flight.session == id)
            && let Some(pending) = self.editor.pending()
            && let (Some(client_id), Some(payload)) = (pending.get("clientId").and_then(Value::as_str), pending.get("payload"))
        {
            let phase = Phase::Unconfirmed { client_id: client_id.to_string(), payload: payload.clone() };
            self.flights.push(Flight { session: id.to_string(), phase, uploads: None, expansion: Expansion::default() });
        }
    }

    /// Closes the open task. Its draft stays with it, and anything on its way carries on.
    pub(super) fn leave<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if self.open.take().is_some() {
            self.editor.close(ui);
            self.session = None;
            self.commands.clear();
            self.stop_guard = None;
            self.stopping = None;
            self.configuring = None;
            self.configured = None;
            self.problem = None;
            ui.set_visible(self.pane, false);
        }
    }

    /// The open task's row, whenever it's heard.
    pub(super) fn set_session<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, session: Option<&Session>) {
        self.session = session.cloned();
        self.refresh(ui, shared);
    }

    /// The message that was just sent, if there's one that what shows the task hasn't heard of. It's been asked for already.
    pub(super) fn take_sent(&mut self) -> Option<Sent> {
        self.sent.pop_front()
    }

    /// A message taken back goes back in the box.
    #[allow(dead_code)] // The transcript's Unsend.
    pub(super) fn restore<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, words: &str, files: Vec<Attachment>) {
        self.editor.restore(ui, shared, words, files);
        self.refresh(ui, shared);
    }

    fn rules(&self, shared: &Shared) -> Option<ComposerRules> {
        self.session.as_ref().map(|session| composer(session, offered(shared, session).is_some()))
    }

    fn flight(&self) -> Option<&Flight> {
        let open = self.open.as_ref()?;
        self.flights.iter().find(|flight| flight.session == *open)
    }

    /// Everything that shows follows from where things stand.
    fn refresh<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let Some(session) = self.session.clone() else {
            ui.set_visible(self.pane, false);
            return;
        };
        let models = offered(shared, &session).cloned();
        let rules = composer(&session, models.is_some());
        let flight = self.flight();
        let (on_its_way, unconfirmed, checking) = match flight.map(|flight| &flight.phase) {
            Some(Phase::Unconfirmed { .. }) => (true, true, false),
            Some(Phase::Sending { checking, .. }) => (true, false, *checking),
            Some(Phase::Uploading) => (true, false, false),
            None => (false, false, false),
        };
        let uploading = flight.and_then(|flight| flight.uploads.as_ref()).filter(|_| matches!(flight.map(|f| &f.phase), Some(Phase::Uploading))).map(Uploads::progress);
        self.editor.set_locked(ui, on_its_way);
        self.editor.show_progress(ui, uploading);
        let has_words = self.editor.has_content(ui);
        self.had_content = has_words;
        let reading = self.editor.reading(shared);
        let running = session.state == "running";
        let show_stop = running && !on_its_way && !reading && !has_words;
        // What's being written stays, for when it can go.
        let writing = rules.can_send || has_words;
        ui.set_visible(self.pane, writing || (show_stop && rules.can_interrupt));
        ui.set_visible(self.editing, writing);
        self.editor.show_attach(ui, rules.can_send);
        ui.set_visible(self.send, writing && !show_stop);
        ui.set_visible(self.stop, show_stop);
        ui.set_visible(self.check, unconfirmed || checking);
        ui.set_enabled(self.send, rules.can_send && !on_its_way && !reading && has_words);
        ui.set_enabled(self.check, unconfirmed && rules.can_send);
        let stop = self.stopping.as_ref().and_then(|id| self.commands.iter().find(|c| c.client_message_id.as_ref() == Some(id)));
        let waiting_on_stop = stop.is_some_and(|stop| stop_pending(&session, &self.commands, stop));
        ui.set_enabled(self.stop, show_stop && rules.can_interrupt && !waiting_on_stop && self.stop_guard.is_none());
        // Keep the note quiet unless there's something to say.
        let stop_failed = stop.filter(|stop| matches!(stop.state.as_str(), "failed" | "expired")).map(|stop| match &stop.error {
            Some(why) if !why.is_empty() => m::couldnt_stop_because(why.as_str()),
            _ => m::couldnt_stop(),
        });
        let configure_failed = self.configured.as_ref().and_then(|id| self.commands.iter().find(|c| c.client_message_id.as_ref() == Some(id))).filter(|c| matches!(c.state.as_str(), "failed" | "expired")).map(|c| match &c.error {
            Some(why) if !why.is_empty() => m::composer_not_changed_because(why.as_str()),
            _ => m::composer_not_changed(),
        });
        let note = if !rules.can_send && has_words {
            Some(m::composer_cant_send())
        } else if unconfirmed {
            Some(m::composer_unconfirmed())
        } else if checking {
            Some(m::composer_checking())
        } else if uploading.is_some() {
            Some(m::composer_uploading())
        } else if on_its_way {
            // The transcript says so.
            None
        } else if let Some(problem) = self.problem.clone().or(stop_failed).or(configure_failed) {
            Some(problem)
        } else if rules.resume {
            Some(m::will_resume())
        } else if session.control.send_as.as_deref() == Some("peer") {
            Some(m::composer_peer())
        } else if session.control.via.as_deref() == Some("queue") {
            Some(m::composer_queue())
        } else {
            None
        };
        ui.update(self.note, |label, _| match note {
            Some(note) => label.set_message(note),
            None => label.set_plain(""),
        });
        let configurable = rules.can_send && rules.configurable;
        ui.set_visible(self.settings, configurable);
        if let (true, Some(models)) = (configurable, models) {
            self.show_settings(ui, &session, &rules, &models);
        }
    }

    /// What the task runs with, with what's on its way to changing it.
    fn current_settings(&self, session: &Session) -> Settings {
        session_settings(session, &self.commands)
    }

    fn show_settings<B: Backend>(&mut self, ui: &mut Ui<B>, session: &Session, rules: &ComposerRules, models: &AgentModels) {
        let mut settings = self.current_settings(session);
        if let Some((_, asked)) = &self.configuring {
            settings.model = asked.model.clone().or(settings.model);
            settings.effort = asked.effort.clone().or(settings.effort);
            settings.permission_mode = asked.permission_mode.clone().or(settings.permission_mode);
            settings.fast_mode = asked.fast_mode.or(settings.fast_mode);
        }
        let model = match_model(models, settings.model.as_deref());
        let chosen = model.as_deref();
        self.model.fill(ui, with_current(model_choices(models), chosen), chosen);
        let efforts = with_current(plain_choices(&efforts_of(models, chosen)), settings.effort.as_deref());
        self.effort.fill(ui, efforts, settings.effort.as_deref());
        let permission = settings.permission_mode.as_deref();
        self.permission.fill(ui, with_current(permission_choices(models), permission), permission);
        ui.set_visible(self.model.select, self.model.has_choices());
        ui.set_visible(self.effort.select, self.effort.has_choices());
        ui.set_visible(self.permission.select, !models.permission_modes.is_empty());
        let fast = rules.fast_mode_available && model_info(models, chosen).is_some_and(|model| model.supports_fast_mode);
        ui.set_visible(self.fast, fast);
        ui.update(self.fast, |check, _| check.set_checked(settings.fast_mode == Some(true)));
        let idle = self.configuring.is_none();
        for picker in [self.model.select, self.effort.select, self.permission.select] {
            ui.set_enabled(picker, idle);
        }
        ui.set_enabled(self.fast, idle);
    }

    /// Changes a setting of the task, if that changes anything. `configure` sends only what's different.
    fn configure<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, change: Change) {
        let Some(session) = self.session.clone() else { return };
        let Some(models) = offered(shared, &session).cloned() else { return };
        let rules = composer(&session, true);
        if self.configuring.is_some() || !rules.configurable {
            return;
        }
        let current = self.current_settings(&session);
        let mut chosen = Settings {
            model: match_model(&models, current.model.as_deref()),
            effort: current.effort.clone(),
            fast_mode: Some(current.fast_mode == Some(true)),
            permission_mode: current.permission_mode.clone(),
        };
        match change {
            Change::Model(model) => chosen.model = Some(model),
            Change::Effort(effort) => {
                if !efforts_of(&models, chosen.model.as_deref()).contains(&effort) {
                    return;
                }
                chosen.effort = Some(effort);
            }
            Change::Permission(mode) => chosen.permission_mode = Some(mode),
            Change::Fast(fast) => chosen.fast_mode = Some(fast),
        }
        let options = patch(&models, &current, &chosen, rules.fast_mode_available);
        if options == TaskOptions::default() {
            return;
        }
        let client_id = shared.new_id();
        self.configuring = Some((client_id.clone(), options.clone()));
        self.configured = Some(client_id.clone());
        self.problem = None;
        shared.ask(Request::Api(Api::Configure { session: session.id.clone(), options, client_id }));
        self.refresh(ui, shared);
    }

    /// Starts sending what's in the box. Files go up first.
    fn start_send<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let Some(id) = self.open.clone() else { return };
        if !self.rules(shared).is_some_and(|rules| rules.can_send) || self.flight().is_some() || self.editor.reading(shared) || !self.editor.has_content(ui) {
            return;
        }
        let expansion = self.editor.expansion(ui);
        let Some(mut uploads) = self.editor.uploads() else { return };
        if expansion.text.is_empty() && uploads.files.is_empty() {
            return;
        }
        self.problem = None;
        self.editor.save(ui, shared);
        shared.say_plain(ui, "");
        let going = uploads.next(shared);
        let mut flight = Flight { session: id, phase: Phase::Uploading, uploads: Some(uploads), expansion };
        if !going {
            self.deliver(ui, shared, &mut flight);
        }
        self.flights.push(flight);
        self.refresh(ui, shared);
    }

    /// Everything's ready. It's sent, with the request saved first so that a restart knows it may have arrived.
    fn deliver<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, flight: &mut Flight) {
        let parts = flight.uploads.take().map_or(Vec::new(), |uploads| uploads.parts());
        let plain = parts.is_empty() && flight.expansion.ranges.is_empty();
        let mut content = parts;
        if !flight.expansion.text.is_empty() {
            content.push(OutPart::Text(flight.expansion.text.clone()));
        }
        let message = Message { content, pastes: flight.expansion.ranges.clone(), options: TaskOptions::default() };
        let payload = message.payload();
        let client_id = shared.new_id();
        let pending = json!({"clientId": client_id, "payload": payload});
        if self.open.as_ref() == Some(&flight.session) {
            self.editor.set_pending(ui, shared, Some(pending));
        } else {
            set_pending_in_store(shared, &flight.session, Some(pending));
        }
        shared.store.save_now();
        let session = flight.session.clone();
        self.sent.push_back(Sent { session: session.clone(), payload: payload.clone(), client_id: client_id.clone() });
        shared.ask(if plain {
            Request::Send { session, text: flight.expansion.text.clone(), client_id: client_id.clone() }
        } else {
            Request::SendMessage { session, payload: payload.clone(), client_id: client_id.clone() }
        });
        flight.phase = Phase::Sending { client_id, payload, checking: false };
    }

    /// Sends what may have arrived again, by the same id: if it did, the server has nothing to do.
    fn check_delivery<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let Some(open) = self.open.clone() else { return };
        let Some(flight) = self.flights.iter_mut().find(|flight| flight.session == open) else { return };
        let Phase::Unconfirmed { client_id, payload } = flight.phase.clone() else { return };
        self.sent.push_back(Sent { session: open.clone(), payload: payload.clone(), client_id: client_id.clone() });
        shared.ask(Request::SendMessage { session: open, payload: payload.clone(), client_id: client_id.clone() });
        flight.phase = Phase::Sending { client_id, payload, checking: true };
        self.refresh(ui, shared);
    }

    fn interrupt<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let Some(session) = self.open.clone() else { return };
        let client_id = shared.new_id();
        self.stopping = Some(client_id.clone());
        self.stop_guard = Some(ui.backend().now() + STOP_GUARD);
        self.problem = None;
        shared.ask(Request::Interrupt { session, client_id });
        self.refresh(ui, shared);
    }

    pub(super) fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        if self.editor.handle(ui, shared, event) {
            // Typing changes little of what shows, and comes often.
            let has_content = self.editor.has_content(ui);
            let typing = matches!(event, Event::Changed(_));
            if !typing || has_content != self.had_content || self.problem.is_some() {
                if typing || matches!(event, Event::Pasted(_)) {
                    self.problem = None;
                }
                self.refresh(ui, shared);
            }
            return true;
        }
        match event {
            Event::Submitted(id) if id == self.editor.input => self.start_send(ui, shared),
            Event::Activated(id) if id == self.send => self.start_send(ui, shared),
            Event::Activated(id) if id == self.stop => self.interrupt(ui, shared),
            Event::Activated(id) if id == self.check => self.check_delivery(ui, shared),
            Event::RowChosen(id, row) if id == self.model.select => {
                if let Some(chosen) = self.model.id_of(row).map(str::to_string) {
                    self.configure(ui, shared, Change::Model(chosen));
                }
            }
            Event::RowChosen(id, row) if id == self.effort.select => {
                if let Some(chosen) = self.effort.id_of(row).map(str::to_string) {
                    self.configure(ui, shared, Change::Effort(chosen));
                }
            }
            Event::RowChosen(id, row) if id == self.permission.select => {
                if let Some(chosen) = self.permission.id_of(row).map(str::to_string) {
                    self.configure(ui, shared, Change::Permission(chosen));
                }
            }
            Event::Changed(id) if id == self.fast => {
                let on = ui.get(self.fast).is_some_and(Checkbox::is_checked);
                self.configure(ui, shared, Change::Fast(on));
            }
            _ => return false,
        }
        true
    }

    pub(super) fn news<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, news: &News) {
        match self.editor.hear(ui, shared, news) {
            Heard::Changed => self.refresh(ui, shared),
            Heard::Nothing | Heard::Uploaded | Heard::UploadFailed(_) => {}
        }
        match news {
            News::Sent { client_id, session } => self.sent_news(ui, shared, session, client_id),
            News::SendRefused { client_id, why, .. } => {
                let found = self.flights.iter().position(|flight| matches!(&flight.phase, Phase::Sending { client_id: id, .. } if id == client_id));
                if let Some(at) = found {
                    let flight = self.flights.remove(at);
                    if self.open.as_ref() == Some(&flight.session) {
                        self.problem = Some(m::composer_problem(why.as_str()));
                        self.editor.set_pending(ui, shared, None);
                        self.refresh(ui, shared);
                    } else {
                        set_pending_in_store(shared, &flight.session, None);
                    }
                }
            }
            News::SendFailed { client_id, .. } => {
                let found = self.flights.iter_mut().find(|flight| matches!(&flight.phase, Phase::Sending { client_id: id, .. } if id == client_id));
                if let Some(flight) = found
                    && let Phase::Sending { client_id, payload, .. } = flight.phase.clone()
                {
                    flight.phase = Phase::Unconfirmed { client_id, payload };
                    self.refresh(ui, shared);
                }
            }
            News::Uploading { .. } | News::Uploaded { .. } | News::UploadFailed { .. } => self.upload_news(ui, shared, news),
            News::Command(command) => {
                if self.session.as_ref().is_some_and(|session| command.session_id.as_ref() == Some(&session.id)) {
                    self.keep_command(command.clone());
                    self.refresh(ui, shared);
                }
            }
            News::Answer(Answer::Commands { session, commands }) if self.open.as_ref() == Some(session) => {
                self.commands = commands.clone();
                self.refresh(ui, shared);
            }
            News::Answer(Answer::Command(command)) => {
                let mine = self.configuring.as_ref().is_some_and(|(id, _)| command.client_message_id.as_ref() == Some(id));
                if mine {
                    self.configuring = None;
                    self.keep_command(command.clone());
                    self.refresh(ui, shared);
                }
            }
            News::ApiFailed { call: Api::Configure { client_id, .. }, why, .. } if self.configuring.as_ref().is_some_and(|(id, _)| id == client_id) => {
                self.configuring = None;
                self.problem = Some(m::composer_not_changed_because(why.as_str()));
                self.refresh(ui, shared);
            }
            _ => {}
        }
    }

    fn keep_command(&mut self, command: Command) {
        match self.commands.iter_mut().find(|known| known.id == command.id) {
            Some(known) => *known = command,
            // Newest first.
            None => self.commands.insert(0, command),
        }
    }

    fn sent_news<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, session: &str, client_id: &str) {
        let found = self.flights.iter().position(|flight| matches!(&flight.phase, Phase::Sending { client_id: id, .. } if id == client_id));
        let Some(at) = found else { return };
        self.flights.remove(at);
        if self.open.as_deref() == Some(session) {
            self.editor.clear(ui, shared);
            self.stop_guard = Some(ui.backend().now() + STOP_GUARD);
            self.refresh(ui, shared);
        } else {
            shared.store.set_draft(session, "");
            shared.store.set_draft_parts(session, None);
        }
    }

    fn upload_news<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, news: &News) {
        for at in 0..self.flights.len() {
            let heard = match &mut self.flights[at].uploads {
                Some(uploads) => uploads.hear(shared, news),
                None => Heard::Nothing,
            };
            match heard {
                Heard::Nothing => continue,
                Heard::Changed => {}
                Heard::Uploaded => {
                    let mut flight = self.flights.remove(at);
                    self.deliver(ui, shared, &mut flight);
                    self.flights.insert(at, flight);
                }
                Heard::UploadFailed(why) => {
                    let flight = self.flights.remove(at);
                    if self.open.as_ref() == Some(&flight.session) {
                        self.problem = Some(m::composer_upload_failed(why.as_str()));
                    }
                }
            }
            self.refresh(ui, shared);
            return;
        }
    }

    pub(super) fn wake_at(&self) -> Option<u64> {
        self.stop_guard
    }

    pub(super) fn tick<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, now: u64) {
        if self.stop_guard.is_some_and(|at| at <= now) {
            self.stop_guard = None;
            self.refresh(ui, shared);
        }
    }
}

/// Changes the send saved with a draft that isn't on show.
fn set_pending_in_store(shared: &mut Shared, key: &str, pending: Option<Value>) {
    let mut parts = shared.store.draft_parts(key).cloned().unwrap_or_else(|| json!({}));
    parts["pending"] = pending.unwrap_or(Value::Null);
    let empty = |name: &str| parts.get(name).is_none_or(|part| part.is_null() || part.as_object().is_some_and(|o| o.is_empty()) || part.as_array().is_some_and(|a| a.is_empty()));
    let nothing = empty("pending") && empty("pastes") && empty("files");
    shared.store.set_draft_parts(key, (!nothing).then_some(parts));
}

/// The window that chooses a file to attach. The program holds it, and waits on it along with the main one.
#[derive(Default)]
pub(super) struct FilePicker {
    dialog: Option<FileDialog>,
    owner: String,
    /// What's been listed, until the window can show it.
    listed: Option<(String, Vec<FileEntry>)>,
}
impl FilePicker {
    pub(super) fn open<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) -> Option<Ui<B>> {
        let owner = shared.file_for.take()?;
        let opened = ui.open_child(FILE_WINDOW.0, FILE_WINDOW.1, &m::composer_attach_file(), Relation::Modal);
        let Ok(mut window) = opened else {
            shared.say(ui, m::composer_no_room());
            return None;
        };
        let dialog = FileDialog::open(&mut window);
        self.dialog = Some(dialog.action(&mut window, m::composer_attach()));
        self.owner = owner;
        self.listed = None;
        shared.ask(Request::ListFiles(String::new()));
        Some(window)
    }
    pub(super) fn listed(&mut self, folder: String, entries: Vec<FileEntry>) {
        if self.dialog.is_some() {
            self.listed = Some((folder, entries));
        }
    }
    /// Shows what's been listed.
    pub(super) fn sync<B: Backend>(&mut self, window: &mut Ui<B>) {
        if let (Some(dialog), Some((folder, entries))) = (&mut self.dialog, self.listed.take()) {
            dialog.show(window, &folder, entries);
        }
    }
    /// What happened in its window. `false` once the window should close.
    pub(super) fn handle<B: Backend>(&mut self, window: &mut Ui<B>, shared: &mut Shared, event: &Event) -> bool {
        let Some(dialog) = &mut self.dialog else { return false };
        match dialog.handle(window, event) {
            Some(FileChoice::List(folder)) => shared.ask(Request::ListFiles(folder)),
            Some(FileChoice::Chosen(path)) => {
                let owner = core::mem::take(&mut self.owner);
                shared.attaching.push((owner.clone(), path.clone()));
                shared.ask(Request::Attach { owner, path });
                self.dialog = None;
            }
            Some(FileChoice::Cancel) => self.dialog = None,
            None => {}
        }
        self.dialog.is_some()
    }
}
