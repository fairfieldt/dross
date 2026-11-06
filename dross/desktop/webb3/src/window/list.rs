//! The one place that uses `List`. A section says what its rows are; this turns them into what the control shows.
use alloc::{format, string::String, vec::Vec};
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
    /// The whole row, for a section that says more than these.
    pub(super) shown: Option<ListRow>,
}
impl Row {
    pub(super) fn heading(title: String) -> Self {
        Self { title, detail: String::new(), route: None, depth: 0, shown: None }
    }
    pub(super) fn item(title: String, detail: String, route: Route) -> Self {
        Self { title, detail, route: Some(route), depth: 0, shown: None }
    }
    /// A row as the list has them, and what it opens, if it opens anything.
    pub(super) fn custom(shown: ListRow, route: Option<Route>) -> Self {
        Self { title: String::new(), detail: String::new(), route, depth: 0, shown: Some(shown) }
    }
    pub(super) fn at_depth(mut self, depth: usize) -> Self {
        self.depth = depth;
        self
    }
}

/// A row is known by what it says it is, or what it opens, and a heading by what it says.
fn key(row: &Row) -> String {
    match (&row.shown, &row.route) {
        (Some(shown), _) => shown.key.clone(),
        (None, Some(route)) => route.to_hash(),
        (None, None) => format!("heading {}", row.title),
    }
}

/// Shows a section's rows. The row of the place that's open is the selected one.
pub(super) fn show_rows<B: Backend>(ui: &mut Ui<B>, list: Id<List>, rows: &[Row], open: &Route) {
    let selected = rows.iter().find(|row| row.route.as_ref() == Some(open)).map(key);
    let shown = rows
        .iter()
        .map(|row| match (&row.shown, &row.route) {
            (Some(shown), _) => shown.clone(),
            (None, Some(_)) if row.detail.is_empty() => ListRow::item(key(row), row.title.clone()).depth(row.depth as u8),
            (None, Some(_)) => ListRow::item(key(row), row.title.clone()).depth(row.depth as u8).detail(row.detail.clone()),
            (None, None) => ListRow::heading(key(row), row.title.clone()),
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

/// The place of the row next to the open one, going by what opens anything. With none open, it's the first. It stops at
/// the ends.
pub(super) fn beside<'a>(rows: &'a [Row], open: &Route, forward: bool) -> Option<&'a Route> {
    let places: Vec<&Route> = rows.iter().filter_map(|row| row.route.as_ref()).collect();
    let next = match places.iter().position(|place| *place == open) {
        Some(at) if forward => (at + 1).min(places.len().checked_sub(1)?),
        Some(at) => at.saturating_sub(1),
        None => 0,
    };
    places.get(next).copied()
}

/// Brings the row of this place into view.
pub(super) fn reveal<B: Backend>(ui: &mut Ui<B>, list: Id<List>, rows: &[Row], place: &Route) {
    if let Some(row) = rows.iter().find(|row| row.route.as_ref() == Some(place)) {
        let key = key(row);
        ui.update(list, |list, cx| list.ensure_visible(cx, &key));
    }
}
