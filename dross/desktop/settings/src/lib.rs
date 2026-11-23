//! The Settings window (DESIGN.md): a search field over a list of pages, beside the page showing. Below
//! `NARROW_BELOW` wide the list and the page take turns, with Back and Escape. A page is listed only when what it
//! changes is here: Wi-Fi and Bluetooth when the program has their services, the rest when settingsd describes
//! their keys. The program asks the services; this is the window alone, apart from the Wi-Fi panel, which asks its
//! service itself through the `Wifi` the program passes to `handle`.
#![no_std]

extern crate alloc;

pub mod pages;

use alloc::{format, string::String, vec::Vec};
use oscar_bluetooth_control::{Description, Device, DeviceId, Pairing, Status};
use oscar_intl::{Intl, Msg};
use oscar_panels::wifi::Wifi;
use oscar_settingsd::wire::Described;
use oscar_ui::{
    AnyId, Backend, Event, Id, Key, Ui,
    widgets::{Button, Column, List, ListRow, Row, Scroll, Split, Stack, TextArea},
};
use pages::{
    about::About, all_settings::AllSettings, bluetooth::Bluetooth, date_time::DateTime, display::Display,
    accessibility::Accessibility,
    keyboard::Keyboard, permissions::Permissions, pointer::Pointer, sound::Sound, wifi::WifiPage, Frame,
};
pub use pages::{about::Machine, bluetooth::Search};

include!(concat!(env!("OUT_DIR"), "/messages.rs"));

pub const WIDTH: u32 = 720;
pub const HEIGHT: u32 = 480;
/// The least the window can be made.
pub const LEAST_WIDTH: u32 = 320;
pub const LEAST_HEIGHT: u32 = 400;
/// Below this width the list and the page take turns.
pub const NARROW_BELOW: u32 = 520;
/// The list's width beside the page.
pub const LIST_WIDTH: u32 = 180;
/// The least a button or a row is high: a finger's, as the touch shell's targets are. A mouse loses nothing.
pub const ROW: u32 = 44;
/// The least a button in a row is wide.
pub const ROW_BUTTON: u32 = 80;
/// How often the program asks a service while something the user started is under way on the page showing.
pub const ASK_MS: u64 = 500;
/// How often it looks otherwise, for changes made elsewhere.
pub const LOOK_MS: u64 = 3000;

/// What the window asks its program to ask a service.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    ChooseWallpaper,
    /// Bluetooth on (true) or off.
    Power(bool),
    /// A search for nearby Bluetooth devices.
    Search,
    Pair(DeviceId),
    Connect(DeviceId),
    Disconnect(DeviceId),
    Forget(DeviceId),
    /// settingsd: a key to this value.
    Set(String, String),
    /// settingsd: a key back to its default.
    Reset(String),
    ResetAll,
    /// settingsd: takes back a permission line, `shell microphone allow`.
    SetAppAccess { deny_line: String, allow: bool },
    Revoke(String),
}

/// A page, in the list's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Wifi,
    Bluetooth,
    Sound,
    Display,
    Keyboard,
    Pointer,
    DateTime,
    Accessibility,
    Apps,
    Permissions,
    About,
    All,
}
pub const PAGES: [Page; 12] = [
    Page::Wifi,
    Page::Bluetooth,
    Page::Sound,
    Page::Display,
    Page::Keyboard,
    Page::Pointer,
    Page::DateTime,
    Page::Accessibility,
    Page::Apps,
    Page::Permissions,
    Page::About,
    Page::All,
];

