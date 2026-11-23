//! The pages, one file each. Every page is a `Frame`: its name, a line for what went wrong, and its body.
pub mod accessibility;
pub mod about;
pub mod apps;
pub mod all_settings;
pub mod bluetooth;
pub mod date_time;
pub mod display;
pub mod keyboard;
pub mod permissions;
pub mod pointer;
pub mod sound;
pub mod wifi;

use crate::ROW;
use alloc::string::String;
use oscar_intl::Msg;
use oscar_settingsd::wire::Described;
use oscar_ui::{
    AnyId, Backend, Id, Ui,
    widgets::{Column, Grid, Label, Row, Scroll, Stack},
};

/// How far in from the pane's edges a page is.
const PADDING: u32 = 12;
/// The most a page's lines run across, so a wide window doesn't stretch them.
const LINE: u32 = 560;

pub struct Frame {
    pub heading: Id<Row>,
    pub line: Id<Label>,
    pub body: Id<Column>,
}

impl Frame {
    /// A page that scrolls as a whole.
    pub fn scrolling<B: Backend>(ui: &mut Ui<B>, stack: Id<Stack>, title: Msg) -> Self {
        let scroll = ui.add(stack, Scroll::new());
        let column = ui.add(scroll, Column::new().padding(PADDING).gap(8).most_width(LINE));
        Self::fill_in(ui, column, title)
    }
    /// A page whose body fills the pane, for one with a list that scrolls by itself.
    pub fn filling<B: Backend>(ui: &mut Ui<B>, stack: Id<Stack>, title: Msg) -> Self {
        let column = ui.add(stack, Column::new().padding(PADDING).gap(8));
        let frame = Self::fill_in(ui, column, title);
        ui.set_flex(frame.body, 1);
        frame
    }
    fn fill_in<B: Backend>(ui: &mut Ui<B>, column: Id<Column>, title: Msg) -> Self {
        let heading = ui.add(column, Row::new().gap(8));
        ui.set_min_size(heading, 0, ROW);
        let name = ui.add(heading, Label::new(title));
        ui.set_flex(name, 1);
        let line = ui.add(column, Label::plain(""));
        ui.set_visible(line, false);
        let body = ui.add(column, Column::new().gap(8));
        Self { heading, line, body }
    }
    /// Shows one line under the name, or none.
    pub fn say<B: Backend>(&self, ui: &mut Ui<B>, line: Option<Msg>) {
        ui.set_visible(self.line, line.is_some());
        match line {
            Some(line) => ui.update(self.line, |label, _| label.set_message(line)),
            None => ui.update(self.line, |label, _| label.set_plain("")),
        };
    }
}

/// A grid of labels and the controls they name, lined up.
pub fn form<B: Backend>(ui: &mut Ui<B>, body: Id<Column>) -> Id<Grid> {
    ui.add(body, Grid::new(2).gap(8))
}
/// A row of a form: its label, and the control after it, which takes the room left.
pub fn field<B: Backend, W: oscar_ui::Widget>(ui: &mut Ui<B>, grid: Id<Grid>, label: Msg, control: W) -> (Id<Label>, Id<W>) {
    let label = ui.add(grid, Label::new(label));
    let control = ui.add(grid, control);
    ui.set_flex(control, 1);
    ui.set_min_size(control, 0, ROW);
    (label, control)
}
/// A row of a form whose control names itself, as a checkbox does.
pub fn unlabelled<B: Backend, W: oscar_ui::Widget>(ui: &mut Ui<B>, grid: Id<Grid>, control: W) -> (Id<Label>, Id<W>) {
    let label = ui.add(grid, Label::plain(""));
    let control = ui.add(grid, control);
    ui.set_flex(control, 1);
    ui.set_min_size(control, 0, ROW);
    (label, control)
}
/// Shows or hides a row of a form.
pub fn show_row<B: Backend>(ui: &mut Ui<B>, row: (impl Into<AnyId>, impl Into<AnyId>), shown: bool) {
    ui.set_visible(row.0, shown);
    ui.set_visible(row.1, shown);
}

/// A key's value, where it is described.
pub fn value<'a>(values: &'a [Described], key: &str) -> Option<&'a str> {
    values.iter().find(|d| d.name == key).map(|d| d.value.as_str())
}
pub fn number(values: &[Described], key: &str) -> Option<i64> {
    value(values, key)?.parse().ok()
}
pub fn set(key: &str, value: impl Into<String>) -> crate::Request {
    crate::Request::Set(String::from(key), value.into())
}
