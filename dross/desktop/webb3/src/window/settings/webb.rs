//! Settings > Webb: what Webb's thread shows. PARITY.md section 4.4. The value itself is `display::Keeper`'s, as the Webb
//! section reads it too.
use alloc::{string::String, vec::Vec};
use super::parts::{FocusBack, Page, buttons, indented};
use super::super::Shared;
use crate::{api::WEBB_CATEGORIES, endpoints::{Answer, Api}, m, net::News};
use oscar_ui::{Backend, Event, Id, Msg, Ui, widgets::{Button, Checkbox, Stack}};
use serde_json::json;

fn words(category: &str) -> (Msg, Msg) {
    match category {
        "tools" => (m::settings_webb_tools(), m::settings_webb_tools_detail()),
        "thinking" => (m::settings_webb_thinking(), m::settings_webb_thinking_detail()),
        "messages" => (m::settings_webb_messages(), m::settings_webb_messages_detail()),
        "starts" => (m::settings_webb_starts(), m::settings_webb_starts_detail()),
        "reports" => (m::settings_webb_reports(), m::settings_webb_reports_detail()),
        _ => (m::settings_webb_events(), m::settings_webb_events_detail()),
    }
}

pub(super) struct WebbPage {
    page: Page,
    master: Id<Checkbox>,
    checks: Vec<(&'static str, Id<Checkbox>)>,
    retry: Id<Button>,
    /// What went wrong last, until something is tried again.
    error: Option<String>,
    back: FocusBack,
}

impl WebbPage {
    pub(super) fn build<B: Backend>(ui: &mut Ui<B>, stack: Id<Stack>) -> Self {
        let page = Page::build(ui, stack);
        let master = ui.add(page.body, Checkbox::new(m::settings_webb_internal()).detail(m::settings_webb_internal_detail()));
        let under = indented(ui, page.body);
        let checks = WEBB_CATEGORIES
            .iter()
            .map(|category| {
                let (label, detail) = words(category);
                (*category, ui.add(under, Checkbox::new(label).detail(detail)))
            })
            .collect();
        let row = buttons(ui, page.body);
        let retry = ui.add(row, Button::new(m::settings_try_again()));
        ui.set_visible(retry, false);
        Self { page, master, checks, retry, error: None, back: FocusBack::default() }
    }

    pub(super) fn show<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        shared.want_webb_display();
        self.render(ui, shared);
    }

    /// Makes the page what the server last said. While a change is on its way, each box stays as the user left it.
    fn render<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &Shared) {
        let (loaded, saving) = (shared.webb_display.confirmed(), shared.webb_display.saving());
        let value = shared.webb_display();
        match &self.error {
            Some(why) => self.page.say_plain(ui, why),
            None if !loaded => self.page.say(ui, m::settings_loading()),
            None => self.page.quiet(ui),
        }
        ui.set_visible(self.retry, self.error.is_some());
        ui.set_enabled(self.master, loaded && !saving);
        if !saving {
            ui.update(self.master, |check, _| check.set_checked(loaded && value.internal));
        }
        for (category, check) in &self.checks {
            ui.set_enabled(*check, loaded && value.internal && !saving);
            if !saving {
                // With the master off these look clear, and the server keeps what they were.
                ui.update(*check, |check, _| check.set_checked(loaded && value.shows(category)));
            }
        }
        if !saving {
            self.back.restore(ui);
        }
    }

    pub(super) fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        match event {
            Event::Activated(id) if id == self.retry => {
                self.error = None;
                shared.webb_display.load(&mut shared.requests);
                self.render(ui, shared);
            }
            Event::Changed(id) if id == self.master => {
                let on = ui.get(self.master).is_some_and(Checkbox::is_checked);
                self.back.set(self.master);
                self.change(ui, shared, json!({"internal": on}));
            }
            Event::Changed(id) => {
                let Some((category, check)) = self.checks.iter().find(|(_, check)| id == *check).copied() else { return false };
                let on = ui.get(check).is_some_and(Checkbox::is_checked);
                self.back.set(check);
                self.change(ui, shared, json!({"categories": {category: on}}));
            }
            _ => return false,
        }
        true
    }

    fn change<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, change: serde_json::Value) {
        self.error = None;
        if shared.webb_display.confirmed() && !shared.webb_display.saving() {
            shared.webb_display.save(&mut shared.requests, change);
        }
        self.render(ui, shared);
    }

    pub(super) fn news<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, news: &News) {
        match news {
            News::Answer(Answer::WebbDisplay(_)) => {
                self.error = None;
                self.render(ui, shared);
            }
            News::ApiFailed { call: Api::WebbDisplay | Api::SetWebbDisplay(_), why, .. } => {
                self.error = Some(why.clone());
                self.render(ui, shared);
            }
            _ => {}
        }
    }
}
