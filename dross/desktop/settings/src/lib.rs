//! The Settings window: one panel for each of the machine's shared services it can change. Bluetooth is the first:
//! whether it is on, a button to turn it on or off, the paired devices with Connect and Forget, and a search for
//! nearby devices, whose names are listed here and nowhere else, each with Pair where it can be paired. It offers only what the service's Describe says works now; a machine without Bluetooth, or a
//! controller that cannot be had, shows it as unavailable. The program asks the service; this is the window alone.
#![no_std]

extern crate alloc;

use alloc::vec::Vec;
use oscar_bluetooth_control::{
    Description, Device, DeviceId, DiscoveryState, Pairing, PairingState, Power, Readiness, Status, flag, operation,
};
use oscar_ui::{
    AnyId, Backend, Event, Id, Ui,
    widgets::{Button, Column, Label, Row, Scroll},
};

include!(concat!(env!("OUT_DIR"), "/messages.rs"));

pub const WIDTH: u32 = 340;
pub const HEIGHT: u32 = 420;
/// The least a button or a row is high: a finger's, as the touch shell's targets are. A mouse loses nothing.
pub const ROW: u32 = 44;
/// The least a button in a device's row is wide.
pub const ROW_BUTTON: u32 = 80;
/// How often the program asks the service while something it started is under way, in milliseconds.
pub const ASK_MS: u64 = 500;

/// What the window asks its program to ask the service.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Bluetooth on (true) or off.
    Power(bool),
    /// A search for nearby devices.
    Search,
    Pair(DeviceId),
    Connect(DeviceId),
    Disconnect(DeviceId),
    Forget(DeviceId),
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
    /// The paired devices, under their heading.
    paired_heading: Id<Label>,
    paired: Id<Column>,
    paired_rows: Vec<AnyId>,
    /// Each row button and what it asks.
    buttons: Vec<(Id<Button>, Request)>,
    on: bool,
    searching: bool,
    /// What the service says works now (Describe's operations), while it answers.
    operations: u32,
    /// A pairing under way: no other may start.
    pairing: bool,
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
        let scroll = ui.add(body, Scroll::new());
        ui.set_flex(scroll, 1);
        let content = ui.add(scroll, Column::new().gap(4));
        let paired_heading = ui.add(content, Label::new(m::paired_devices()));
        ui.set_min_size(paired_heading, 0, 24);
        let paired = ui.add(content, Column::new());
        let note = ui.add(content, Label::plain(""));
        ui.set_min_size(note, 0, 24);
        let list = ui.add(content, Column::new());
        let bluetooth = Bluetooth {
            state,
            power,
            search,
            note,
            list,
            rows: Vec::new(),
            paired_heading,
            paired,
            paired_rows: Vec::new(),
            buttons: Vec::new(),
            on: false,
            searching: false,
            operations: 0,
            pairing: false,
        };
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
            panel.operations = 0;
            ui.update(panel.state, |label, _| label.set_message(m::unavailable()));
            for button in [panel.power, panel.search] {
                ui.set_visible(button, false);
            }
            self.show_found(ui, None, &[]);
            self.show_paired(ui, &[]);
            return;
        };
        panel.on = status.power == Power::On;
        panel.operations = description.operations;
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

    /// Shows the paired devices, each with Connect or Disconnect and Forget, where the service can.
    pub fn show_paired<B: Backend>(&mut self, ui: &mut Ui<B>, devices: &[Device]) {
        let panel = &mut self.bluetooth;
        let ids: Vec<AnyId> = panel.paired_rows.drain(..).collect();
        for row in ids {
            ui.remove(row);
        }
        panel.buttons.retain(|(_, r)| !matches!(r, Request::Connect(_) | Request::Disconnect(_) | Request::Forget(_)));
        ui.set_visible(panel.paired_heading, !devices.is_empty());
        for device in devices {
            let row = ui.add(panel.paired, Row::new().gap(8).rule_top());
            ui.set_min_size(row, 0, ROW);
            let label = name(device);
            let label = ui.add(row, label);
            ui.set_flex(label, 1);
            // Connect only for one disconnected on purpose: a keyboard or mouse otherwise comes back by itself.
            let connected = device.flags & flag::CONNECTED != 0;
            if panel.on && panel.operations & operation::CONNECT != 0 && (connected || device.flags & flag::RECONNECTS == 0) {
                let (text, request) = if connected {
                    (m::disconnect(), Request::Disconnect(device.id))
                } else {
                    (m::connect(), Request::Connect(device.id))
                };
                let button = ui.add(row, Button::new(text));
                ui.set_min_size(button, ROW_BUTTON, ROW);
                panel.buttons.push((button, request));
            }
            if panel.operations & operation::PAIR != 0 {
                let forget = ui.add(row, Button::new(m::forget()));
                ui.set_min_size(forget, ROW_BUTTON, ROW);
                panel.buttons.push((forget, Request::Forget(device.id)));
            }
            panel.paired_rows.push(row.into());
        }
    }

    /// Shows a pairing: what to do now, or how it ended. While one is under way no other can start.
    pub fn show_pairing<B: Backend>(&mut self, ui: &mut Ui<B>, pairing: Pairing) {
        let panel = &mut self.bluetooth;
        panel.pairing = matches!(pairing.state, PairingState::InProgress | PairingState::DisplayPasskey | PairingState::ConfirmPasskey);
        let passkey = alloc::format!("{:06}", pairing.passkey.unwrap_or(0));
        ui.update(panel.note, |note, _| match pairing.state {
            PairingState::InProgress => note.set_message(m::pairing()),
            PairingState::DisplayPasskey => note.set_message(m::type_passkey(passkey.as_str())),
            PairingState::ConfirmPasskey => note.set_message(m::pairing()),
            PairingState::Paired => note.set_message(m::paired()),
            PairingState::Failed => note.set_message(m::pairing_failed()),
            PairingState::Idle => {}
        });
        let pairing = panel.pairing;
        for (button, request) in &panel.buttons {
            if matches!(request, Request::Pair(_)) {
                ui.set_enabled(*button, !pairing);
            }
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
        panel.buttons.retain(|(_, r)| !matches!(r, Request::Pair(_)));
        let may_pair = panel.on && panel.operations & operation::PAIR != 0;
        for device in devices {
            let row = ui.add(panel.list, Row::new().gap(8).rule_top());
            ui.set_min_size(row, 0, ROW);
            let label = ui.add(row, name(device));
            ui.set_flex(label, 1);
            if may_pair && device.flags & flag::CONNECTABLE != 0 && device.flags & flag::PAIRED == 0 {
                let button = ui.add(row, Button::new(m::pair()));
                ui.set_min_size(button, ROW_BUTTON, ROW);
                ui.set_enabled(button, !panel.pairing);
                panel.buttons.push((button, Request::Pair(device.id)));
            }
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
            Event::Activated(id) => panel.buttons.iter().find(|(b, _)| AnyId::from(*b) == id).map(|&(_, r)| r),
            Event::CloseRequested => {
                self.closed = true;
                None
            }
            _ => None,
        }
    }
}

fn name(device: &Device) -> Label {
    let name = device.name.as_str();
    if name.is_empty() { Label::new(m::unnamed()) } else { Label::plain(name) }
}
