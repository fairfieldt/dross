//! The one place that uses `List`. A section says what its rows are; this turns them into what the control shows.
use alloc::{format, string::String, vec::Vec};
use crate::route::Route;
use oscar_ui::{Backend, Id, Ui, widgets::{List, ListRow, Mark, RichLine}};

/// One row of the list beside a section's page.
pub(super) struct Row {
    pub(super) title: String,
    pub(super) detail: RichLine,
    /// What it opens. A heading opens nothing.
    pub(super) route: Option<Route>,
    /// How many levels it's under another row.
    pub(super) depth: usize,
    /// It says something, such as "No notes yet.", rather than naming what's below it.
    pub(super) message: bool,
    /// Quiet, at its end: how old it is.
    pub(super) trailing: String,
    /// Says there's something new.
    pub(super) dot: Option<u32>,
}
impl Row {
    fn new(title: String, detail: RichLine, route: Option<Route>) -> Self {
        Self { title, detail, route, depth: 0, message: false, trailing: String::new(), dot: None }
    }
    pub(super) fn heading(title: String) -> Self {
        Self::new(title, RichLine::new(), None)
    }
    pub(super) fn item(title: String, detail: impl Into<RichLine>, route: Route) -> Self {
        Self::new(title, detail.into(), Some(route))
    }
    pub(super) fn message(title: String) -> Self {
        Self { message: true, ..Self::new(title, RichLine::new(), None) }
    }
    pub(super) fn at_depth(mut self, depth: usize) -> Self {
        self.depth = depth;
        self
    }
    pub(super) fn trailing(mut self, text: String) -> Self {
        self.trailing = text;
        self
    }
    pub(super) fn dot(mut self, color: Option<u32>) -> Self {
        self.dot = color;
        self
    }
}

/// Shows a section's rows. The row of the place that's open is the selected one.
pub(super) fn show_rows<B: Backend>(ui: &mut Ui<B>, list: Id<List>, rows: &[Row], open: &Route) {
    // A row is known by what it opens, and a heading by what it says.
    let key = |row: &Row| match &row.route {
        Some(route) => route.to_hash(),
        None => format!("heading {}", row.title),
    };
    let selected = rows.iter().find(|row| row.route.as_ref() == Some(open)).map(key);
    let shown = rows
        .iter()
        .map(|row| match &row.route {
            Some(_) => {
                let mut shown = ListRow::item(key(row), row.title.clone()).depth(row.depth as u8);
                if !row.detail.text.is_empty() {
                    shown = shown.detail(row.detail.clone());
                }
                if !row.trailing.is_empty() {
                    shown = shown.trailing(row.trailing.clone());
                }
                if let Some(color) = row.dot {
                    shown = shown.mark(Mark::Dot(color));
                }
                shown
            }
            None if row.message => ListRow::message(key(row), row.title.clone()),
            None => ListRow::heading(key(row), row.title.clone()),
        })
        .collect();
    ui.update(list, |list, cx| {
        list.set_rows(cx, shown);
        match &selected {
            Some(key) => list.select_key(key),
            None => list.clear_selection(),
        }
    });
}

/// Shows a list of plain names, as New task's are.
pub(super) fn show_names<B: Backend>(ui: &mut Ui<B>, list: Id<List>, names: &[String], selected: Option<usize>) {
    let shown: Vec<ListRow> = names.iter().map(|name| ListRow::item(name.clone(), name.clone())).collect();
    let selected = selected.and_then(|at| names.get(at));
    ui.update(list, |list, cx| {
        list.set_rows(cx, shown);
        match selected {
            Some(name) => list.select_key(name),
            None => list.clear_selection(),
        }
    });
}
