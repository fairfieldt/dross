//! The clock's time zone.
use crate::{Outcome, m};
use alloc::{string::String, vec::Vec};
use oscar_ui::{
    Backend, Event, Id, Ui,
    widgets::{Button, Column, List, ListRow, Row, Scroll},
};

pub const ZONE_SIZE: (u32, u32) = (280, 360);

/// The clock's time zone: every zone by name, the one in use chosen. Typing a name's first letters finds it.
pub struct ZonePanel {
    list: Id<List>,
    set: Id<Button>,
    chosen: Option<String>,
    /// The zone last shown as the one in use.
    current: String,
}
impl ZonePanel {
    /// A zone's name as it's shown: `America/Los Angeles`.
    pub fn shown(name: &str) -> String {
        name.replace('_', " ")
    }
    /// Builds the panel in `parent`, `current` chosen.
    pub fn build<B: Backend>(ui: &mut Ui<B>, parent: Id<Column>, current: &str) -> Self {
        Self::build_sized(ui, parent, current, 0)
    }
    /// The same, with rows and the button at least `row` high, for a touch screen.
    pub fn build_sized<B: Backend>(ui: &mut Ui<B>, parent: Id<Column>, current: &str, row: u32) -> Self {
        let page = ui.add(parent, Column::new().padding(8).gap(6));
        ui.set_flex(page, 1);
        let view = ui.add(page, Scroll::new().background(ui.theme().paper));
        ui.set_flex(view, 1);
        let list = ui.add(view, List::new().label(m::zones()).row_least(row));
        let rows: Vec<ListRow> = oscar_desktop::timezone::names().map(|name| ListRow::item(name, Self::shown(name))).collect();
        ui.update(list, |list, cx| {
            list.set_rows(cx, rows);
            list.select_key(current);
            list.ensure_visible(cx, current);
        });
        let buttons = ui.add(page, Row::new().gap(4).at_end());
        let set = ui.add(buttons, Button::new(m::zone_set()).default());
        ui.set_min_size(set, 0, row);
        ui.focus(list);
        Self { list, set, chosen: None, current: String::from(current) }
    }
    /// Shows `current` as the zone in use. The row chosen is left alone unless that changed.
    pub fn show<B: Backend>(&mut self, ui: &mut Ui<B>, current: &str) {
        if self.current == current {
            return;
        }
        self.current = String::from(current);
        ui.update(self.list, |list, cx| {
            list.select_key(current);
            list.ensure_visible(cx, current);
        });
    }
    /// The zone that was set, once: its IANA name. The panel closes with it.
    pub fn take_chosen(&mut self) -> Option<String> {
        self.chosen.take()
    }
    pub fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, event: Event) -> Outcome {
        match event {
            Event::CloseRequested | Event::WindowFocus(false) => Outcome::Close,
            Event::Activated(id) if id == self.set => self.choose(ui),
            Event::RowActivated(id, _) if id == self.list => self.choose(ui),
            _ => Outcome::Stay,
        }
    }
    fn choose<B: Backend>(&mut self, ui: &mut Ui<B>) -> Outcome {
        match ui.get(self.list).and_then(|list| list.selected_key()) {
            Some(name) => {
                self.chosen = Some(String::from(name));
                Outcome::Close
            }
            None => Outcome::Stay,
        }
    }
}

