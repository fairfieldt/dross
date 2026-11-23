//! Display: brightness, and when the display turns off. settingsd describes `display-off-battery` only where
//! there is a battery; with the charger's time alone, there is one turn-off row.
use super::{Frame, field, form, number, set, show_row, value};
use crate::{Request, m};
use alloc::{string::String, vec::Vec};
use oscar_intl::Msg;
use oscar_settingsd::{keys::DISPLAY_OFF, wire::Described};
use oscar_ui::{
    AnyId, Backend, Event, Id, Ui,
    widgets::{Button, Grid, Label, Select, Slider, Stack},
};

const BACKGROUNDS: [&str; 6] = ["default", "slate", "blue", "green", "fit", "fill"];

pub struct Display {
    pub frame: Frame,
    background: (Id<Label>, Id<Select>),
    has_background: bool,
    choose: Id<Button>,
    picker: bool,
    brightness: (Id<Label>, Id<Slider>),
    heading: Id<Label>,
    times: Id<Grid>,
    form: Id<Grid>,
    battery: (Id<Label>, Id<Select>),
    charger: (Id<Label>, Id<Select>),
    has: [bool; 3],
}

/// The choice a value is: `never` is the last.
pub fn choice_of(value: &str) -> Option<usize> {
    let seconds = if value == "never" {
        0
    } else {
        value.parse().ok()?
    };
    DISPLAY_OFF.iter().position(|s| *s == seconds)
}
fn value_of(choice: usize) -> Option<String> {
    DISPLAY_OFF.get(choice).map(|s| {
        if *s == 0 {
            String::from("never")
        } else {
            alloc::format!("{s}")
        }
    })
}

impl Display {
    /// The page's forms, which a narrow window lays out a column each.
    pub fn forms(&self) -> [Id<Grid>; 2] {
        [self.form, self.times]
    }
    pub fn build<B: Backend>(ui: &mut Ui<B>, stack: Id<Stack>) -> Self {
        let frame = Frame::scrolling(ui, stack, m::page_display());
        let grid = form(ui, frame.body);
        let brightness = field(
            ui,
            grid,
            m::brightness(),
            Slider::new(m::brightness(), 1, 100),
        );
        let choices = [
            m::original(),
            m::slate(),
            m::blue(),
            m::green(),
            m::fit_picture(),
            m::fill_picture(),
        ]
        .iter()
        .map(|s| ui.intl().format(s))
        .collect::<Vec<_>>();
        let background = field(
            ui,
            grid,
            m::background(),
            Select::new(m::background(), choices),
        );
        let choose = ui.add(frame.body, Button::new(m::choose_picture()));
        ui.set_visible(choose, false);
        let heading = ui.add(frame.body, Label::new(m::display_off()));
        let times = form(ui, frame.body);
        let intl = ui.intl();
        let options: Vec<String> = DISPLAY_OFF
            .iter()
            .map(|s| {
                if *s == 0 {
                    intl.format(&m::never())
                } else {
                    intl.format(&m::minutes(*s as i64 / 60))
                }
            })
            .collect();
        let battery = field(
            ui,
            times,
            m::on_battery(),
            Select::new(m::on_battery(), options.clone()),
        );
        let charger = field(
            ui,
            times,
            m::on_charger(),
            Select::new(m::on_charger(), options),
        );
        Self {
            frame,
            background,
            has_background: false,
            choose,
            picker: false,
            brightness,
            heading,
            times,
            form: grid,
            battery,
            charger,
            has: [false; 3],
        }
    }
    pub fn allow_picker<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.picker = true;
        ui.set_visible(self.choose, self.has_background);
    }
    pub fn show<B: Backend>(&mut self, ui: &mut Ui<B>, values: &[Described]) {
        let background = value(values, "background");
        self.has_background = background.is_some();
        ui.set_visible(self.choose, self.has_background && self.picker);
        show_row(ui, self.background, self.has_background);
        ui.update(self.background.1, |select, _| {
            select.set_chosen(background.and_then(|v| BACKGROUNDS.iter().position(|b| *b == v)))
        });
        let brightness = number(values, "brightness");
        let battery = value(values, "display-off-battery");
        let charger = value(values, "display-off-charger");
        self.has = [brightness.is_some(), battery.is_some(), charger.is_some()];
        show_row(ui, self.brightness, brightness.is_some());
        if let Some(level) = brightness {
            ui.update(self.brightness.1, |slider, cx| {
                if slider.value() != level {
                    slider.set_value(level);
                    cx.repaint();
                }
            });
        }
        // Both times go under one heading; one alone is a row of its own.
        let both = battery.is_some() && charger.is_some();
        ui.set_visible(self.heading, both);
        ui.set_visible(self.times, battery.is_some() || charger.is_some());
        show_row(ui, self.battery, battery.is_some());
        show_row(ui, self.charger, charger.is_some());
        let (on_battery, on_charger) = if both {
            (m::on_battery(), m::on_charger())
        } else {
            (m::display_off_after(), m::display_off_after())
        };
        ui.update(self.battery.0, |label, _| label.set_message(on_battery));
        ui.update(self.charger.0, |label, _| label.set_message(on_charger));
        for (select, value) in [(self.battery.1, battery), (self.charger.1, charger)] {
            if let Some(value) = value {
                ui.update(select, |select, _| select.set_chosen(choice_of(value)));
            }
        }
    }
    pub fn targets(&self) -> Vec<(Msg, AnyId)> {
        let mut targets = Vec::new();
        if self.has_background {
            targets.push((m::background(), self.background.1.into()));
        }
        if self.has[0] {
            targets.push((m::brightness(), self.brightness.1.into()));
        }
        match (self.has[1], self.has[2]) {
            (true, true) => {
                targets.push((m::display_off(), self.battery.1.into()));
                targets.push((m::on_battery(), self.battery.1.into()));
                targets.push((m::on_charger(), self.charger.1.into()));
            }
            (true, false) => targets.push((m::display_off_after(), self.battery.1.into())),
            (false, true) => targets.push((m::display_off_after(), self.charger.1.into())),
            (false, false) => {}
        }
        targets
    }
    pub fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, event: Event) -> Option<Request> {
        match event {
            Event::Activated(id) if id == self.choose => Some(Request::ChooseWallpaper),
            Event::RowChosen(id, choice) if id == self.background.1 => {
                Some(set("background", *BACKGROUNDS.get(choice)?))
            }
            Event::Changed(id) if id == self.brightness.1 => {
                let level = ui.get(self.brightness.1)?.value();
                Some(set("brightness", alloc::format!("{level}")))
            }
            Event::RowChosen(id, choice) if id == self.battery.1 => {
                Some(set("display-off-battery", value_of(choice)?))
            }
            Event::RowChosen(id, choice) if id == self.charger.1 => {
                Some(set("display-off-charger", value_of(choice)?))
            }
            _ => None,
        }
    }
}
