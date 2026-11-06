//! Settings > Devices: other devices' notifications, quiet hours and what notifications show. PARITY.md section 4.3. Oscar
//! gets no notifications itself, and it doesn't know its time zone, so saving leaves the server's alone.
use alloc::{collections::VecDeque, string::{String, ToString}, vec::Vec};
use super::parts::{Ago, FocusBack, Page, QUIET, ago, buttons, group, joined, line, note, set_line};
use super::super::Shared;
use crate::{
    api::{Device, DeviceList, NotifySettings},
    endpoints::{Answer, Api},
    m,
    net::{News, Request},
};
use oscar_ui::{
    Alert, Answer as Choice, Backend, Event, Id, Msg, OpenDialog, Ui,
    widgets::{Button, Column, Grid, Label, Select, Stack},
};
use serde_json::{Map, Value, json};

/// The server's words for what notifications show, in the order they're offered.
const PREVIEWS: [&str; 3] = ["task", "full", "hidden"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Asked {
    Load,
    Quiet,
    Preview,
}

struct DeviceRow {
    root: Id<Column>,
    remove: Id<Button>,
    id: String,
    name: String,
}

pub(super) struct Devices {
    page: Page,
    /// Why there are no devices, if there aren't.
    absent: Id<Label>,
    not_set_up: Id<Label>,
    list: Id<Column>,
    rows: Vec<DeviceRow>,
    shown: Option<DeviceList>,
    test: Id<Button>,
    from: Id<Select>,
    to: Id<Select>,
    zone: Id<Label>,
    save: Id<Button>,
    clear: Id<Button>,
    preview: Id<Select>,
    refresh: Id<Button>,
    settings: Option<NotifySettings>,
    /// Whether quiet hours have changes not saved yet, which what the server says doesn't touch.
    edited: bool,
    /// What's been asked and not answered, in order, as the network thread answers in order.
    asked: VecDeque<Asked>,
    /// Whether the page is still saying it's loading.
    loading: bool,
    removing: Option<(OpenDialog, String)>,
    back: FocusBack,
}

/// Every half hour of the day, with "Off" first, and any other time the server has.
fn time_options<B: Backend>(ui: &Ui<B>, also: &[Option<&str>]) -> Vec<String> {
    let mut times: Vec<String> = (0..48).map(|half| format!("{:02}:{:02}", half / 2, half % 2 * 30)).collect();
    for time in also.iter().flatten() {
        if !times.iter().any(|other| other == time) {
            times.push(time.to_string());
        }
    }
    times.sort();
    times.insert(0, ui.intl().format(&m::settings_quiet_off()));
    times
}

impl Devices {
    pub(super) fn build<B: Backend>(ui: &mut Ui<B>, stack: Id<Stack>) -> Self {
        let page = Page::build(ui, stack);

        let devices = group(ui, page.body, Some(m::settings_devices()));
        let not_set_up = line(ui, devices);
        let absent = line(ui, devices);
        let list = ui.add(devices, Column::new().gap(8));
        let row = buttons(ui, devices);
        let test = ui.add(row, Button::new(m::settings_devices_test()));
        ui.set_visible(test, false);

        let quiet = group(ui, page.body, Some(m::settings_quiet()));
        note(ui, quiet, m::settings_quiet_detail());
        let grid = ui.add(quiet, Grid::new(2).gap(6));
        ui.add(grid, Label::new(m::settings_quiet_from()));
        let options = time_options(ui, &[]);
        let from = ui.add(grid, Select::new(m::settings_quiet_from(), options.clone()));
        ui.add(grid, Label::new(m::settings_quiet_to()));
        let to = ui.add(grid, Select::new(m::settings_quiet_to(), options));
        let zone = line(ui, quiet);
        let row = buttons(ui, quiet);
        let save = ui.add(row, Button::new(m::settings_save()));
        let clear = ui.add(row, Button::new(m::settings_clear()));

        let text = group(ui, page.body, Some(m::settings_preview()));
        let grid = ui.add(text, Grid::new(2).gap(6));
        ui.add(grid, Label::new(m::settings_preview_show()));
        let words = [m::settings_preview_task(), m::settings_preview_full(), m::settings_preview_hidden()].map(|word| ui.intl().format(&word));
        let preview = ui.add(grid, Select::new(m::settings_preview_show(), words.to_vec()));

        let row = buttons(ui, page.body);
        let refresh = ui.add(row, Button::new(m::settings_refresh()));

        ui.set_enabled(save, false);
        ui.set_enabled(preview, false);
        Self {
            page,
            absent,
            not_set_up,
            list,
            rows: Vec::new(),
            shown: None,
            test,
            from,
            to,
            zone,
            save,
            clear,
            preview,
            refresh,
            settings: None,
            edited: false,
            asked: VecDeque::new(),
            loading: false,
            removing: None,
            back: FocusBack::default(),
        }
    }

    pub(super) fn show<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        if self.settings.is_none() {
            self.loading = true;
            self.page.say(ui, m::settings_loading());
        }
        self.load(shared);
    }

    /// Asks again for what the server has. Nothing being typed changes, and the keyboard stays where it is.
    pub(super) fn load(&mut self, shared: &mut Shared) {
        self.asked.push_back(Asked::Load);
        shared.ask(Request::Api(Api::Devices));
        shared.ask(Request::Api(Api::Notify));
    }

    fn chosen_time<B: Backend>(ui: &Ui<B>, select: Id<Select>) -> Option<String> {
        let select = ui.get(select)?;
        select.chosen().filter(|at| *at > 0).and_then(|at| select.option(at)).map(str::to_string)
    }

    fn show_time<B: Backend>(ui: &mut Ui<B>, select: Id<Select>, time: Option<&str>, options: &[String]) {
        let at = time.and_then(|time| options.iter().position(|option| option == time)).unwrap_or(0);
        ui.update(select, |select, _| {
            select.set_options(options.to_vec());
            select.set_chosen(Some(at));
        });
    }

    fn show_devices<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &Shared, list: &DeviceList) {
        if self.shown.as_ref() == Some(list) {
            return;
        }
        self.shown = Some(list.clone());
        for row in self.rows.drain(..) {
            ui.remove(row.root);
        }
        set_line(ui, self.not_set_up, (!list.sending).then(m::settings_devices_not_set_up));
        set_line(ui, self.absent, list.devices.is_empty().then(m::settings_devices_empty));
        for device in &list.devices {
            let root = ui.add(self.list, Column::new().gap(2));
            ui.add(root, Label::plain(device.name.clone()));
            let about = Self::about(ui, shared, device);
            ui.add(root, Label::new(about).color(QUIET));
            let row = buttons(ui, root);
            let remove = ui.add(row, Button::new(m::settings_remove()));
            self.rows.push(DeviceRow { root, remove, id: device.id.clone(), name: device.name.clone() });
        }
        ui.set_visible(self.test, list.sending && !list.devices.is_empty());
    }

    /// `Notifications · Calls · Last seen 5m ago`.
    fn about<B: Backend>(ui: &Ui<B>, shared: &Shared, device: &Device) -> Msg {
        let mut parts = vec![if device.alerts { m::settings_devices_notifications() } else { m::settings_devices_no_notifications() }];
        if device.calls {
            parts.push(m::settings_calls());
        }
        parts.push(match ago(ui, device.last_seen_at, shared.now()) {
            Some(Ago::JustNow) => m::settings_machines_seen_now(),
            Some(Ago::Since(age)) => m::settings_machines_seen(age.as_str()),
            Some(Ago::On(date)) => m::settings_machines_seen_on(date.as_str()),
            None => m::settings_machines_not_connected(),
        });
        joined(ui, &parts)
    }

    fn show_settings<B: Backend>(&mut self, ui: &mut Ui<B>, settings: &NotifySettings) {
        if !self.edited {
            let options = time_options(ui, &[settings.quiet_start.as_deref(), settings.quiet_end.as_deref()]);
            Self::show_time(ui, self.from, settings.quiet_start.as_deref(), &options);
            Self::show_time(ui, self.to, settings.quiet_end.as_deref(), &options);
        }
        if !self.asked.contains(&Asked::Preview) {
            let at = PREVIEWS.iter().position(|preview| *preview == settings.preview).unwrap_or(0);
            ui.update(self.preview, |preview, _| preview.set_chosen(Some(at)));
            ui.set_enabled(self.preview, true);
        }
        set_line(ui, self.zone, (!settings.timezone.is_empty()).then(|| m::settings_quiet_zone(settings.timezone.as_str())));
        ui.set_enabled(self.save, !self.asked.contains(&Asked::Quiet));
    }

    /// Sends what's changed. The time zone isn't among it: this machine doesn't know one.
    fn save_quiet<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let Some(settings) = &self.settings else { return };
        let (from, to) = (Self::chosen_time(ui, self.from), Self::chosen_time(ui, self.to));
        let mut change = Map::new();
        if from != settings.quiet_start {
            change.insert(String::from("quietStart"), json!(from));
        }
        if to != settings.quiet_end {
            change.insert(String::from("quietEnd"), json!(to));
        }
        if change.is_empty() {
            self.edited = false;
            self.page.say(ui, m::settings_saved());
            return;
        }
        self.page.quiet(ui);
        self.back.set(self.save);
        ui.set_enabled(self.save, false);
        self.asked.push_back(Asked::Quiet);
        shared.ask(Request::Api(Api::SetNotify(Value::Object(change))));
    }

    pub(super) fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        if let Some((alert, device)) = &self.removing
            && let Some(answer) = alert.handle(&event)
        {
            if answer == Choice::Confirm {
                shared.ask(Request::Api(Api::RemoveDevice(device.clone())));
            }
            self.removing = None;
            return true;
        }
        match event {
            Event::Activated(id) if id == self.refresh => self.load(shared),
            Event::Activated(id) if id == self.test => {
                self.page.quiet(ui);
                shared.ask(Request::Api(Api::TestPush));
            }
            Event::Activated(id) if id == self.save => self.save_quiet(ui, shared),
            Event::Activated(id) if id == self.clear => {
                self.edited = true;
                for select in [self.from, self.to] {
                    ui.update(select, |select, _| select.set_chosen(Some(0)));
                }
            }
            Event::RowChosen(id, row) if id == self.from || id == self.to => {
                self.edited = true;
                let select = if id == self.from { self.from } else { self.to };
                ui.update(select, |select, _| select.set_chosen(Some(row)));
            }
            Event::RowChosen(id, row) if id == self.preview => {
                let (Some(settings), Some(value)) = (&self.settings, PREVIEWS.get(row)) else { return true };
                if settings.preview != *value {
                    ui.update(self.preview, |preview, _| preview.set_chosen(Some(row)));
                    self.back.set(self.preview);
                    ui.set_enabled(self.preview, false);
                    self.page.quiet(ui);
                    self.asked.push_back(Asked::Preview);
                    shared.ask(Request::Api(Api::SetNotify(json!({"preview": value}))));
                }
            }
            Event::Activated(id) => {
                let Some(row) = self.rows.iter().find(|row| id == row.remove) else { return false };
                let (device, name) = (row.id.clone(), row.name.clone());
                self.removing = Alert::new(m::settings_devices_remove_title(), m::settings_value(name.as_str()))
                    .destructive(m::settings_remove())
                    .open(ui)
                    .ok()
                    .map(|alert| (alert, device));
            }
            _ => return false,
        }
        true
    }

    pub(super) fn news<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, news: &News, showing: bool) {
        match news {
            News::Answer(Answer::Devices(list)) => {
                self.show_devices(ui, shared, list);
            }
            News::Answer(Answer::Notify(settings)) => {
                let asked = self.asked.pop_front();
                if core::mem::take(&mut self.loading) {
                    self.page.quiet(ui);
                }
                self.settings = Some(settings.clone());
                if asked == Some(Asked::Quiet) {
                    self.edited = false;
                    self.page.say(ui, m::settings_saved());
                }
                self.show_settings(ui, settings);
                if matches!(asked, Some(Asked::Quiet | Asked::Preview)) {
                    self.back.restore(ui);
                }
            }
            News::Answer(Answer::PushSent(count)) => self.page.say(ui, m::settings_devices_sent(*count)),
            News::Answer(Answer::Done(Api::RemoveDevice(_))) if showing => {
                shared.ask(Request::Api(Api::Devices));
            }
            News::ApiFailed { call: Api::Notify | Api::SetNotify(_), why, .. } => {
                let asked = self.asked.pop_front();
                self.loading = false;
                self.page.say_plain(ui, why);
                // A failed choice goes back to what's saved, and failed times stay for another try.
                if let Some(settings) = self.settings.clone() {
                    self.show_settings(ui, &settings);
                }
                if matches!(asked, Some(Asked::Quiet | Asked::Preview)) {
                    self.back.restore(ui);
                }
            }
            News::ApiFailed { call: Api::Devices | Api::RemoveDevice(_) | Api::TestPush, why, .. } => {
                self.loading = false;
                self.page.say_plain(ui, why);
            }
            _ => {}
        }
    }
}
