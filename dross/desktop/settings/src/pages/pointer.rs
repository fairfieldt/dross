//! Pointer: its speed, and which way scrolling goes.
use super::{Frame, field, form, number, set, show_row, unlabelled, value};
use crate::{Request, m};
use alloc::vec::Vec;
use oscar_intl::Msg;
use oscar_settingsd::wire::Described;
use oscar_ui::{AnyId, Backend, Event, Id, Ui, widgets::{Checkbox, Grid, Label, Slider, Stack}};

pub struct Pointer {
    /// Its labels and controls, which a narrow window lays out a column each.
    pub form: Id<Grid>,
    pub frame: Frame,
    speed: (Id<Label>, Id<Slider>),
    natural: (Id<Label>, Id<Checkbox>),
    has: (bool, bool),
}

impl Pointer {
    pub fn build<B: Backend>(ui: &mut Ui<B>, stack: Id<Stack>) -> Self {
        let frame = Frame::scrolling(ui, stack, m::page_pointer());
        let grid = form(ui, frame.body);
        let speed = field(ui, grid, m::pointer_speed(), Slider::new(m::pointer_speed(), 1, 10).with_value(5));
        let natural = unlabelled(ui, grid, Checkbox::new(m::natural_scrolling()).detail(m::natural_scrolling_detail()));
        Self { frame, form: grid, speed, natural, has: (false, false) }
    }
    pub fn show<B: Backend>(&mut self, ui: &mut Ui<B>, values: &[Described]) {
        let speed = number(values, "pointer-speed");
        let natural = value(values, "natural-scroll");
        self.has = (speed.is_some(), natural.is_some());
        show_row(ui, self.speed, speed.is_some());
        show_row(ui, self.natural, natural.is_some());
        if let Some(speed) = speed {
            ui.update(self.speed.1, |slider, cx| {
                if slider.value() != speed {
                    slider.set_value(speed);
                    cx.repaint();
                }
            });
        }
        ui.update(self.natural.1, |check, _| check.set_checked(natural == Some("1")));
    }
    pub fn targets(&self) -> Vec<(Msg, AnyId)> {
        let mut targets = Vec::new();
        if self.has.0 {
            targets.push((m::pointer_speed(), self.speed.1.into()));
        }
        if self.has.1 {
            targets.push((m::natural_scrolling(), self.natural.1.into()));
        }
        targets
    }
    pub fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, event: Event) -> Option<Request> {
        match event {
            Event::Changed(id) if id == self.speed.1 => {
                let speed = ui.get(self.speed.1)?.value();
                Some(set("pointer-speed", alloc::format!("{speed}")))
            }
            Event::Changed(id) if id == self.natural.1 => {
                let on = ui.get(self.natural.1)?.is_checked();
                Some(set("natural-scroll", if on { "1" } else { "0" }))
            }
            _ => None,
        }
    }
}
