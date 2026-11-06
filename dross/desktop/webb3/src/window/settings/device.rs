//! Settings > This device: PARITY.md sections 4.8 and 4.9. Most of what Windows has here means nothing on Oscar, so this says
//! which server this is, which version, and which keys work. Nothing here changes anything.
use super::parts::{Page, QUIET, group};
use super::super::Shared;
use crate::m;
use oscar_ui::{Backend, Id, Ui, widgets::{Grid, Label, Stack}};

pub(super) struct DevicePage {
    server: Id<Label>,
}

impl DevicePage {
    pub(super) fn build<B: Backend>(ui: &mut Ui<B>, stack: Id<Stack>) -> Self {
        let page = Page::build(ui, stack);
        let about = ui.add(page.body, Grid::new(2).gap(6));
        ui.add(about, Label::new(m::settings_device_server()));
        let server = ui.add(about, Label::plain("").color(QUIET));
        ui.set_flex(server, 1);
        ui.add(about, Label::new(m::settings_device_version()));
        ui.add(about, Label::plain(env!("CARGO_PKG_VERSION")).color(QUIET));

        let keyboard = group(ui, page.body, Some(m::settings_device_keyboard()));
        let keys = ui.add(keyboard, Grid::new(2).gap(6));
        let list = [
            (m::settings_key_back(), m::settings_device_back()),
            (m::settings_key_forward(), m::settings_device_forward()),
            (m::settings_key_send(), m::settings_device_send()),
            (m::settings_key_new_line(), m::settings_device_new_line()),
            (m::settings_key_scroll(), m::settings_device_scroll()),
        ];
        for (key, what) in list {
            ui.add(keys, Label::new(key));
            ui.add(keys, Label::new(what).color(QUIET));
        }
        Self { server }
    }

    pub(super) fn show<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &Shared) {
        ui.update(self.server, |server, _| server.set_plain(shared.origin.as_str()));
    }
}
