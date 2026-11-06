//! Settings > Calls: PARITY.md section 4.5. Calls don't happen on this machine: these are the server's preferences, which
//! the phone uses.
use alloc::{collections::VecDeque, string::{String, ToString}, vec::Vec};
use super::parts::{FocusBack, Page, buttons, group, line, note, set_line, set_plain_line};
use super::super::Shared;
use crate::{
    api::CallSettings,
    endpoints::{Answer, Api},
    m,
    net::{News, Request},
};
use oscar_ui::{
    Backend, Event, Id, Ui,
    widgets::{Button, Checkbox, Column, Grid, Label, Select, Stack, TextArea},
};
use serde_json::{Value, json};

/// The server's words for who answers, in the order they're offered.
const ANSWERERS: [&str; 2] = ["webb", "fast"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Asked {
    Load,
    Save,
}

pub(super) struct Calls {
    page: Page,
    controls: Id<Column>,
    who: Id<Select>,
    availability: Id<Label>,
    fast: Id<Column>,
    model: Id<TextArea>,
    save_model: Id<Button>,
    effort: Id<Select>,
    fast_mode: Id<Checkbox>,
    last_error: Id<Label>,
    refresh: Id<Button>,
    value: Option<CallSettings>,
    /// What's been asked and not answered, in order, as the network thread answers in order.
    asked: VecDeque<Asked>,
    error: Option<String>,
    back: FocusBack,
}

impl Calls {
    pub(super) fn build<B: Backend>(ui: &mut Ui<B>, stack: Id<Stack>) -> Self {
        let page = Page::build(ui, stack);
        note(ui, page.body, m::settings_calls_intro());
        let controls = ui.add(page.body, Column::new().gap(10));
        let grid = ui.add(controls, Grid::new(2).gap(6));
        ui.add(grid, Label::new(m::settings_calls_who()));
        let words = [m::settings_webb(), m::settings_calls_fast()].map(|word| ui.intl().format(&word));
        let who = ui.add(grid, Select::new(m::settings_calls_who(), words.to_vec()));
        let availability = line(ui, controls);

        let fast = group(ui, controls, Some(m::settings_calls_fast()));
        ui.add(fast, Label::new(m::settings_calls_model()));
        let model = ui.add(fast, TextArea::field().label(m::settings_calls_model()).submit_on_enter().max_bytes(1024));
        let row = buttons(ui, fast);
        let save_model = ui.add(row, Button::new(m::settings_calls_save_model()));
        let grid = ui.add(fast, Grid::new(2).gap(6));
        ui.add(grid, Label::new(m::settings_calls_reasoning()));
        let effort = ui.add(grid, Select::new(m::settings_calls_reasoning(), Vec::new()));
        let fast_mode = ui.add(fast, Checkbox::new(m::settings_calls_fast_mode()).detail(m::settings_calls_fast_mode_detail()));

        let last_error = line(ui, controls);
        let row = buttons(ui, page.body);
        let refresh = ui.add(row, Button::new(m::settings_refresh()));
        ui.set_visible(controls, false);
        Self { page, controls, who, availability, fast, model, save_model, effort, fast_mode, last_error, refresh, value: None, asked: VecDeque::new(), error: None, back: FocusBack::default() }
    }

    pub(super) fn show<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        self.load(shared);
        self.render(ui);
    }

    pub(super) fn load(&mut self, shared: &mut Shared) {
        self.asked.push_back(Asked::Load);
        shared.ask(Request::Api(Api::Calls));
    }

    fn saving(&self) -> bool {
        self.asked.contains(&Asked::Save)
    }

    /// Makes the page what the server last said. Only a change on its way holds the controls, as a reload shouldn't take
    /// the keyboard from a field being typed in.
    fn render<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let saving = self.saving();
        match &self.error {
            Some(why) => self.page.say_plain(ui, why),
            None if self.value.is_none() => self.page.say(ui, m::settings_loading()),
            None => self.page.quiet(ui),
        }
        ui.set_visible(self.controls, self.value.is_some());
        ui.set_enabled(self.who, !saving);
        ui.set_enabled(self.refresh, !saving);
        let Some(value) = self.value.clone() else { return };
        let is_fast = value.answerer == "fast";
        ui.set_enabled(self.fast, is_fast && !saving);
        if !saving {
            ui.update(self.who, |who, _| who.set_chosen(Some(usize::from(is_fast))));
            ui.update(self.effort, |effort, _| {
                effort.set_options(value.efforts.clone());
                effort.set_chosen(value.efforts.iter().position(|e| *e == value.effort));
            });
            ui.update(self.fast_mode, |mode, _| mode.set_checked(value.fast_mode));
        }
        set_line(ui, self.availability, (!value.calls).then(m::settings_calls_not_set_up));
        if value.calls {
            set_plain_line(ui, self.availability, if is_fast { value.unavailable.as_deref().unwrap_or("") } else { "" });
        }
        set_plain_line(ui, self.last_error, value.last_error.as_ref().map_or("", |(_, message)| message.as_str()));
        if !saving {
            self.back.restore(ui);
        }
    }

    fn change<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, change: Value) {
        self.error = None;
        self.asked.push_back(Asked::Save);
        shared.ask(Request::Api(Api::SetCalls(change)));
        self.render(ui);
    }

    /// Nothing's saved for a blank or unchanged field, which goes back to what's saved.
    fn save_model<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let Some(saved) = self.value.as_ref().map(|value| value.model.clone()) else { return };
        let typed = ui.get(self.model).map_or(String::new(), |field| field.text().trim().to_string());
        if typed.is_empty() || typed == saved {
            ui.update(self.model, |field, cx| field.set_text(cx, &saved));
        } else {
            self.back.set(self.model);
            self.change(ui, shared, json!({"model": typed}));
        }
    }

    pub(super) fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        match event {
            Event::Activated(id) if id == self.refresh => {
                self.error = None;
                self.load(shared);
                self.render(ui);
            }
            Event::Activated(id) if id == self.save_model => self.save_model(ui, shared),
            Event::Submitted(id) if id == self.model => self.save_model(ui, shared),
            Event::RowChosen(id, row) if id == self.who => {
                let Some(answerer) = ANSWERERS.get(row) else { return true };
                if self.value.as_ref().is_some_and(|value| value.answerer != *answerer) {
                    ui.update(self.who, |who, _| who.set_chosen(Some(row)));
                    self.back.set(self.who);
                    self.change(ui, shared, json!({"answerer": answerer}));
                }
            }
            Event::RowChosen(id, row) if id == self.effort => {
                let Some(effort) = self.value.as_ref().and_then(|value| value.efforts.get(row)).cloned() else { return true };
                if self.value.as_ref().is_some_and(|value| value.effort != effort) {
                    ui.update(self.effort, |select, _| select.set_chosen(Some(row)));
                    self.back.set(self.effort);
                    self.change(ui, shared, json!({"effort": effort}));
                }
            }
            Event::Changed(id) if id == self.fast_mode => {
                let on = ui.get(self.fast_mode).is_some_and(Checkbox::is_checked);
                self.back.set(self.fast_mode);
                self.change(ui, shared, json!({"fastMode": on}));
            }
            _ => return false,
        }
        true
    }

    pub(super) fn news<B: Backend>(&mut self, ui: &mut Ui<B>, news: &News) {
        match news {
            News::Answer(Answer::Calls(value)) => {
                self.asked.pop_front();
                // What's in the field stays if it's been typed in. If it says what was saved, it follows.
                let typed = ui.get(self.model).map_or(String::new(), TextArea::text);
                let untouched = self.value.as_ref().map_or(true, |old| old.model == typed) || typed.is_empty();
                if untouched || typed == value.model {
                    ui.update(self.model, |field, cx| field.set_text(cx, &value.model));
                }
                self.value = Some(value.clone());
                self.error = None;
                self.render(ui);
            }
            News::ApiFailed { call: Api::Calls | Api::SetCalls(_), why, .. } => {
                self.asked.pop_front();
                self.error = Some(why.clone());
                self.render(ui);
            }
            _ => {}
        }
    }
}