impl Page {
    pub fn key(self) -> &'static str {
        match self {
            Page::Wifi => "wifi",
            Page::Bluetooth => "bluetooth",
            Page::Sound => "sound",
            Page::Display => "display",
            Page::Keyboard => "keyboard",
            Page::Pointer => "pointer",
            Page::DateTime => "date-time",
            Page::Accessibility => "accessibility",
            Page::Apps => "apps",
            Page::Permissions => "permissions",
            Page::About => "about",
            Page::All => "all",
        }
    }
    pub fn name(self) -> Msg {
        match self {
            Page::Wifi => m::page_wifi(),
            Page::Bluetooth => m::page_bluetooth(),
            Page::Sound => m::page_sound(),
            Page::Display => m::page_display(),
            Page::Keyboard => m::page_keyboard(),
            Page::Pointer => m::page_pointer(),
            Page::DateTime => m::page_date_time(),
            Page::Accessibility => m::page_accessibility(),
            Page::Apps => m::page_apps(),
            Page::Permissions => m::page_permissions(),
            Page::About => m::page_about(),
            Page::All => m::page_all(),
        }
    }
    /// The page that shows a settingsd key.
    pub fn of(key: &str) -> Page {
        match key {
            "volume" | "mute" => Page::Sound,
            "background" | "brightness" | "display-off-battery" | "display-off-charger" => Page::Display,
            "layout" | "key-repeat-delay" | "key-repeat-rate" => Page::Keyboard,
            "pointer-speed" | "natural-scroll" => Page::Pointer,
            "text-size" | "strong-focus" => Page::Accessibility,
            "timezone" | "clock" => Page::DateTime,
            "open-text" | "open-markdown" | "open-images" | "open-audio" | "open-video" => Page::Apps,
            "wifi" => Page::Wifi,
            _ => Page::All,
        }
    }
    /// The keys whose pages these are, any of which lists it.
    fn keys(self) -> &'static [&'static str] {
        match self {
            Page::Sound => &["volume", "mute"],
            Page::Display => &["background", "brightness", "display-off-battery", "display-off-charger"],
            Page::Keyboard => &["layout", "key-repeat-delay", "key-repeat-rate"],
            Page::Pointer => &["pointer-speed", "natural-scroll"],
            Page::Accessibility => &["text-size", "strong-focus"],
            Page::DateTime => &["timezone", "clock"],
            _ => &[],
        }
    }
}

/// What a key's control is called on its page, for `Couldn't change {name}.`
pub fn label_of(key: &str) -> Option<Msg> {
    if let Some(label) = pages::apps::label(key) { return Some(label); }
    Some(match key {
        "volume" => oscar_panels::m::volume_level(),
        "mute" => oscar_panels::m::volume_mute(),
        "brightness" => m::brightness(),
        "display-off-battery" | "display-off-charger" => m::display_off(),
        "layout" => m::layouts(),
        "key-repeat-delay" => m::repeat_delay(),
        "key-repeat-rate" => m::repeat_speed(),
        "pointer-speed" => m::pointer_speed(),
        "natural-scroll" => m::natural_scrolling(),
        "text-size" => m::text_size(),
        "strong-focus" => m::strong_focus(),
        "timezone" => m::time_zone(),
        "clock" => m::clock_24(),
        "wifi" => oscar_panels::m::wifi_switch(),
        _ => return None,
    })
}

/// What the program has to show.
#[derive(Clone, Debug, Default)]
pub struct Given {
    /// The Wi-Fi service's operations, from its Describe, if the program has the service.
    pub wifi: Option<u32>,
    /// Whether the program has the Bluetooth service.
    pub bluetooth: bool,
    /// Whether the program has settingsd.
    pub settings: bool,
    pub machine: Machine,
}

pub struct Settings {
    pub closed: bool,
    width: u32,
    nav: Id<Column>,
    search: Id<TextArea>,
    list: Id<List>,
    pane: Id<Column>,
    back_row: Id<Row>,
    back: Id<Button>,
    stack: Id<Stack>,
    /// Where each page is in the stack, if it was built.
    index: [Option<usize>; PAGES.len()],
    showing: Page,
    /// Narrow: whether the page shows, rather than the list.
    open: bool,
    /// Whether the user has chosen a page. Until then the first listed shows, as pages come and go.
    chosen: bool,
    wifi: Option<WifiPage>,
    bluetooth: Option<Bluetooth>,
    sound: Sound,
    display: Display,
    keyboard: Keyboard,
    pointer: Pointer,
    date_time: DateTime,
    accessibility: Accessibility,
    apps: pages::apps::Apps,
    permissions: Permissions,
    about: About,
    all: AllSettings,
    settings: bool,
    /// What settingsd last described, kept while it doesn't answer.
    known: Vec<Described>,
    answering: bool,
    answered: bool,
    /// The page a refused change was made on, and what its line names.
    notice: Option<(Page, String)>,
    /// The page the last settingsd request came from.
    asked_from: Option<Page>,
    query: String,
    /// What each search row for a setting opens: its page and its control.
    results: Vec<(Page, AnyId)>,
}

