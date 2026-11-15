//! Keyboard: which layouts Super-Shift-Space goes between, and key repeat.
use super::{Frame, field, form, number, set, show_row, value};
use crate::{ROW, Request, m};
use alloc::{string::String, vec::Vec};
use oscar_intl::Msg;
use oscar_settingsd::{keys::LAYOUTS, wire::Described};
use oscar_ui::{
    AnyId, Backend, Event, Id, Ui,
    widgets::{Checkbox, Column, Grid, Label, Slider, Stack, primary_shift_shortcut},
};

/// A layout's name, by its position in `LAYOUTS`.
fn layout_name(at: usize) -> Msg {
    match LAYOUTS[at] {
        "us-intl" => m::layout_us_intl(),
        "ar" => m::layout_ar(),
        _ => m::layout_us(),
    }
}

pub struct Keyboard {
    /// Its labels and controls, which a narrow window lays out a column each.
    pub form: Id<Grid>,
    pub frame: Frame,
    layouts: (Id<Label>, Id<Column>),
    boxes: Vec<Id<Checkbox>>,
    switch: Id<Label>,
    delay: (Id<Label>, Id<Slider>),
    rate: (Id<Label>, Id<Slider>),
    /// The layouts in use, in order, as settingsd last said.
    chosen: Vec<&'static str>,
    has: [bool; 3],
}

impl Keyboard {
    pub fn build<B: Backend>(ui: &mut Ui<B>, stack: Id<Stack>) -> Self {
        let frame = Frame::scrolling(ui, stack, m::page_keyboard());
        let grid = form(ui, frame.body);
        let label = ui.add(grid, Label::new(m::layouts()));
        let column = ui.add(grid, Column::new().gap(0));
        ui.set_flex(column, 1);
        let boxes = (0..LAYOUTS.len())
            .map(|at| {
                let check = ui.add(column, Checkbox::new(layout_name(at)));
                ui.set_min_size(check, 0, ROW);
                check
            })
            .collect();
        let switch = ui.add(column, Label::plain(""));
        let delay = field(ui, grid, m::repeat_delay(), Slider::new(m::repeat_delay(), 200, 1000).step(50).with_value(500));
        let rate = field(ui, grid, m::repeat_speed(), Slider::new(m::repeat_speed(), 2, 40).with_value(30));
        Self { frame, form: grid, layouts: (label, column), boxes, switch, delay, rate, chosen: Vec::new(), has: [false; 3] }
    }

    pub fn show<B: Backend>(&mut self, ui: &mut Ui<B>, values: &[Described]) {
        let layout = value(values, "layout");
        let delay = number(values, "key-repeat-delay");
        let rate = number(values, "key-repeat-rate");
        self.has = [layout.is_some(), delay.is_some(), rate.is_some()];
        show_row(ui, self.layouts, layout.is_some());
        show_row(ui, self.delay, delay.is_some());
        show_row(ui, self.rate, rate.is_some());
        if let Some(layout) = layout {
            self.chosen = layout.split(',').filter_map(|name| LAYOUTS.iter().find(|l| **l == name).copied()).collect();
        }
        self.show_layouts(ui);
        for (slider, value) in [(self.delay.1, delay), (self.rate.1, rate)] {
            if let Some(value) = value {
                ui.update(slider, |slider, cx| {
                    if slider.value() != value {
                        slider.set_value(value);
                        cx.repaint();
                    }
                });
            }
        }
    }

    fn show_layouts<B: Backend>(&self, ui: &mut Ui<B>) {
        let alone = self.chosen.len() == 1;
        for (at, check) in self.boxes.iter().enumerate() {
            let on = self.chosen.contains(&LAYOUTS[at]);
            ui.update(*check, |check, _| check.set_checked(on));
            // At least one stays checked.
            ui.set_enabled(*check, !(alone && on));
        }
        ui.set_visible(self.switch, self.chosen.len() > 1);
        if self.chosen.len() > 1 {
            let intl = ui.intl();
            let keys = intl.format(&primary_shift_shortcut(&intl.format(&m::space())));
            // Its isolating marks aren't needed in a line of its own words.
            let keys: String = keys.chars().filter(|c| !matches!(c, '\u{2068}' | '\u{2069}')).collect();
            let line = m::switch_layout(keys);
            ui.update(self.switch, |label, _| label.set_message(line));
        }
    }

    pub fn targets(&self) -> Vec<(Msg, AnyId)> {
        let mut targets = Vec::new();
        if self.has[0] {
            targets.push((m::layouts(), self.boxes[0].into()));
        }
        if self.has[1] {
            targets.push((m::repeat_delay(), self.delay.1.into()));
        }
        if self.has[2] {
            targets.push((m::repeat_speed(), self.rate.1.into()));
        }
        targets
    }

    pub fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, event: Event) -> Option<Request> {
        let Event::Changed(id) = event else { return None };
        if id == self.delay.1 || id == self.rate.1 {
            let (key, slider) = if id == self.delay.1 { ("key-repeat-delay", self.delay.1) } else { ("key-repeat-rate", self.rate.1) };
            let value = ui.get(slider)?.value();
            return Some(set(key, alloc::format!("{value}")));
        }
        let at = self.boxes.iter().position(|check| id == *check)?;
        let on = ui.get(self.boxes[at])?.is_checked();
        let name = LAYOUTS[at];
        let mut chosen = self.chosen.clone();
        chosen.retain(|l| *l != name);
        if on {
            chosen.push(name);
        }
        if chosen.is_empty() {
            self.show_layouts(ui);
            return None;
        }
        self.chosen = chosen;
        self.show_layouts(ui);
        Some(set("layout", self.chosen.join(",")))
    }
}
