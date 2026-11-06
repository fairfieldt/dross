//! The one place that uses `List`. A section says what its rows are; this turns them into what the control shows.
use alloc::{string::String, vec::Vec};
use crate::route::Route;
use oscar_ui::{Backend, Id, Ui, widgets::{List, ListRow}};

/// One row of the list beside a section's page.
pub(super) struct Row {
    pub(super) title: String,
    pub(super) detail: String,
    /// What it opens. A heading opens nothing.
    pub(super) route: Option<Route>,
    /// How many levels it's under another row.
    pub(super) depth: usize,
}
impl Row {
    pub(super) fn heading(title: String) -> Self {
        Self { title, detail: String::new(), route: None, depth: 0 }
    }
    pub(super) fn item(title: String, detail: String, route: Route) -> Self {
        Self { title, detail, route: Some(route), depth: 0 }
    }
    pub(super) fn at_depth(mut self, depth: usize) -> Self {
        self.depth = depth;
        self
    }
}

/// Shows a section's rows. The row of the place that's open is the selected one. A row is known by where it leads, or
/// a heading by its words, and rows that come out the same stay apart by their place.
pub(super) fn show_rows<B: Backend>(ui: &mut Ui<B>, list: Id<List>, rows: &[Row], open: &Route) {
    let key = |at: usize, row: &Row| match &row.route {
        Some(route) => format!("{}#{at}", route.to_hash()),
        None => format!("heading {}", row.title),
    };
    let selected = rows.iter().enumerate().find(|(_, row)| row.route.as_ref() == Some(open)).map(|(at, row)| key(at, row));
    let shown = rows
        .iter()
        .enumerate()
        .map(|(at, row)| match &row.route {
            Some(_) => ListRow::item(key(at, row), row.title.clone()).detail(row.detail.clone()).depth(row.depth as u8),
            None => ListRow::heading(key(at, row), row.title.clone()),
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
    let selected = selected.and_then(|at| names.get(at)).cloned();
    ui.update(list, |list, cx| {
        list.set_rows(cx, shown);
        match &selected {
            Some(key) => list.select_key(key),
            None => list.clear_selection(),
        }
    });
}
