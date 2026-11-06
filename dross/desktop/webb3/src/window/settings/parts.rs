//! What Settings' pages are made of.
use alloc::{string::{String, ToString}, vec::Vec};
use super::super::Shared;
use crate::{m, rules, rules::Age, words};
use oscar_ui::{
    AnyId, Backend, Id, Msg, Ui,
    widgets::{Align, Button, Column, Frame, Label, Row, Scroll, Stack},
};

/// What's less important than the text around it, but still to be read. The window's own quiet color is for short labels.
pub(super) const QUIET: u32 = 0x383838;
const HEADING: u32 = 15;
/// How far in the choices under another choice are.
const INDENT: u32 = 19;

/// A page: a line that says how things went, above what scrolls. Everything goes in `body`.
pub(super) struct Page {
    status: Id<Label>,
    pub(super) body: Id<Column>,
}
impl Page {
    pub(super) fn build<B: Backend>(ui: &mut Ui<B>, stack: Id<Stack>) -> Self {
        let page = ui.add(stack, Column::new().gap(6));
        let status = ui.add(page, Label::plain(""));
        ui.set_visible(status, false);
        let scroll = ui.add(page, Scroll::new());
        ui.set_flex(scroll, 1);
        let body = ui.add(scroll, Column::new().padding(2).gap(10));
        Self { status, body }
    }
    pub(super) fn say<B: Backend>(&self, ui: &mut Ui<B>, message: Msg) {
        ui.update(self.status, |status, _| status.set_message(message));
        ui.set_visible(self.status, true);
    }
    /// The server's words, or the network's.
    pub(super) fn say_plain<B: Backend>(&self, ui: &mut Ui<B>, text: &str) {
        ui.update(self.status, |status, _| status.set_plain(text));
        ui.set_visible(self.status, !text.is_empty());
    }
    pub(super) fn quiet<B: Backend>(&self, ui: &mut Ui<B>) {
        self.say_plain(ui, "");
    }
}

pub(super) fn heading<B: Backend>(ui: &mut Ui<B>, parent: Id<Column>, title: Msg) -> Id<Label> {
    ui.add(parent, Label::new(title).size(HEADING))
}

/// Instructions or a note, in the quieter color.
pub(super) fn note<B: Backend>(ui: &mut Ui<B>, parent: Id<Column>, words: Msg) -> Id<Label> {
    ui.add(parent, Label::new(words).color(QUIET))
}

/// A note that can change, as what the server says does. It takes no room until it's told something.
pub(super) fn line<B: Backend>(ui: &mut Ui<B>, parent: Id<Column>) -> Id<Label> {
    let label = ui.add(parent, Label::plain("").color(QUIET));
    ui.set_visible(label, false);
    label
}

/// Says this, or with `None` nothing, in a `line`.
pub(super) fn set_line<B: Backend>(ui: &mut Ui<B>, label: Id<Label>, words: Option<Msg>) {
    ui.set_visible(label, words.is_some());
    if let Some(words) = words {
        ui.update(label, |label, _| label.set_message(words));
    }
}

/// The same with someone else's words. Nothing to say takes no room.
pub(super) fn set_plain_line<B: Backend>(ui: &mut Ui<B>, label: Id<Label>, words: &str) {
    ui.set_visible(label, !words.is_empty());
    ui.update(label, |label, _| label.set_plain(words));
}

/// A panel of things that belong together, under a heading if it has one. Add them to the column this returns.
pub(super) fn group<B: Backend>(ui: &mut Ui<B>, parent: Id<Column>, title: Option<Msg>) -> Id<Column> {
    let face = ui.theme().face;
    let frame = ui.add(parent, Frame::sunken().color(face).padding(2));
    let column = ui.add(frame, Column::new().padding(8).gap(6));
    if let Some(title) = title {
        heading(ui, column, title);
    }
    column
}

/// A column set in from what's above it, as choices that depend on another are.
pub(super) fn indented<B: Backend>(ui: &mut Ui<B>, parent: Id<Column>) -> Id<Column> {
    let row = ui.add(parent, Row::new().gap(0).align(Align::Start));
    let space = ui.add(row, Column::new());
    ui.set_min_size(space, INDENT, 0);
    let column = ui.add(row, Column::new().gap(6));
    ui.set_flex(column, 1);
    column
}

