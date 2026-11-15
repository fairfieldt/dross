//! Sound: the volume panel the tray uses, over settingsd's `volume` and `mute`.
use super::{Frame, number, set, value};
use crate::{Request, m};
use alloc::{vec, vec::Vec};
use oscar_intl::Msg;
use oscar_panels::volume::{Volume, VolumePanel};
use oscar_settingsd::wire::Described;
use oscar_ui::{AnyId, Backend, Event, Id, Ui, widgets::{Label, Stack}};

pub struct Sound {
    pub frame: Frame,
    panel: VolumePanel,
    label: Id<Label>,
    /// What settingsd last said.
    known: Volume,
}

impl Sound {
    pub fn build<B: Backend>(ui: &mut Ui<B>, stack: Id<Stack>) -> Self {
        let frame = Frame::scrolling(ui, stack, m::page_sound());
        let label = ui.add(frame.body, Label::new(oscar_panels::m::volume_level()));
        let known = Volume { level: 50, muted: false };
        let panel = VolumePanel::build_sized(ui, frame.body, known, crate::ROW);
        Self { frame, panel, label, known }
    }
    pub fn show<B: Backend>(&mut self, ui: &mut Ui<B>, values: &[Described]) {
        let level = number(values, "volume").unwrap_or(self.known.level as i64).clamp(0, 100) as u8;
        let muted = value(values, "mute").map_or(self.known.muted, |v| v == "1");
        self.known = Volume { level, muted };
        self.panel.show(ui, self.known);
    }
    pub fn targets(&self) -> Vec<(Msg, AnyId)> {
        vec![(oscar_panels::m::volume_level(), self.label.into()), (oscar_panels::m::volume_mute(), self.label.into())]
    }
    pub fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, event: Event) -> Option<Request> {
        // The panel's Outcome is for the tray's popup; here the page stays.
        let _ = self.panel.handle(ui, event);
        let wanted = self.panel.take_wanted()?;
        if wanted.level != self.known.level {
            self.known.level = wanted.level;
            Some(set("volume", alloc::format!("{}", wanted.level)))
        } else if wanted.muted != self.known.muted {
            self.known.muted = wanted.muted;
            Some(set("mute", if wanted.muted { "1" } else { "0" }))
        } else {
            None
        }
    }
}
