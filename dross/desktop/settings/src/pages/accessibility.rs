//! Appearance of Oscar toolkit windows opened after the preference changes.
use super::{Frame, field, form, number, set, show_row, unlabelled, value};
use crate::{Request, m};
use alloc::vec::Vec;
use oscar_intl::Msg;
use oscar_settingsd::wire::Described;
use oscar_ui::{AnyId, Backend, Event, Id, Ui, widgets::{Checkbox, Grid, Label, Slider, Stack}};

pub struct Accessibility {
    pub frame: Frame,
    pub form: Id<Grid>,
    size: (Id<Label>, Id<Slider>),
    focus: (Id<Label>, Id<Checkbox>),
    visible: [bool; 2],
}
impl Accessibility {
    pub fn build<B: Backend>(ui: &mut Ui<B>, stack: Id<Stack>) -> Self {
        let frame = Frame::scrolling(ui, stack, m::page_accessibility());
        let grid = form(ui, frame.body);
        let size = field(ui, grid, m::text_size(), Slider::new(m::text_size(), 13, 21).with_value(13));
        let focus = unlabelled(ui, grid, Checkbox::new(m::strong_focus()));
        ui.add(frame.body, Label::new(m::reopen_apps()));
        Self { frame, form: grid, size, focus, visible: [false; 2] }
    }
    pub fn show<B: Backend>(&mut self, ui: &mut Ui<B>, values: &[Described]) {
        let size = number(values, "text-size");
        let focus = value(values, "strong-focus");
        self.visible = [size.is_some(), focus.is_some()];
        show_row(ui, self.size, self.visible[0]);
        show_row(ui, self.focus, self.visible[1]);
        if let Some(value) = size {
            ui.update(self.size.1, |slider, cx| {
                if slider.value() != value { slider.set_value(value); cx.repaint(); }
            });
        }
        ui.update(self.focus.1, |check, _| check.set_checked(focus == Some("1")));
    }
    pub fn targets(&self) -> Vec<(Msg, AnyId)> {
        [(m::text_size(), self.size.1.into()), (m::strong_focus(), self.focus.1.into())]
            .into_iter().zip(self.visible).filter_map(|(target, visible)| visible.then_some(target)).collect()
    }
    pub fn handle<B: Backend>(&self, ui: &Ui<B>, event: Event) -> Option<Request> {
        match event {
            Event::Changed(id) if id == self.size.1 => Some(set("text-size", alloc::format!("{}", ui.get(self.size.1)?.value()))),
            Event::Changed(id) if id == self.focus.1 => Some(set("strong-focus", if ui.get(self.focus.1)?.is_checked() { "1" } else { "0" })),
            _ => None,
        }
    }
}
