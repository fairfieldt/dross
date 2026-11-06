//! The one place that uses `List`. A section says what its rows are; this turns them into what the control shows.
use alloc::{format, string::String, vec::Vec};
use crate::route::Route;
use oscar_ui::{Backend, Id, Ui, widgets::{List, ListRow}};

/// One row of the list beside a section's page.
pub(super) struct Row {
    /// What shows, which has its key.
    pub(super) shown: ListRow,
    /// What it opens. A heading opens nothing.
    pub(super) route: Option<Route>,
}
impl Row {
    pub(super) fn heading(title: String) -> Self {
        Self { shown: ListRow::heading(format!("heading {title}"), title), route: None }
    }
    pub(super) fn item(title: String, detail: String, route: Route) -> Self {
        // A row is known by what it opens. A permission has no link of its own.
        let key = match &route {
            Route::Permission(id) => format!("permission {id}"),
            route => route.to_hash(),
        };
        let shown = ListRow::item(key, title);
        let shown = if detail.is_empty() { shown } else { shown.detail(detail) };
        Self { shown, route: Some(route) }
    }
    /// Says something, such as "No notes yet.", in place of the rows.
    pub(super) fn message(title: String) -> Self {
        Self { shown: ListRow::message(format!("message {title}"), title), route: None }
    }
    /// A row with more to it than those, which says what it's known by.
    pub(super) fn of(shown: ListRow, route: Option<Route>) -> Self {
        Self { shown, route }
    }
    pub(super) fn at_depth(mut self, depth: usize) -> Self {
        self.shown.depth = depth.min(u8::MAX as usize) as u8;
        self
    }
    pub(super) fn trailing(mut self, text: String) -> Self {
        self.shown.trailing = text;
        self
    }
}

/// Shows a section's rows. The row of the place that's open is the selected one. Says what each row opens.
pub(super) fn show_rows<B: Backend>(ui: &mut Ui<B>, list: Id<List>, rows: Vec<Row>, open: &Route) -> Vec<Option<Route>> {
    let selected = rows.iter().find(|row| row.route.as_ref() == Some(open)).map(|row| row.shown.key.clone());
    let (shown, routes) = rows.into_iter().map(|row| (row.shown, row.route)).unzip();
    replace(ui, list, shown, selected.as_deref());
    routes
}

/// Gives a list these rows. If it would look just as it does it's left alone, since changing a control redraws it, and
/// most of what the server says of tasks doesn't change what a list shows.
pub(super) fn replace<B: Backend>(ui: &mut Ui<B>, list: Id<List>, rows: Vec<ListRow>, selected: Option<&str>) {
    let same = ui.get(list).is_some_and(|now| {
        now.len() == rows.len() && now.selected_key() == selected && rows.iter().enumerate().all(|(at, row)| now.row(at) == Some(row))
    });
    if same {
        return;
    }
    ui.update(list, |list, cx| {
        list.set_rows(cx, rows);
        match selected {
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
