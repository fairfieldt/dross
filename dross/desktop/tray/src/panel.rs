//! The windows the icons open. Wi-Fi, the time zone and the volume are the shared panels (`oscar_panels`); the battery
//! and the wired network are the tray's own.
use crate::{
    m,
    model::{self, Battery, Power, Wired},
};
use alloc::format;
use oscar_ui::{
    Backend, Event, Id, Ui,
    widgets::{Column, Label},
};
pub use oscar_panels::{
    Outcome,
    volume::{VOLUME_SIZE, VolumePanel},
    wifi::{WIFI_SIZE, Wifi, WifiPanel},
    zone::{ZONE_SIZE, ZonePanel},
};

pub const BATTERY_SIZE: (u32, u32) = (220, 84);
pub const NETWORK_SIZE: (u32, u32) = (220, 84);

/// The battery's level, and where its power comes from when that's known.
pub struct BatteryPanel {
    level: Id<Label>,
    power: Id<Label>,
}
impl BatteryPanel {
    pub fn build<B: Backend>(ui: &mut Ui<B>) -> Self {
        let root = ui.root();
        let page = ui.add(root, Column::new().padding(10).gap(4));
        let level = ui.add(page, Label::plain("").size(24));
        let power = ui.add(page, Label::plain(""));
        Self { level, power }
    }
    pub fn show<B: Backend>(&mut self, ui: &mut Ui<B>, battery: Battery) {
        ui.update(self.level, |label, _| label.set_message(m::battery_percent(format!("{}", battery.percent).as_str())));
        let power = match battery.power {
            Power::Charging => Some(m::battery_charging()),
            Power::PluggedIn => Some(m::battery_plugged()),
            Power::OnBattery => Some(m::battery_unplugged()),
            Power::Unknown => None,
        };
        ui.set_visible(self.power, power.is_some());
        if let Some(power) = power {
            ui.update(self.power, |label, _| label.set_message(power));
        }
    }
    pub fn handle(&mut self, event: Event) -> Outcome {
        match event {
            Event::CloseRequested | Event::WindowFocus(false) => Outcome::Close,
            _ => Outcome::Stay,
        }
    }
}

/// The wired connection, and its address while it has one.
pub struct NetworkPanel {
    state: Id<Label>,
    address: Id<Label>,
}
impl NetworkPanel {
    pub fn build<B: Backend>(ui: &mut Ui<B>) -> Self {
        let root = ui.root();
        let page = ui.add(root, Column::new().padding(10).gap(4));
        let state = ui.add(page, Label::plain(""));
        let address = ui.add(page, Label::plain(""));
        Self { state, address }
    }
    pub fn show<B: Backend>(&mut self, ui: &mut Ui<B>, wired: Wired) {
        let state = if wired.up { m::wired_connected() } else { m::wired_disconnected() };
        ui.update(self.state, |label, _| label.set_message(state));
        ui.set_visible(self.address, wired.address.is_some());
        if let Some(address) = wired.address {
            let address = m::wired_address(model::dotted(address).as_str());
            ui.update(self.address, |label, _| label.set_message(address));
        }
    }
    pub fn handle(&mut self, event: Event) -> Outcome {
        match event {
            Event::CloseRequested | Event::WindowFocus(false) => Outcome::Close,
            _ => Outcome::Stay,
        }
    }
}

