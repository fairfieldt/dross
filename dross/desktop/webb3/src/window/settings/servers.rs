//! Settings > Servers: PARITY.md section 4.1. There's no Sign out: on the server the program was started with, signing out
//! would kill the one key that gets back in, and nothing here can make another (L1). A pasted key can be pasted again, so
//! it's simply forgotten, and stays good on the server for whatever else uses it.
use alloc::{string::{String, ToString}, vec::Vec};
use super::parts::{Page, buttons, group, line, note, set_line};
use super::super::Shared;
use crate::{
    m,
    servers::{AddressError, Server, key_is_whole, parse_address},
};
use oscar_ui::{
    Alert, Answer as Choice, Backend, Event, Id, OpenDialog, Ui,
    widgets::{Button, Column, Grid, Label, Stack, TextArea},
};

struct ServerRow {
    root: Id<Column>,
    origin: String,
    /// Whether the key is a pasted one, rather than the boot key.
    saved: bool,
    switch: Option<Id<Button>>,
    remove: Option<Id<Button>>,
}

pub(super) struct Servers {
    page: Page,
    list: Id<Column>,
    rows: Vec<ServerRow>,
    address: Id<TextArea>,
    key: Id<TextArea>,
    error: Id<Label>,
    add: Id<Button>,
    removing: Option<(OpenDialog, String)>,
}

impl Servers {
    pub(super) fn build<B: Backend>(ui: &mut Ui<B>, stack: Id<Stack>) -> Self {
        let page = Page::build(ui, stack);
        let list = ui.add(page.body, Column::new().gap(10));
        let form = group(ui, page.body, None);
        let grid = ui.add(form, Grid::new(2).gap(6));
        ui.add(grid, Label::new(m::settings_servers_address()));
        let address = ui.add(grid, TextArea::field().label(m::settings_servers_address()).placeholder(m::settings_servers_address_placeholder()).max_bytes(512));
        ui.set_flex(address, 1);
        ui.add(grid, Label::new(m::settings_servers_key()));
        let key = ui.add(grid, TextArea::secret().label(m::settings_servers_key()).placeholder(m::settings_servers_key_placeholder()).max_bytes(4096));
        ui.set_flex(key, 1);
        let error = line(ui, form);
        let row = buttons(ui, form);
        let add = ui.add(row, Button::new(m::settings_servers_add()));
        Self { page, list, rows: Vec::new(), address, key, error, add, removing: None }
    }

    pub(super) fn show<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &Shared) {
        self.page.quiet(ui);
        self.render(ui, shared);
    }

    /// Leaving forgets a key that was typed and not added.
    pub(super) fn hide<B: Backend>(&mut self, ui: &mut Ui<B>) {
        ui.update(self.key, |key, cx| key.set_text(cx, ""));
    }

    fn render<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &Shared) {
        for row in self.rows.drain(..) {
            ui.remove(row.root);
        }
        let saved = shared.servers.saved();
        // A key pasted for the server the program was started with goes in front of the boot key, and forgetting it brings
        // that back.
        let boot = shared.boot_origin.as_deref().filter(|boot| !saved.iter().any(|server| server.origin == *boot));
        let origins: Vec<(&str, bool)> = boot.map(|origin| (origin, false)).into_iter().chain(saved.iter().map(|server| (server.origin.as_str(), true))).collect();
        for (origin, is_saved) in origins {
            let root = group(ui, self.list, None);
            ui.add(root, Label::plain(origin));
            let in_use = origin == shared.origin;
            if in_use {
                note(ui, root, m::settings_servers_in_use());
            }
            let row = buttons(ui, root);
            let switch = (!in_use).then(|| ui.add(row, Button::new(m::settings_servers_switch())));
            let remove = is_saved.then(|| ui.add(row, Button::new(m::settings_remove())));
            self.rows.push(ServerRow { root, origin: origin.to_string(), saved: is_saved, switch, remove });
        }
    }

    fn add<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let typed = ui.get(self.address).map_or(String::new(), TextArea::text);
        let key = ui.get(self.key).map_or(String::new(), |key| key.text().trim().to_string());
        let problem = match parse_address(&typed) {
            Err(AddressError::NotHttps) => Err(m::settings_servers_bad_address()),
            Err(AddressError::OnlyAddress(address)) => Err(m::settings_servers_only_address(address.as_str())),
            Ok(_) if !shared.can_use_https => Err(m::settings_servers_no_certificates()),
            Ok(_) if key.is_empty() => Err(m::settings_servers_no_key()),
            Ok(_) if !key_is_whole(&key) => Err(m::settings_servers_bad_key()),
            Ok(address) => Ok(address),
        };
        match problem {
            Err(words) => set_line(ui, self.error, Some(words)),
            Ok(address) => {
                set_line(ui, self.error, None);
                shared.servers.add(Server { origin: address.origin, host_port: address.host_port, key });
                ui.update(self.address, |field, cx| field.set_text(cx, ""));
                ui.update(self.key, |field, cx| field.set_text(cx, ""));
                shared.switching = true;
            }
        }
    }

    pub(super) fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        if let Some((alert, origin)) = &self.removing
            && let Some(answer) = alert.handle(&event)
        {
            let origin = origin.clone();
            self.removing = None;
            if answer == Choice::Confirm {
                let in_use = shared.origin == origin;
                shared.servers.remove(&origin);
                shared.switching = in_use;
                self.render(ui, shared);
            }
            return true;
        }
        match event {
            Event::Activated(id) if id == self.add => self.add(ui, shared),
            Event::Changed(id) if id == self.address || id == self.key => set_line(ui, self.error, None),
            Event::Activated(id) => {
                if let Some(row) = self.rows.iter().find(|row| row.switch.is_some_and(|switch| id == switch)) {
                    shared.servers.select(row.saved.then_some(row.origin.as_str()));
                    shared.switching = true;
                } else if let Some(row) = self.rows.iter().find(|row| row.remove.is_some_and(|remove| id == remove)) {
                    let origin = row.origin.clone();
                    self.removing = Alert::new(m::settings_servers_remove_title(), m::settings_value(origin.as_str()))
                        .destructive(m::settings_remove())
                        .open(ui)
                        .ok()
                        .map(|alert| (alert, origin));
                } else {
                    return false;
                }
            }
            _ => return false,
        }
        true
    }
}
