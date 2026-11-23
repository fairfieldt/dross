//! The programs available in this session, their catalog access and the default
//! handlers that are actually installed.
use super::{Frame, field, form, set, show_row, value};
use crate::{Request, m};
use alloc::{string::String, vec::Vec};
use oscar_intl::Msg;
use oscar_settingsd::{
    documents,
    keys::{Key, Kind},
    wire::Described,
};
use oscar_ui::{
    AnyId, Backend, Event, Id, Ui,
    widgets::{Checkbox, Column, Grid, Label, Select, Stack},
};

pub struct Entry {
    program: String,
    name: String,
    access: Vec<String>,
}
impl Entry {
    pub fn parse(row: &str) -> Option<Self> {
        let mut words = row.split('\t');
        let program = words.next()?;
        let name = words.next()?;
        if name.is_empty() || program.is_empty() {
            return None;
        }
        Some(Self {
            program: program.into(),
            name: name.into(),
            access: words.map(String::from).collect(),
        })
    }
}
pub fn label(key: &str) -> Option<Msg> {
    Some(match key {
        "open-text" => m::plain_text(),
        "open-markdown" => m::markdown(),
        "open-images" => m::pictures(),
        "open-audio" => m::audio_files(),
        "open-video" => m::video_files(),
        _ => return None,
    })
}
fn access_name(access: &str) -> Option<Msg> {
    Some(match access {
        "network" => m::network_access(),
        "source" => m::source_files(),
        "files" => m::personal_files(),
        "picker" => m::selected_files(),
        "microphone" => m::microphone(),
        "camera" => m::camera_access(),
        "location" => m::location_access(),
        "bluetooth" => m::bluetooth(),
        "wifi" => m::page_wifi(),
        "settings" => m::title(),
        "gpu" => m::graphics_access(),
        "resources" => m::shared_resources(),
        "audio" => m::audio_playback(),
        "linux" => m::run_programs(),
        folder if folder.starts_with("folder:") => m::folder_access(&folder[7..]),
        _ => return None,
    })
}
struct DefaultApp {
    key: &'static Key,
    control: (Id<Label>, Id<Select>),
    options: Vec<&'static str>,
}
pub struct Apps {
    pub frame: Frame,
    pub grid: Id<Grid>,
    defaults: Vec<DefaultApp>,
    apps: Vec<Entry>,
    program: Id<Select>,
    details: Id<Column>,
    rows: Vec<AnyId>,
    pub(crate) managed: bool,
    selected: usize,
    restrictions: Option<Vec<String>>,
    switches: Vec<(Id<Checkbox>, String)>,
}
impl Apps {
    pub fn build<B: Backend>(ui: &mut Ui<B>, stack: Id<Stack>) -> Self {
        let frame = Frame::scrolling(ui, stack, m::page_apps());
        let grid = form(ui, frame.body);
        let mut defaults = Vec::new();
        for key in &documents::KEYS {
            let name = label(key.name).unwrap();
            let control = field(ui, grid, name.clone(), Select::new(name, Vec::new()));
            show_row(ui, control, false);
            defaults.push(DefaultApp {
                key,
                control,
                options: Vec::new(),
            });
        }
        ui.add(frame.body, Label::new(m::app_permissions()));
        let program = ui.add(frame.body, Select::new(m::page_apps(), Vec::new()));
        let details = ui.add(frame.body, Column::new().gap(4));
        Self {
            frame,
            grid,
            defaults,
            apps: Vec::new(),
            program,
            details,
            rows: Vec::new(),
            managed: false,
            selected: 0,
            restrictions: None,
            switches: Vec::new(),
        }
    }
    pub fn present(&self) -> bool {
        !self.apps.is_empty()
    }
    pub fn catalog<B: Backend>(&mut self, ui: &mut Ui<B>, mut apps: Vec<Entry>) {
        apps.sort_by(|a, b| ui.intl().compare(&a.name, &b.name));
        ui.update(self.program, |select, _| {
            select.set_options(apps.iter().map(|app| app.name.clone()).collect())
        });
        for default in &mut self.defaults {
            let Kind::Choice(choices) = default.key.kind else {
                continue;
            };
            let mut names = Vec::new();
            default.options.clear();
            for &choice in choices {
                let name = if choice == "automatic" {
                    ui.intl().format(&m::automatic())
                } else if let Some(app) = apps.iter().find(|a| a.program == choice) {
                    app.name.clone()
                } else {
                    continue;
                };
                default.options.push(choice);
                names.push(name);
            }
            ui.update(default.control.1, |s, _| s.set_options(names));
        }
        ui.update(self.program, |select, _| select.set_chosen((!apps.is_empty()).then_some(0)));
        self.apps = apps;
        self.details(ui, 0);
    }
    pub fn permissions<B: Backend>(&mut self, ui: &mut Ui<B>, lines: &[String]) {
        self.restrictions = Some(lines.iter().filter(|s| s.starts_with("app ")).cloned().collect());
        self.details(ui, self.selected);
    }
    fn details<B: Backend>(&mut self, ui: &mut Ui<B>, index: usize) {
        self.switches.clear();
        self.selected = index;
        for id in self.rows.drain(..) {
            ui.remove(id);
        }
        let Some(app) = self.apps.get(index) else {
            return;
        };
        for resource in &app.access {
            let Some(name) = access_name(resource) else { continue };
            if self.managed && let Some(line) = oscar_settingsd::store::deny_line(&app.program, resource) {
                let on = self.restrictions.as_ref().is_some_and(|lines| !lines.contains(&line));
                let check = ui.add(self.details, Checkbox::new(name).checked(on));
                ui.set_enabled(check, self.restrictions.is_some());
                self.switches.push((check, line));
                self.rows.push(check.into());
            } else {
                self.rows.push(ui.add(self.details, Label::new(name)).into());
            }
        }
        if !self.switches.is_empty() {
            self.rows.push(ui.add(self.details, Label::new(m::permission_reopen())).into());
        }
        if self.rows.is_empty() {
            self.rows
                .push(ui.add(self.details, Label::new(m::no_permissions())).into());
        }
    }
    pub fn show<B: Backend>(&mut self, ui: &mut Ui<B>, known: &[Described]) {
        for row in &self.defaults {
            let current = value(known, row.key.name);
            show_row(ui, row.control, current.is_some() && row.options.len() > 1);
            let index = current
                .and_then(|v| row.options.iter().position(|p| *p == v))
                .unwrap_or(0);
            ui.update(row.control.1, |s, _| s.set_chosen(Some(index)));
        }
    }
    pub fn targets(&self) -> Vec<(Msg, AnyId)> {
        self.defaults
            .iter()
            .filter(|d| d.options.len() > 1)
            .filter_map(|d| Some((label(d.key.name)?, d.control.1.into())))
            .collect()
    }
    pub fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, event: Event) -> Option<Request> {
        if let Event::Changed(id) = event
            && let Some((check, line)) = self.switches.iter().find(|(check, _)| id == *check) {
            let allow = ui.get(*check)?.is_checked();
            // Restore the confirmed state until settingsd has persisted the change.
            ui.update(*check, |c, _| c.set_checked(!allow));
            return Some(Request::SetAppAccess { deny_line: line.clone(), allow });
        }
        if let Event::RowChosen(id, choice) = event {
            if id == self.program {
                self.details(ui, choice);
                return None;
            }
            let row = self.defaults.iter().find(|d| id == d.control.1)?;
            return Some(set(row.key.name, *row.options.get(choice)?));
        }
        None
    }
}
