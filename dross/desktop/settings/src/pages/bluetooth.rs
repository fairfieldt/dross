//! Bluetooth: whether it is on, a button to turn it on or off, the paired devices with Connect and Forget, and a
//! search for nearby devices, whose names are listed here and nowhere else, each with Pair where it can be paired.
//! It offers only what the service's Describe says works now; a service that isn't ready says it isn't responding.
use super::Frame;
use crate::{ROW, ROW_BUTTON, Request, m};
use alloc::vec::Vec;
use oscar_bluetooth_control::{
    Description, Device, DiscoveryState, Pairing, PairingState, Power, Readiness, Status, flag, operation,
};
use oscar_ui::{
    AnyId, Backend, Event, Id, Ui,
    widgets::{Button, Column, Label, Row, Scroll, Stack},
};

/// A switched controller may offer just Power until its radio appears. Describe it again
/// when power changes, rather than on every status poll or just when the window opens.
#[derive(Default)]
pub struct DescriptionCache(Option<(Power, Description)>);

impl DescriptionCache {
    pub fn update(&mut self, status: Option<Status>, describe: impl FnOnce() -> Option<Description>) -> Option<Description> {
        let Some(status) = status else {
            self.0 = None;
            return None;
        };
        if let Some((power, description)) = self.0 && status.power == power {
            return Some(description);
        }
        self.0 = describe().map(|d| (status.power, d));
        self.0.map(|(_, d)| d)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_none()
    }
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

pub struct Bluetooth {
    pub frame: Frame,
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

impl Bluetooth {
    pub fn build<B: Backend>(ui: &mut Ui<B>, stack: Id<Stack>) -> Self {
        let frame = Frame::filling(ui, stack, m::page_bluetooth());
        let state = ui.add(frame.heading, Label::plain(""));
        let body = frame.body;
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
        let mut page = Self {
            frame,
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
        page.show(ui, None, None, false);
        page
    }

    /// Shows what the service said: `None` is a service that has stopped answering. While `waiting` for a power
    /// change it asked for, its button can't be pressed again.
    pub fn show<B: Backend>(&mut self, ui: &mut Ui<B>, description: Option<Description>, status: Option<Status>, waiting: bool) {
        let ready = description.filter(|d| d.readiness == Readiness::Ready);
        let (Some(description), Some(status)) = (ready, status) else {
            self.on = false;
            self.operations = 0;
            ui.update(self.state, |label, _| label.set_plain(""));
            self.frame.say(ui, Some(m::not_responding(ui.intl().format(&m::page_bluetooth()))));
            for button in [self.power, self.search] {
                ui.set_visible(button, false);
            }
            self.show_found(ui, None, &[]);
            self.show_paired(ui, &[]);
            return;
        };
        self.frame.say(ui, None);
        self.on = status.power == Power::On;
        self.operations = description.operations;
        ui.update(self.state, |label, _| match status.power {
            Power::On => label.set_message(m::on()),
            Power::Off => label.set_message(m::off()),
            Power::Unknown => label.set_plain(""),
        });
        let on = self.on;
        ui.set_visible(self.power, description.operations & operation::POWER != 0);
        ui.set_enabled(self.power, !waiting);
        ui.update(self.power, |button, _| button.set_message(if on { m::turn_off() } else { m::turn_on() }));
        ui.set_visible(self.search, description.operations & operation::DISCOVER != 0);
        ui.set_enabled(self.search, on && !self.searching && !waiting);
        if !on {
            // Off, the controller has no devices to show: what was found goes with it.
            self.show_found(ui, None, &[]);
        }
    }

    /// Shows the paired devices, each with Connect or Disconnect and Forget, where the service can.
    pub fn show_paired<B: Backend>(&mut self, ui: &mut Ui<B>, devices: &[Device]) {
        // Discovery is a snapshot. After Pair succeeds in this window, that snapshot can still
        // show the device as pairable. Don't invite a second Pair for an existing bond.
        for (button, request) in &self.buttons {
            if let Request::Pair(id) = request {
                ui.set_visible(*button, !devices.iter().any(|d| d.id == *id));
            }
        }
        for row in self.paired_rows.drain(..) {
            ui.remove(row);
        }
        self.buttons.retain(|(_, r)| !matches!(r, Request::Connect(_) | Request::Disconnect(_) | Request::Forget(_)));
        ui.set_visible(self.paired_heading, !devices.is_empty());
        for device in devices {
            let row = ui.add(self.paired, Row::new().gap(8).rule_top());
            ui.set_min_size(row, 0, ROW);
            let label = ui.add(row, name(device));
            ui.set_flex(label, 1);
            // Connect only for one disconnected on purpose: a keyboard or mouse otherwise comes back by itself.
            let connected = device.flags & flag::CONNECTED != 0;
            if self.on && self.operations & operation::CONNECT != 0 && (connected || device.flags & flag::RECONNECTS == 0) {
                let (text, request) = if connected {
                    (m::disconnect(), Request::Disconnect(device.id))
                } else {
                    (m::connect(), Request::Connect(device.id))
                };
                let button = ui.add(row, Button::new(text));
                ui.set_min_size(button, ROW_BUTTON, ROW);
                self.buttons.push((button, request));
            }
            if self.operations & operation::PAIR != 0 {
                let forget = ui.add(row, Button::new(m::forget()));
                ui.set_min_size(forget, ROW_BUTTON, ROW);
                self.buttons.push((forget, Request::Forget(device.id)));
            }
            self.paired_rows.push(row.into());
        }
    }

    /// Shows a pairing: what to do now, or how it ended. While one is under way no other can start.
    pub fn show_pairing<B: Backend>(&mut self, ui: &mut Ui<B>, pairing: Pairing) {
        self.pairing = matches!(pairing.state, PairingState::InProgress | PairingState::DisplayPasskey | PairingState::ConfirmPasskey);
        let passkey = alloc::format!("{:06}", pairing.passkey.unwrap_or(0));
        ui.update(self.note, |note, _| match pairing.state {
            PairingState::InProgress => note.set_message(m::pairing()),
            PairingState::DisplayPasskey => note.set_message(m::type_passkey(passkey.as_str())),
            PairingState::ConfirmPasskey => note.set_message(m::pairing()),
            PairingState::Paired => note.set_message(m::paired()),
            PairingState::Failed => note.set_message(m::pairing_failed()),
            PairingState::Idle => {}
        });
        for (button, request) in &self.buttons {
            if matches!(request, Request::Pair(_)) {
                ui.set_enabled(*button, !self.pairing);
            }
        }
    }

    /// Shows a search and what it has found so far, in the service's order; `None` clears both. The names are
    /// shown here only.
    pub fn show_found<B: Backend>(&mut self, ui: &mut Ui<B>, search: Option<Search>, devices: &[Device]) {
        self.searching = search == Some(Search::Running);
        ui.set_enabled(self.search, self.on && !self.searching);
        ui.update(self.note, |note, _| match search {
            Some(Search::Running) => note.set_message(m::searching()),
            Some(Search::Complete) if devices.is_empty() => note.set_message(m::none_found()),
            Some(Search::Failed) => note.set_message(m::search_failed()),
            _ => note.set_plain(""),
        });
        for row in self.rows.drain(..) {
            ui.remove(row);
        }
        self.buttons.retain(|(_, r)| !matches!(r, Request::Pair(_)));
        let may_pair = self.on && self.operations & operation::PAIR != 0;
        for device in devices {
            let row = ui.add(self.list, Row::new().gap(8).rule_top());
            ui.set_min_size(row, 0, ROW);
            let label = ui.add(row, name(device));
            ui.set_flex(label, 1);
            if may_pair && device.flags & flag::CONNECTABLE != 0 && device.flags & flag::PAIRED == 0 {
                let button = ui.add(row, Button::new(m::pair()));
                ui.set_min_size(button, ROW_BUTTON, ROW);
                ui.set_enabled(button, !self.pairing);
                self.buttons.push((button, Request::Pair(device.id)));
            }
            self.rows.push(row.into());
        }
    }

    /// Whether a search is under way, as last shown: the program asks again every `ASK_MS` while it is.
    pub fn searching(&self) -> bool {
        self.searching
    }

    pub fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, event: Event) -> Option<Request> {
        match event {
            Event::Activated(id) if id == self.power => {
                ui.set_enabled(self.power, false);
                Some(Request::Power(!self.on))
            }
            Event::Activated(id) if id == self.search => Some(Request::Search),
            Event::Activated(id) => self.buttons.iter().find(|(b, _)| AnyId::from(*b) == id).map(|(_, r)| r.clone()),
            _ => None,
        }
    }
}

fn name(device: &Device) -> Label {
    let name = device.name.as_str();
    if name.is_empty() { Label::new(m::unnamed()) } else { Label::plain(name) }
}