impl Settings {
    /// Builds the window at `width`.
    pub fn build<B: Backend>(ui: &mut Ui<B>, given: Given, width: u32) -> Self {
        let root = ui.root();
        let split = ui.add(root, Split::side_by_side(LIST_WIDTH).limits(140, 280));
        ui.set_flex(split, 1);
        let nav = ui.add(split, Column::new().padding(8).gap(6));
        let search = ui.add(nav, TextArea::field().label(m::search_field()).placeholder(m::search_field()));
        ui.set_min_size(search, 0, ROW);
        let view = ui.add(nav, Scroll::new());
        ui.set_flex(view, 1);
        let list = ui.add(view, List::new().navigation().without_type_ahead().row_least(ROW).label(m::title()));
        let pane = ui.add(split, Column::new());
        let back_row = ui.add(pane, Row::new().padding(8));
        let back = ui.add(back_row, Button::new(m::back()));
        ui.set_min_size(back, ROW_BUTTON, ROW);
        let stack = ui.add(pane, Stack::new());
        ui.set_flex(stack, 1);

        let mut index = [None; PAGES.len()];
        let mut next = 0;
        let mut built = |page: Page| {
            index[page as usize] = Some(next);
            next += 1;
        };
        let wifi = given.wifi.map(|operations| {
            built(Page::Wifi);
            WifiPage::build(ui, stack, operations)
        });
        let bluetooth = given.bluetooth.then(|| {
            built(Page::Bluetooth);
            Bluetooth::build(ui, stack)
        });
        built(Page::Sound);
        let sound = Sound::build(ui, stack);
        built(Page::Display);
        let display = Display::build(ui, stack);
        built(Page::Keyboard);
        let keyboard = Keyboard::build(ui, stack);
        built(Page::Pointer);
        let pointer = Pointer::build(ui, stack);
        built(Page::DateTime);
        let date_time = DateTime::build(ui, stack);
        built(Page::Accessibility);
        let accessibility = Accessibility::build(ui, stack);
        built(Page::Apps);
        let apps=pages::apps::Apps::build(ui,stack);
        built(Page::Permissions);
        let permissions = Permissions::build(ui, stack);
        built(Page::About);
        let about = About::build(ui, stack, &given.machine);
        built(Page::All);
        let all = AllSettings::build(ui, stack);

        let mut settings = Self {
            closed: false,
            width,
            nav,
            search,
            list,
            pane,
            back_row,
            back,
            stack,
            index,
            showing: Page::About,
            open: false,
            chosen: false,
            wifi,
            bluetooth,
            sound,
            display,
            keyboard,
            pointer,
            date_time,
            accessibility,
            apps,
            permissions,
            about,
            all,
            settings: given.settings,
            known: Vec::new(),
            answering: false,
            answered: false,
            notice: None,
            asked_from: None,
            query: String::new(),
            results: Vec::new(),
        };
        settings.showing = settings.listed().first().copied().unwrap_or(Page::About);
        settings.show_pages(ui);
        settings.show_page(ui);
        settings.show_list(ui);
        settings.lay_out(ui);
        // The panels each take focus as they're built: the window starts on its list.
        ui.focus(list);
        settings
    }

    pub fn set_catalog<B: Backend>(&mut self, ui: &mut Ui<B>, entries: Vec<pages::apps::Entry>) {
        self.apps.catalog(ui, entries);
        self.apps.show(ui, &self.known);
        self.show_list(ui);
    }
    pub fn allow_app_permissions(&mut self) { self.apps.managed = true; }

    /// The pages listed, in order.
    pub fn listed(&self) -> Vec<Page> {
        PAGES.into_iter().filter(|page| self.is_listed(*page)).collect()
    }
    fn is_listed(&self, page: Page) -> bool {
        let has = |page: Page| page.keys().iter().any(|key| self.known.iter().any(|d| d.name == *key));
        match page {
            Page::Wifi => self.wifi.is_some(),
            Page::Bluetooth => self.bluetooth.is_some(),
            Page::Sound | Page::Display | Page::Accessibility => self.settings && has(page),
            // Until settingsd has answered, the window server's pages are assumed: it is always there.
            Page::Keyboard | Page::Pointer | Page::DateTime => self.settings && (!self.answered || has(page)),
            Page::Apps => self.apps.present(),
            Page::Permissions | Page::All => self.settings,
            Page::About => true,
        }
    }

    /// The page showing: in a narrow window, none while the list does.
    pub fn showing(&self) -> Option<Page> {
        (!self.narrow() || self.open).then_some(self.showing)
    }
    fn narrow(&self) -> bool {
        self.width < NARROW_BELOW
    }

