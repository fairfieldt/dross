//! Permissions: what programs started from a shell have been allowed always, each with Remove. settingsd keeps
//! the lines, `shell microphone allow`; apps' own reach comes from the catalog and isn't listed.
use super::Frame;
use crate::{ROW, ROW_BUTTON, Request, m};
use alloc::{string::String, vec::Vec};
use oscar_intl::Msg;
use oscar_ui::{
    AnyId, Backend, Event, Id, Ui,
    widgets::{Button, Column, Label, Row, Stack},
};

/// What a reach word is called.
fn reach_name(reach: &str) -> Option<Msg> {
    match reach {
        "microphone" => Some(m::microphone()),
        "bluetooth" => Some(m::bluetooth()),
        "settings" => Some(m::title()),
        "wifi" => Some(m::page_wifi()),
        _ => None,
    }
}

pub struct Permissions {
    pub frame: Frame,
    heading: Id<Label>,
    list: Id<Column>,
    empty: Id<Label>,
    rows: Vec<AnyId>,
    buttons: Vec<(Id<Button>, String)>,
}

impl Permissions {
    pub fn build<B: Backend>(ui: &mut Ui<B>, stack: Id<Stack>) -> Self {
        let frame = Frame::scrolling(ui, stack, m::page_permissions());
        let heading = ui.add(frame.body, Label::new(m::shell_can_use()));
        let list = ui.add(frame.body, Column::new());
        let empty = ui.add(frame.body, Label::new(m::nothing_allowed()));
        let mut page = Self { frame, heading, list, empty, rows: Vec::new(), buttons: Vec::new() };
        page.show(ui, &[]);
        page
    }
    /// Shows the permission lines settingsd keeps.
    pub fn show<B: Backend>(&mut self, ui: &mut Ui<B>, lines: &[String]) {
        for row in self.rows.drain(..) {
            ui.remove(row);
        }
        self.buttons.clear();
        for line in lines {
            let words: Vec<&str> = line.split_whitespace().collect();
            let [scope, reach, grant] = words[..] else { continue };
            if scope != "shell" || grant != "allow" {
                continue;
            }
            let row = ui.add(self.list, Row::new().gap(8).rule_top());
            ui.set_min_size(row, 0, ROW);
            let name = match reach_name(reach) {
                Some(name) => ui.add(row, Label::new(name)),
                None => ui.add(row, Label::plain(reach)),
            };
            ui.set_flex(name, 1);
            let remove = ui.add(row, Button::new(m::remove()));
            ui.set_min_size(remove, ROW_BUTTON, ROW);
            self.buttons.push((remove, line.clone()));
            self.rows.push(row.into());
        }
        let any = !self.buttons.is_empty();
        ui.set_visible(self.heading, any);
        ui.set_visible(self.empty, !any);
    }
    pub fn handle<B: Backend>(&mut self, _ui: &mut Ui<B>, event: Event) -> Option<Request> {
        let Event::Activated(id) = event else { return None };
        let (_, line) = self.buttons.iter().find(|(button, _)| id == *button)?;
        Some(Request::Revoke(line.clone()))
    }
}
