//! The system volume.
use crate::{Outcome, m};
pub use audiod::stream::Volume;
use oscar_ui::{
    Backend, Event, Id, Ui,
    widgets::{Checkbox, Column, Slider},
};

pub const VOLUME_SIZE: (u32, u32) = (240, 84);

/// The system volume: a slider and a mute box. What the user sets is taken with `take_wanted`.
pub struct VolumePanel {
    level: Id<Slider>,
    mute: Id<Checkbox>,
    wanted: Option<Volume>,
}
impl VolumePanel {
    /// Builds the panel in `parent`.
    pub fn build<B: Backend>(ui: &mut Ui<B>, parent: Id<Column>, volume: Volume) -> Self {
        Self::build_sized(ui, parent, volume, 0)
    }
    /// The same, with controls at least `row` high, for a touch screen.
    pub fn build_sized<B: Backend>(ui: &mut Ui<B>, parent: Id<Column>, volume: Volume, row: u32) -> Self {
        let page = ui.add(parent, Column::new().padding(10).gap(8));
        let level = ui.add(page, Slider::new(m::volume_level(), 0, 100).step(5).with_value(volume.level as i64));
        let mute = ui.add(page, Checkbox::new(m::volume_mute()).checked(volume.muted));
        ui.set_min_size(level, 0, row);
        ui.set_min_size(mute, 0, row);
        ui.focus(level);
        Self { level, mute, wanted: None }
    }
    /// Shows what the service says, unless the user has just set something else.
    pub fn show<B: Backend>(&mut self, ui: &mut Ui<B>, volume: Volume) {
        if self.wanted.is_none() {
            ui.update(self.level, |slider, cx| {
                if slider.value() != volume.level as i64 {
                    slider.set_value(volume.level as i64);
                    cx.repaint();
                }
            });
            ui.update(self.mute, |check, _| check.set_checked(volume.muted));
        }
    }
    /// What the user set since last asked.
    pub fn take_wanted(&mut self) -> Option<Volume> {
        self.wanted.take()
    }
    pub fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, event: Event) -> Outcome {
        match event {
            Event::CloseRequested | Event::WindowFocus(false) => return Outcome::Close,
            Event::Changed(id) if id == self.level || id == self.mute => {
                let level = ui.get(self.level).map_or(0, |slider| slider.value()).clamp(0, 100) as u8;
                let muted = ui.get(self.mute).is_some_and(|check| check.is_checked());
                self.wanted = Some(Volume { level, muted });
            }
            _ => {}
        }
        Outcome::Stay
    }
}