/// A row of buttons that wraps if it must.
pub(super) fn buttons<B: Backend>(ui: &mut Ui<B>, parent: Id<Column>) -> Id<Row> {
    ui.add(parent, Row::new().gap(4).wrap())
}

/// A command shown with a button that copies it.
pub(super) struct Code {
    label: Id<Label>,
    button: Id<Button>,
}

/// Copy buttons, and what each copies.
#[derive(Default)]
pub(super) struct Copies(Vec<(Id<Button>, String)>);
impl Copies {
    pub(super) fn code<B: Backend>(&mut self, ui: &mut Ui<B>, parent: Id<Column>, text: &str) -> Code {
        let row = ui.add(parent, Row::new().gap(8).align(Align::Start));
        let label = ui.add(row, Label::plain(text).mono());
        ui.set_flex(label, 1);
        let button = ui.add(row, Button::new(m::settings_copy()));
        self.0.push((button, text.to_string()));
        Code { label, button }
    }
    /// A button that copies this.
    pub(super) fn button<B: Backend>(&mut self, ui: &mut Ui<B>, parent: Id<Row>, label: Msg, text: &str) -> Id<Button> {
        let button = ui.add(parent, Button::new(label));
        self.0.push((button, text.to_string()));
        button
    }
    /// Changes what a code row shows and copies.
    pub(super) fn set_code<B: Backend>(&mut self, ui: &mut Ui<B>, code: &Code, text: &str) {
        ui.update(code.label, |label, _| label.set_plain(text));
        self.set_copied(code.button, text);
    }
    /// Changes what a button copies.
    pub(super) fn set_copied(&mut self, id: Id<Button>, text: &str) {
        if let Some((_, copied)) = self.0.iter_mut().find(|(button, _)| *button == id) {
            *copied = text.to_string();
        }
    }
    /// Copies what the button's for, if it's one of these.
    pub(super) fn handle<B: Backend>(&self, ui: &mut Ui<B>, shared: &Shared, id: AnyId) -> bool {
        let Some((button, text)) = self.0.iter().find(|(button, _)| id == *button) else { return false };
        ui.update(*button, |_, cx| cx.set_clipboard(text));
        shared.say(ui, m::settings_copied());
        true
    }
}

/// `first · second`, in the window's direction.
pub(super) fn joined<B: Backend>(ui: &Ui<B>, parts: &[Msg]) -> Msg {
    let intl = ui.intl();
    let mut words = String::new();
    for part in parts {
        let part = intl.format(part);
        words = if words.is_empty() { part } else { intl.format(&m::settings_joined(words.as_str(), part.as_str())) };
    }
    m::settings_value(words.as_str())
}

/// How long ago something was, for a message to say.
pub(super) enum Ago {
    JustNow,
    Since(String),
    On(String),
}
/// `None` if that can't be said, because it never happened or this machine has no clock.
pub(super) fn ago<B: Backend>(ui: &Ui<B>, at: Option<i64>, now: Option<i64>) -> Option<Ago> {
    let age = rules::age(at, now)?;
    let said = ui.intl().format(&words::age(age));
    Some(match age {
        Age::Now => Ago::JustNow,
        Age::On(_) => Ago::On(said),
        _ => Ago::Since(said),
    })
}

/// A moment, labeled as UTC.
pub(super) fn when(ms: i64) -> String {
    let time = rules::utc_time(ms);
    format!("{}-{:02}-{:02} {}", time.year, time.month, time.day, words::clock(time))
}

/// When a control was used to make a change, everything on its page is held until the change is finished, and the
/// keyboard belongs back on it then.
#[derive(Default)]
pub(super) struct FocusBack(Option<AnyId>);
impl FocusBack {
    pub(super) fn set(&mut self, id: impl Into<AnyId>) {
        self.0 = Some(id.into());
    }
    pub(super) fn restore<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if let Some(id) = self.0.take() {
            ui.focus(id);
        }
    }
}
