//! The Settings section: a list of pages beside the page: PARITY.md section 4. Each page is its own file, and asks the server
//! for what it shows when it opens. While one is showing, what the server says changed reloads it (4.11), which never touches
//! what's being typed.
mod auth_keys;
mod calls;
mod cells;
mod connect;
mod device;
mod devices;
mod machines;
mod parts;
mod servers;
mod swatch;
mod webb;

use alloc::{string::String, vec::Vec};
use super::{Shared, list::Row};
use crate::{m, net::News, route::Route};
use auth_keys::AuthKeys;
use calls::Calls;
use connect::Connect;
use device::DevicePage;
use devices::Devices;
use machines::{AddMachine, Machines};
use oscar_ui::{Backend, Event, Id, Msg, Ui, widgets::Stack};
use servers::Servers;
use webb::WebbPage;

/// A page, in the order they're added to the stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Which {
    Servers,
    Machines,
    AddMachine,
    Devices,
    Webb,
    Calls,
    Connect,
    AuthKeys,
    Device,
}

impl Which {
    fn of(route: &Route) -> Self {
        if matches!(route, Route::AddMachine(_)) {
            return Which::AddMachine;
        }
        // A page by name means the same as its own route. What isn't a page opens Machines, as `#/settings` does.
        match route.place() {
            Route::Phone => Which::Devices,
            Route::WebbDisplay => Which::Webb,
            Route::Connect => Which::Connect,
            Route::Settings(Some(page)) => match page.as_str() {
                "calls" => Which::Calls,
                "auth-keys" => Which::AuthKeys,
                "device" => Which::Device,
                "servers" => Which::Servers,
                _ => Which::Machines,
            },
            _ => Which::Machines,
        }
    }
}

/// The list beside the page, in Windows's order.
fn pages() -> [(fn() -> Msg, Route); 8] {
    [
        (m::settings_servers, Route::Settings(Some("servers".into()))),
        (m::settings_machines, Route::Machines),
        (m::settings_devices, Route::Phone),
        (m::settings_webb, Route::WebbDisplay),
        (m::settings_calls, Route::Settings(Some("calls".into()))),
        (m::settings_connect, Route::Connect),
        (m::settings_auth_keys, Route::Settings(Some("auth-keys".into()))),
        (m::settings_device, Route::Settings(Some("device".into()))),
    ]
}

/// The setting that changes every time Webb's thread is read, which says nothing about these.
const READ_KEY: &str = "webb-read";

pub(super) struct Settings {
    stack: Id<Stack>,
    showing: Option<Which>,
    servers: Servers,
    machines: Machines,
    add_machine: AddMachine,
    devices: Devices,
    webb: WebbPage,
    calls: Calls,
    connect: Connect,
    auth_keys: AuthKeys,
    device: DevicePage,
}

impl Settings {
    /// Whether links here open this section. Until then they're copied.
    pub(super) const READY: bool = true;

    /// Adds the section's page.
    pub(super) fn build<B: Backend>(ui: &mut Ui<B>, pages: Id<Stack>) -> Self {
        let stack = ui.add(pages, Stack::new());
        Self {
            stack,
            showing: None,
            servers: Servers::build(ui, stack),
            machines: Machines::build(ui, stack),
            add_machine: AddMachine::build(ui, stack),
            devices: Devices::build(ui, stack),
            webb: WebbPage::build(ui, stack),
            calls: Calls::build(ui, stack),
            connect: Connect::build(ui, stack),
            auth_keys: AuthKeys::build(ui, stack),
            device: DevicePage::build(ui, stack),
        }
    }

    /// `route` has become the place on show.
    pub(super) fn show<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, route: &Route) {
        let which = Which::of(route);
        if self.showing != Some(which) {
            self.leave(ui);
        }
        self.showing = Some(which);
        ui.update(self.stack, |stack, _| stack.show(which as usize));
        match which {
            Which::Servers => self.servers.show(ui, shared),
            Which::Machines => self.machines.show(ui, shared),
            Which::AddMachine => {
                if let Route::AddMachine(code) = route {
                    self.add_machine.show(ui, shared, code);
                }
            }
            Which::Devices => self.devices.show(ui, shared),
            Which::Webb => self.webb.show(ui, shared),
            Which::Calls => self.calls.show(ui, shared),
            Which::Connect => self.connect.show(ui, shared),
            Which::AuthKeys => self.auth_keys.show(ui, shared),
            Which::Device => self.device.show(ui, shared),
        }
    }

    /// The window has gone to another section.
    pub(super) fn hide<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.leave(ui);
        self.showing = None;
    }

    /// The page on show is being left.
    fn leave<B: Backend>(&mut self, ui: &mut Ui<B>) {
        match self.showing {
            Some(Which::AuthKeys) => self.auth_keys.hide(ui),
            Some(Which::AddMachine) => self.add_machine.hide(),
            Some(Which::Servers) => self.servers.hide(ui),
            _ => {}
        }
    }

    /// Whether the event was this section's.
    pub(super) fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        self.webb.handle(ui, shared, event)
            || self.machines.handle(ui, shared, event)
            || self.add_machine.handle(ui, shared, event)
            || self.devices.handle(ui, shared, event)
            || self.calls.handle(ui, shared, event)
            || self.connect.handle(ui, shared, event)
            || self.auth_keys.handle(ui, shared, event)
            || self.servers.handle(ui, shared, event)
    }

    pub(super) fn news<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, news: &News) {
        let changed = match news {
            News::Stale => true,
            News::Settings(key) => key != READ_KEY,
            _ => false,
        };
        if changed {
            match self.showing {
                Some(Which::Calls) => self.calls.load(shared),
                Some(Which::Devices) => self.devices.load(shared),
                _ => {}
            }
        }
        self.webb.news(ui, shared, news);
        self.machines.news(ui, shared, news, self.showing == Some(Which::Machines));
        self.add_machine.news(ui, shared, news);
        self.devices.news(ui, shared, news, self.showing == Some(Which::Devices));
        self.calls.news(ui, news);
        self.connect.news(ui, shared, news);
        self.auth_keys.news(ui, shared, news, self.showing == Some(Which::AuthKeys));
    }

    /// What the list beside the page shows for this route.
    pub(super) fn rows<B: Backend>(&self, ui: &Ui<B>, _shared: &Shared, _route: &Route) -> Vec<Row> {
        pages().into_iter().map(|(title, route)| Row::item(ui.intl().format(&title()), String::new(), route)).collect()
    }

    /// When `tick` should run, on the backend's clock.
    pub(super) fn wake_at(&self) -> Option<u64> {
        None
    }
    pub(super) fn tick<B: Backend>(&mut self, _ui: &mut Ui<B>, _shared: &mut Shared, _now: u64) {}
}
