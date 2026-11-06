//! What can be done to a row of the list or to what's open: the row's menu, and the commands above what's open. PARITY.md
//! sections 2.2 and 2.4. New windows aren't here, as this client has one.
use alloc::{string::String, vec};
use super::{App, PAGE_TASK};
use crate::{m, route::{Route, Section, encoded}};
use oscar_ui::{
    AnyId, Backend, Dir, Event, Id, Ui,
    widgets::{Button, Column, MenuEntry, MenuItem, Row, open_context_menu},
};

// The commands of a row's menu. Only this menu's window has these.
const ROW_COPY_LINK: u32 = 0x5750_0001;
const ROW_COMPLETE: u32 = 0x5750_0002;
const ROW_DOWNLOAD: u32 = 0x5750_0003;
/// How far in from a row's edge its menu opens when the keyboard asks for it.
const MENU_INSET: i32 = 32;

/// The row above what's open.
pub(super) struct DetailCommands {
    row: Id<Row>,
    back: Id<Button>,
    previous: Id<Button>,
    next: Id<Button>,
    copy_link: Id<Button>,
}

impl DetailCommands {
    pub(super) fn build<B: Backend>(ui: &mut Ui<B>, parent: Id<Column>) -> Self {
        let row = ui.add(parent, Row::new().gap(4).wrap());
        let back = ui.add(row, Button::new(m::window_back()));
        let previous = ui.add(row, Button::new(m::window_previous()));
        let next = ui.add(row, Button::new(m::window_next()));
        let copy_link = ui.add(row, Button::new(m::copy_link()));
        ui.set_visible(row, false);
        Self { row, back, previous, next, copy_link }
    }

    /// `back` is for when the list has no room, `step` for what's in a list, and `copy` for a page with no menu that has it.
    pub(super) fn show<B: Backend>(&self, ui: &mut Ui<B>, back: bool, step: bool, copy: bool) {
        ui.set_visible(self.back, back);
        ui.set_visible(self.previous, step);
        ui.set_visible(self.next, step);
        ui.set_visible(self.copy_link, copy);
        ui.set_visible(self.row, back || step || copy);
    }

    /// At an end of the list there's nowhere to go.
    pub(super) fn set_ends<B: Backend>(&self, ui: &mut Ui<B>, previous: bool, next: bool) {
        ui.set_enabled(self.previous, previous);
        ui.set_enabled(self.next, next);
    }
}

impl App {
    /// Whether the event was one of these.
    pub(super) fn command_event<B: Backend>(&mut self, ui: &mut Ui<B>, event: Event) -> bool {
        match event {
            Event::Activated(id) if id == self.commands.back => self.back_to_list(ui),
            Event::Activated(id) if id == self.commands.previous => self.step(ui, false),
            Event::Activated(id) if id == self.commands.next => self.step(ui, true),
            Event::Activated(id) if id == self.commands.copy_link => {
                let link = self.link_to(&self.route);
                ui.update(self.commands.copy_link, |_, cx| cx.set_clipboard(&link));
                self.shared.say(ui, m::link_copied());
            }
            // A section with more to say of its rows has first go.
            Event::ContextMenu { id, row: Some(row), x, y } if id == self.list => {
                if !self.route_event(ui, event) {
                    self.row_menu(ui, row, x, y, false);
                }
            }
            Event::Command(ROW_COPY_LINK) => {
                if let Some(route) = self.menu_row.take() {
                    let link = self.link_to(&route);
                    ui.update(self.list, |_, cx| cx.set_clipboard(&link));
                    self.shared.say(ui, m::link_copied());
                }
            }
            Event::Command(ROW_COMPLETE) => {
                if let Some(Route::Inbox(Some(id))) = self.menu_row.take() {
                    self.inbox.complete(ui, &mut self.shared, &id);
                }
            }
            Event::Command(ROW_DOWNLOAD) => {
                if let Some(Route::Files(Some(id))) = self.menu_row.take() {
                    self.files.save_listed(&mut self.shared, &id);
                }
            }
            _ => return false,
        }
        true
    }

    /// The link to a place, for elsewhere. The other clients open an Inbox item only if it says which kind of row it is.
    fn link_to(&self, route: &Route) -> String {
        let hash = match route {
            Route::Inbox(Some(id)) => {
                let kind = if self.shared.inbox.iter().any(|item| item.id == *id) { "i" } else { "c" };
                format!("#/?item={}", encoded(&format!("{kind}:{id}")))
            }
            route => route.to_hash(),
        };
        format!("{}{hash}", self.shared.origin)
    }

    /// The keyboard's way to a row's menu: the row selected, just below where its text starts.
    pub(super) fn keyboard_menu<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if !self.list_showing {
            return;
        }
        let Some(row) = ui.get(self.list).and_then(oscar_ui::widgets::List::selected) else { return };
        let list: AnyId = self.list.into();
        let Some(info) = ui.describe().into_iter().find(|info| info.id == list) else { return };
        let Some(place) = info.items.get(row).map(|item| item.rect) else { return };
        // A row's text starts at the side the window reads from, and a popup opens to that side of where it's told.
        let inset = if ui.intl().direction() == Dir::Rtl { place.w as i32 - MENU_INSET } else { MENU_INSET };
        self.row_menu(ui, row, place.x - info.rect.x + inset, place.y - info.rect.y + place.h as i32, true);
    }

    /// A task's row has more to it, which `Tasks` knows. Any other row that leads somewhere has its link.
    fn row_menu<B: Backend>(&mut self, ui: &mut Ui<B>, row: usize, x: i32, y: i32, by_keyboard: bool) {
        let tasks_list = self.route.section() == Section::Tasks && !self.search.listing();
        if tasks_list {
            self.tasks.open_menu(ui, &self.shared, row, x, y, by_keyboard);
            return;
        }
        let Some(route) = self.rows.get(row).cloned().flatten() else { return };
        let mut entries = vec![MenuEntry::Item(MenuItem::new(m::copy_link(), ROW_COPY_LINK))];
        if let Route::Inbox(Some(id)) = &route
            && self.inbox.can_complete(&self.shared, id)
        {
            entries.push(MenuEntry::Item(MenuItem::new(m::complete(), ROW_COMPLETE)));
        }
        if matches!(route, Route::Files(Some(_))) {
            entries.push(MenuEntry::Item(MenuItem::new(m::files_download(), ROW_DOWNLOAD)));
        }
        self.menu_row = Some(route);
        ui.update(self.list, |_, cx| open_context_menu(cx, entries, x, y, by_keyboard));
    }

    /// Whether the commands above what's open show, for what's on show.
    pub(super) fn show_commands<B: Backend>(&mut self, ui: &mut Ui<B>, open: bool, over: bool, single: bool) {
        let section = self.route.section();
        let in_list = open && !over && !single && section != Section::Settings && self.route != Route::NewTask;
        self.commands.show(ui, self.back_showing, in_list, in_list && self.page_of(&self.route) != PAGE_TASK);
    }
}
