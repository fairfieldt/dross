//! The Settings window: one panel for each of the machine's shared services it can change. Bluetooth is the first:
//! whether it is on, a button to turn it on or off, and a search for nearby devices, whose names are listed here
//! and nowhere else. It offers only what the service's Describe says works now; a machine without Bluetooth, or a
//! controller that cannot be had, shows it as unavailable. The program asks the service; this is the window alone.
#![no_std]

extern crate alloc;

use alloc::vec::Vec;
use oscar_bluetooth_control::{Description, Device, DiscoveryState, Power, Readiness, Status, operation};
use oscar_ui::{
    AnyId, Backend, Event, Id, Ui,
    widgets::{Button, Column, Label, Row, Scroll},
};

include!(concat!(env!("OUT_DIR"), "/messages.rs"));

pub const WIDTH: u32 = 340;
pub const HEIGHT: u32 = 420;
/// The least a button or a row is high: a finger's, as the touch shell's targets are. A mouse loses nothing.
pub const ROW: u32 = 44;
/// How often the program asks the service while something it started is under way, in milliseconds.
pub const ASK_MS: u64 = 500;

/// What the window asks its program to ask the service.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Bluetooth on (true) or off.
    Power(bool),
    /// A search for nearby devices.
    Search,
}

/// Where a search is, as the program last read it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Search {
    Running,
    Complete,
    Failed,
}
impl From<DiscoveryState> for Search {
    fn from(state: DiscoveryState) -> Self {
        match state {
            DiscoveryState::Idle | DiscoveryState::Running => Search::Running,
            DiscoveryState::Complete => Search::Complete,
            DiscoveryState::Failed => Search::Failed,
        }
    }
}

/// The Bluetooth panel.
struct Bluetooth {
    state: Id<Label>,
    power: Id<Button>,
    search: Id<Button>,
    note: Id<Label>,
    list: Id<Column>,
    rows: Vec<AnyId>,
    on: bool,
    searching: bool,
}

pub struct Settings {
    bluetooth: Bluetooth,
    pub closed: bool,
}

impl Settings {
    pub fn build<B: Backend>(ui: &mut Ui<B>) -> Self {
        let root = ui.root();
        let body = ui.add(root, Column::new().padding(12).gap(4));
        ui.set_flex(body, 1);
        let heading = ui.add(body, Row::new().gap(8));
        ui.set_min_size(heading, 0, ROW);
        let name = ui.add(heading, Label::new(m::bluetooth()));
        ui.set_flex(name, 1);
        let state = ui.add(heading, Label::plain(""));
        let power = ui.add(body, Button::new(m::turn_on()));
        ui.set_min_size(power, 0, ROW);
        let search = ui.add(body, Button::new(m::search()));
        ui.set_min_size(search, 0, ROW);
        let note = ui.add(body, Label::plain(""));
        ui.set_min_size(note, 0, 24);
        let scroll = ui.add(body, Scroll::new());
        ui.set_flex(scroll, 1);
        let list = ui.add(scroll, Column::new());
        let bluetooth = Bluetooth { state, power, search, note, list, rows: Vec::new(), on: false, searching: false };
        let mut settings = Self { bluetooth, closed: false };
        settings.show_bluetooth(ui, None, None, false);
        settings
    }

    /// Shows what the Bluetooth service said: `None` is no service, or one that has stopped answering. While
    /// `waiting` for a power change it asked for, its button can't be pressed again.
    pub fn show_bluetooth<B: Backend>(
        &mut self,
        ui: &mut Ui<B>,
        description: Option<Description>,
        status: Option<Status>,
        waiting: bool,
    ) {
        let panel = &mut self.bluetooth;
        let ready = description.filter(|d| d.readiness == Readiness::Ready);
        let (Some(description), Some(status)) = (ready, status) else {
            panel.on = false;
            ui.update(panel.state, |label, _| label.set_message(m::unavailable()));
            for button in [panel.power, panel.search] {
                ui.set_visible(button, false);
            }
            self.show_found(ui, None, &[]);
            return;
        };
        panel.on = status.power == Power::On;
        ui.update(panel.state, |label, _| match status.power {
            Power::On => label.set_message(m::on()),
            Power::Off => label.set_message(m::off()),
            Power::Unknown => label.set_plain(""),
        });
        let on = panel.on;
        ui.set_visible(panel.power, description.operations & operation::POWER != 0);
        ui.set_enabled(panel.power, !waiting);
        ui.update(panel.power, |button, _| button.set_message(if on { m::turn_off() } else { m::turn_on() }));
        ui.set_visible(panel.search, description.operations & operation::DISCOVER != 0);
        ui.set_enabled(panel.search, on && !panel.searching && !waiting);
        if !on {
            // Off, the controller has no devices to show: what was found goes with it.
            self.show_found(ui, None, &[]);
        }
    }

    /// Shows a search and what it has found so far, in the service's order; `None` clears both. The names are
    /// shown here only.
    pub fn show_found<B: Backend>(&mut self, ui: &mut Ui<B>, search: Option<Search>, devices: &[Device]) {
        let panel = &mut self.bluetooth;
        panel.searching = search == Some(Search::Running);
        ui.set_enabled(panel.search, panel.on && !panel.searching);
        ui.update(panel.note, |note, _| match search {
            Some(Search::Running) => note.set_message(m::searching()),
            Some(Search::Complete) if devices.is_empty() => note.set_message(m::none_found()),
            Some(Search::Failed) => note.set_message(m::search_failed()),
            _ => note.set_plain(""),
        });
        for row in panel.rows.drain(..) {
            ui.remove(row);
        }
        for device in devices {
            let row = ui.add(panel.list, Row::new().gap(8).rule_top());
            ui.set_min_size(row, 0, ROW);
            let name = device.name.as_str();
            let label = ui.add(row, if name.is_empty() { Label::new(m::unnamed()) } else { Label::plain(name) });
            ui.set_flex(label, 1);
            panel.rows.push(row.into());
        }
    }

    /// Whether a search is under way, as last shown: the program asks again every `ASK_MS` while it is.
    pub fn searching(&self) -> bool {
        self.bluetooth.searching
    }

    /// Responds to one event from `Ui::wait`.
    pub fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, event: Event) -> Option<Request> {
        let panel = &self.bluetooth;
        match event {
            Event::Activated(id) if id == panel.power => {
                ui.set_enabled(panel.power, false);
                Some(Request::Power(!panel.on))
            }
            Event::Activated(id) if id == panel.search => Some(Request::Search),
            Event::CloseRequested => {
                self.closed = true;
                None
            }
            _ => None,
        }
    }
}