    /// Opens a page, as choosing it in the list does.
    pub fn open<B: Backend>(&mut self, ui: &mut Ui<B>, page: Page) {
        if !self.is_listed(page) {
            return;
        }
        self.showing = page;
        self.open = true;
        self.chosen = true;
        self.show_page(ui);
        self.lay_out(ui);
        if self.query.is_empty() {
            ui.update(self.list, |list, _| list.select_key(page.key()));
        }
    }
    fn go_back<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.open = false;
        self.lay_out(ui);
        ui.focus(self.list);
    }
    fn show_page<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if let Some(at) = self.index[self.showing as usize] {
            ui.update(self.stack, |stack, cx| {
                stack.show(at);
                cx.relayout();
            });
        }
    }
    fn lay_out<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let narrow = self.narrow();
        // Narrow, a form's labels go above their controls.
        let columns = if narrow { 1 } else { 2 };
        let [brightness, times] = self.display.forms();
        for form in [brightness, times, self.keyboard.form, self.pointer.form, self.accessibility.form, self.apps.grid, self.about.form] {
            ui.update(form, |grid, cx| grid.set_columns(cx, columns));
        }
        ui.set_visible(self.nav, !narrow || !self.open);
        ui.set_visible(self.pane, !narrow || self.open);
        ui.set_visible(self.back_row, narrow && self.open);
    }

    /// The list: every page listed, or what the search finds.
    fn show_list<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let listed = self.listed();
        let intl = ui.intl();
        let query = intl.lowercase(self.query.trim());
        let every = query.is_empty() || finds_app(intl, &query);
        let mut rows = Vec::new();
        self.results.clear();
        for page in &listed {
            let name = intl.format(&page.name());
            if *page == Page::All && every {
                rows.push(ListRow::heading("advanced", intl.format(&m::advanced())));
            }
            if every || intl.lowercase(&name).contains(query.as_str()) {
                rows.push(ListRow::item(page.key(), name));
            }
        }
        if !every {
            for page in &listed {
                for (label, control) in self.targets(*page) {
                    let label = intl.format(&label);
                    if intl.lowercase(&label).contains(query.as_str()) {
                        let key = format!("s{}", self.results.len());
                        self.results.push((*page, control));
                        rows.push(ListRow::item(key, label).detail(intl.format(&page.name())));
                    }
                }
            }
        }
        if rows.is_empty() {
            rows.push(ListRow::message("none", intl.format(&m::no_results())));
        }
        let showing = self.showing.key();
        ui.update(self.list, |list, cx| {
            list.set_rows(cx, rows);
            if every {
                list.select_key(showing);
            }
        });
    }

    /// What the search finds on a page: its controls' labels.
    fn targets(&self, page: Page) -> Vec<(Msg, AnyId)> {
        match page {
            Page::Sound => self.sound.targets(),
            Page::Display => self.display.targets(),
            Page::Keyboard => self.keyboard.targets(),
            Page::Pointer => self.pointer.targets(),
            Page::DateTime => self.date_time.targets(),
            Page::Accessibility => self.accessibility.targets(),
            Page::Apps => self.apps.targets(),
            Page::About => self.about.targets(),
            _ => Vec::new(),
        }
    }

    fn frame(&self, page: Page) -> Option<&Frame> {
        Some(match page {
            Page::Wifi => &self.wifi.as_ref()?.frame,
            Page::Bluetooth => &self.bluetooth.as_ref()?.frame,
            Page::Sound => &self.sound.frame,
            Page::Display => &self.display.frame,
            Page::Keyboard => &self.keyboard.frame,
            Page::Pointer => &self.pointer.frame,
            Page::DateTime => &self.date_time.frame,
            Page::Accessibility => &self.accessibility.frame,
            Page::Apps => &self.apps.frame,
            Page::Permissions => &self.permissions.frame,
            Page::About => &self.about.frame,
            Page::All => &self.all.frame,
        })
    }

    /// Shows settingsd's keys on every page that has them, or that it isn't answering.
    fn show_pages<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if self.answering {
            let known = &self.known;
            self.sound.show(ui, known);
            self.display.show(ui, known);
            self.keyboard.show(ui, known);
            self.apps.show(ui,known);
            self.accessibility.show(ui, known);
            self.pointer.show(ui, known);
            self.date_time.show(ui, known);
            self.all.show(ui, known);
        }
        for page in [Page::Sound, Page::Display, Page::Keyboard, Page::Pointer, Page::DateTime, Page::Accessibility, Page::Permissions, Page::All] {
            let Some(frame) = self.frame(page) else { continue };
            let (body, answering) = (frame.body, self.answering);
            let line = if !answering {
                Some(m::not_responding(ui.intl().format(&page.name())))
            } else {
                self.notice.as_ref().filter(|(at, _)| *at == page).map(|(_, name)| m::not_changed(name.as_str()))
            };
            frame.say(ui, line);
            // Disabled, not wrong, until it answers again.
            ui.set_enabled(body, answering);
        }
    }

    /// Shows what settingsd describes: `None` is a settingsd that has stopped answering, whose pages stay listed
    /// with their controls disabled.
    pub fn show_settings<B: Backend>(&mut self, ui: &mut Ui<B>, described: Option<&[Described]>) {
        match described {
            Some(described) => {
                self.known = described.to_vec();
                self.answering = true;
                self.answered = true;
            }
            None => self.answering = false,
        }
        self.show_pages(ui);
        if !self.is_listed(self.showing) || !self.chosen {
            self.showing = self.listed().first().copied().unwrap_or(Page::About);
            self.open &= self.chosen;
            self.show_page(ui);
            self.lay_out(ui);
        }
        self.show_list(ui);
    }

    /// Shows a key's new value, from a Watch event. False for a key not described yet: Describe again.
    pub fn allow_wallpaper_picker<B:Backend>(&mut self, ui:&mut Ui<B>) {self.display.allow_picker(ui);}
    pub fn show_value<B: Backend>(&mut self, ui: &mut Ui<B>, key: &str, value: &str) -> bool {
        let Some(known) = self.known.iter_mut().find(|d| d.name == key) else { return false };
        known.value = String::from(value);
        self.show_pages(ui);
        true
    }

    /// A change asked for was made: `value` is the key's value now.
    pub fn changed<B: Backend>(&mut self, ui: &mut Ui<B>, key: &str, value: &str) {
        self.notice = None;
        if !self.show_value(ui, key, value) {
            self.show_pages(ui);
        }
    }

    /// A change asked for was refused: the control goes back to `value`, settingsd's, with a line saying so.
    pub fn refused<B: Backend>(&mut self, ui: &mut Ui<B>, key: &str, value: Option<&str>) {
        let page = self.asked_from.unwrap_or_else(|| Page::of(key));
        let name = match label_of(key) {
            Some(label) if page != Page::All => ui.intl().format(&label),
            _ => String::from(key),
        };
        self.notice = Some((page, name));
        if let Some(known) = value.and_then(|_| self.known.iter_mut().find(|d| d.name == key)) {
            known.value = String::from(value.unwrap_or_default());
        }
        self.show_pages(ui);
    }

    /// Shows the permission lines settingsd keeps; `None` leaves them, as it isn't answering.
    pub fn show_grants<B: Backend>(&mut self, ui: &mut Ui<B>, lines: Option<&[String]>) {
        if let Some(lines) = lines {
            self.permissions.show(ui, lines);
            self.apps.permissions(ui, lines);
        }
    }

    pub fn show_bluetooth<B: Backend>(&mut self, ui: &mut Ui<B>, description: Option<Description>, status: Option<Status>, waiting: bool) {
        if let Some(page) = &mut self.bluetooth {
            page.show(ui, description, status, waiting);
        }
    }
    pub fn show_paired<B: Backend>(&mut self, ui: &mut Ui<B>, devices: &[Device]) {
        if let Some(page) = &mut self.bluetooth {
            page.show_paired(ui, devices);
        }
    }
    pub fn show_pairing<B: Backend>(&mut self, ui: &mut Ui<B>, pairing: Pairing) {
        if let Some(page) = &mut self.bluetooth {
            page.show_pairing(ui, pairing);
        }
    }
    pub fn show_found<B: Backend>(&mut self, ui: &mut Ui<B>, search: Option<Search>, devices: &[Device]) {
        if let Some(page) = &mut self.bluetooth {
            page.show_found(ui, search, devices);
        }
    }
    /// Whether a Bluetooth search is under way, as last shown: the program asks again every `ASK_MS` while it is.
    pub fn searching(&self) -> bool {
        self.bluetooth.as_ref().is_some_and(Bluetooth::searching)
    }

    /// Asks the Wi-Fi service where things stand and shows it.
    pub fn refresh_wifi<B: Backend>(&mut self, ui: &mut Ui<B>, wifi: &mut dyn Wifi, now: u64) {
        if let Some(page) = &mut self.wifi {
            page.refresh(ui, wifi, now);
        }
    }
    /// Whether the Wi-Fi page wants refreshing at once, or soon: a join or a scan under way.
    pub fn wifi_wants_refresh(&self) -> bool {
        self.wifi.as_ref().is_some_and(|page| page.panel.wants_refresh())
    }
    pub fn wifi_busy(&self) -> bool {
        self.wifi.as_ref().is_some_and(|page| page.panel.busy())
    }

    /// The Reset All question, while it's open, for tests.
    pub fn reset_all_question(&self) -> Option<&oscar_ui::OpenDialog> {
        self.all.asking()
    }

    /// Responds to one event from `Ui::wait`. The Wi-Fi page asks its service through `wifi`, the program's
    /// connection, if it has one; `now` is the clock's.
    pub fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, event: Event, wifi: Option<&mut dyn Wifi>, now: u64) -> Option<Request> {
        match event {
            Event::CloseRequested => {
                self.closed = true;
                return None;
            }
            Event::Resized { width, .. } => {
                self.width = width;
                self.lay_out(ui);
                return None;
            }
            Event::Changed(id) if id == self.search => {
                self.query = ui.get(self.search).map(TextArea::text).unwrap_or_default();
                self.show_list(ui);
                return None;
            }
            Event::RowChosen(id, row) if id == self.list => {
                // In a narrow window the arrow keys move along the list; Enter or a press opens the page.
                let keyed = ui.get(self.list).is_some_and(List::chosen_by_key);
                if !(self.narrow() && keyed) {
                    self.choose(ui, row);
                }
                return None;
            }
            Event::RowActivated(id, row) if id == self.list => {
                self.choose(ui, row);
                return None;
            }
            Event::Activated(id) if id == self.back => {
                self.go_back(ui);
                return None;
            }
            Event::UnhandledKey { key: Key::Escape | Key::Back, .. } => {
                if self.narrow() && self.open {
                    self.go_back(ui);
                } else if !self.query.is_empty() {
                    ui.update(self.search, |field, cx| field.set_text(cx, ""));
                    self.query.clear();
                    self.show_list(ui);
                }
                return None;
            }
            Event::UnhandledKey { key: Key::Character('f' | 'F'), mods } if mods.shortcut() => {
                if self.narrow() && self.open {
                    self.go_back(ui);
                }
                ui.focus(self.search);
                return None;
            }
            _ => {}
        }
        if let (Some(page), Some(wifi)) = (self.wifi.as_mut(), wifi) {
            page.handle(ui, wifi, event, now);
        }
        self.about.handle(ui, event);
        let asked = [
            (Page::Bluetooth, self.bluetooth.as_mut().and_then(|page| page.handle(ui, event))),
            (Page::Sound, self.sound.handle(ui, event)),
            (Page::Display, self.display.handle(ui, event)),
            (Page::Keyboard, self.keyboard.handle(ui, event)),
            (Page::Pointer, self.pointer.handle(ui, event)),
            (Page::DateTime, self.date_time.handle(ui, event)),
            (Page::Accessibility, self.accessibility.handle(ui, event)),
            (Page::Apps, self.apps.handle(ui,event)),
            (Page::Permissions, self.permissions.handle(ui, event)),
            (Page::All, self.all.handle(ui, event)),
        ]
        .into_iter()
        .find_map(|(page, asked)| Some((page, asked?)));
        let (page, asked) = asked?;
        if matches!(asked, Request::Set(..) | Request::Reset(_) | Request::ResetAll) {
            self.asked_from = Some(page);
        }
        Some(asked)
    }

    /// Opens what a row of the list stands for: a page, or a setting's control on its page.
    fn choose<B: Backend>(&mut self, ui: &mut Ui<B>, row: usize) {
        let Some(key) = ui.get(self.list).and_then(|list| list.key_of(row)).map(String::from) else { return };
        if let Some(page) = PAGES.into_iter().find(|page| page.key() == key) {
            self.open(ui, page);
        } else if let Some(&(page, control)) = key.strip_prefix('s').and_then(|n| n.parse::<usize>().ok()).and_then(|n| self.results.get(n)) {
            self.open(ui, page);
            if !ui.focus_first_within(control) {
                ui.focus(control);
            }
        }
    }
}

/// Whether a search is for the app itself: "preferences" or "system preferences", or their start.
fn finds_app(intl: &Intl, query: &str) -> bool {
    query.chars().count() >= 4
        && [m::match_preferences(), m::match_system_preferences()].iter().any(|word| intl.lowercase(&intl.format(word)).starts_with(query))
}
