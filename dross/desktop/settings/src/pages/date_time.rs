//! Date & Time: the clock's format, and the time zone through the panel the tray uses. The clock itself comes
//! from the hardware and can't be set here.
use super::{Frame, set, value};
use crate::{ROW, Request, m};
use alloc::vec::Vec;
use oscar_intl::Msg;
use oscar_panels::zone::ZonePanel;
use oscar_settingsd::wire::Described;
use oscar_ui::{AnyId, Backend, Event, Id, Ui, widgets::{Checkbox, Column, Label, Stack}};

pub struct DateTime {
    pub frame: Frame,
    clock: Id<Checkbox>,
    zone_label: Id<Label>,
    zone_part: Id<Column>,
    zone: ZonePanel,
    has: (bool, bool),
}

impl DateTime {
    pub fn build<B: Backend>(ui: &mut Ui<B>, stack: Id<Stack>) -> Self {
        let frame = Frame::filling(ui, stack, m::page_date_time());
        let clock = ui.add(frame.body, Checkbox::new(m::clock_24()));
        ui.set_min_size(clock, 0, ROW);
        let zone_label = ui.add(frame.body, Label::new(m::time_zone()));
        let zone_part = ui.add(frame.body, Column::new());
        ui.set_flex(zone_part, 1);
        let zone = ZonePanel::build_sized(ui, zone_part, oscar_desktop::timezone::DEFAULT, ROW);
        Self { frame, clock, zone_label, zone_part, zone, has: (false, false) }
    }
    pub fn show<B: Backend>(&mut self, ui: &mut Ui<B>, values: &[Described]) {
        let clock = value(values, "clock");
        let zone = value(values, "timezone");
        self.has = (clock.is_some(), zone.is_some());
        ui.set_visible(self.clock, clock.is_some());
        ui.update(self.clock, |check, _| check.set_checked(clock != Some("12")));
        ui.set_visible(self.zone_label, zone.is_some());
        ui.set_visible(self.zone_part, zone.is_some());
        if let Some(zone) = zone {
            self.zone.show(ui, zone);
        }
    }
    pub fn targets(&self) -> Vec<(Msg, AnyId)> {
        let mut targets = Vec::new();
        if self.has.0 {
            targets.push((m::clock_24(), self.clock.into()));
        }
        if self.has.1 {
            targets.push((m::time_zone(), self.zone_part.into()));
        }
        targets
    }
    pub fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, event: Event) -> Option<Request> {
        if let Event::Changed(id) = event
            && id == self.clock
        {
            let on = ui.get(self.clock)?.is_checked();
            return Some(set("clock", if on { "24" } else { "12" }));
        }
        // The panel's Outcome is for the tray's popup; here the page stays.
        let _ = self.zone.handle(ui, event);
        self.zone.take_chosen().map(|zone| set("timezone", zone))
    }
}
