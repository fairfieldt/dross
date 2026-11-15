//! All Settings: every key settingsd describes on this machine, its value, and an editor for the one selected.
//! The same keys and checks as the pages; settingsd refuses what the pages' owners would.
use super::{Frame, set};
use crate::{ROW, ROW_BUTTON, Request, m};
use alloc::{string::String, vec::Vec};
use oscar_settingsd::{keys::Kind, wire::Described};
use oscar_ui::{
    AnyId, Answer, Alert, Backend, Event, Id, OpenDialog, Ui,
    widgets::{Button, Checkbox, Column, Label, List, ListRow, Mark, NumberField, Row, Scroll, Select, Stack, TextArea},
};

/// The control editing the selected key.
#[derive(Clone, Copy)]
enum Control {
    Number(Id<NumberField>, u32, u32),
    Flag(Id<Checkbox>),
    Choice(Id<Select>, &'static [&'static str]),
    Text(Id<TextArea>),
}
impl Control {
    fn id(self) -> AnyId {
        match self {
            Control::Number(id, ..) => id.into(),
            Control::Flag(id) => id.into(),
            Control::Choice(id, _) => id.into(),
            Control::Text(id) => id.into(),
        }
    }
}

pub struct AllSettings {
    pub frame: Frame,
    reset_all: Id<Button>,
    list: Id<List>,
    editor: Id<Column>,
    name: Id<Label>,
    slot: Id<Column>,
    default: Id<Label>,
    reset: Id<Button>,
    keys: Vec<Described>,
    /// The key being edited and its control.
    editing: Option<(String, Kind, Control)>,
    asking: Option<OpenDialog>,
}

impl AllSettings {
    pub fn build<B: Backend>(ui: &mut Ui<B>, stack: Id<Stack>) -> Self {
        let frame = Frame::filling(ui, stack, m::page_all());
        let reset_all = ui.add(frame.heading, Button::new(m::reset_all()));
        ui.set_min_size(reset_all, ROW_BUTTON, ROW);
        let view = ui.add(frame.body, Scroll::new().background(ui.theme().paper));
        ui.set_flex(view, 1);
        let list = ui.add(view, List::new().label(m::page_all()).row_least(ROW));
        let editor = ui.add(frame.body, Column::new().gap(4).rule_top());
        let name = ui.add(editor, Label::plain(""));
        let row = ui.add(editor, Row::new().gap(8));
        let slot = ui.add(row, Column::new());
        ui.set_flex(slot, 1);
        let default = ui.add(row, Label::plain(""));
        let reset = ui.add(row, Button::new(m::reset()));
        ui.set_min_size(reset, ROW_BUTTON, ROW);
        ui.set_visible(editor, false);
        Self { frame, reset_all, list, editor, name, slot, default, reset, keys: Vec::new(), editing: None, asking: None }
    }

    pub fn show<B: Backend>(&mut self, ui: &mut Ui<B>, values: &[Described]) {
        self.keys = values.to_vec();
        let accent = ui.theme().accent;
        let rows: Vec<ListRow> = values
            .iter()
            .map(|key| {
                let mark = if key.changed() { Mark::Dot(accent) } else { Mark::NoDot };
                ListRow::item(key.name.as_str(), key.name.as_str()).trailing(key.value.as_str()).mark(mark)
            })
            .collect();
        ui.update(self.list, |list, cx| list.set_rows(cx, rows));
        self.show_editor(ui);
    }

    fn selected(&self) -> Option<&Described> {
        let (name, ..) = self.editing.as_ref()?;
        self.keys.iter().find(|key| key.name == *name)
    }

    /// Shows the editor for the selected key, making its control if the key changed.
    fn show_editor<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let chosen = ui.get(self.list).and_then(|list| list.selected_key()).map(String::from);
        let Some(key) = chosen.and_then(|name| self.keys.iter().find(|key| key.name == name).cloned()) else {
            ui.set_visible(self.editor, false);
            return;
        };
        ui.set_visible(self.editor, true);
        let same = self.editing.as_ref().is_some_and(|(name, kind, _)| *name == key.name && *kind == key.kind);
        if !same {
            if let Some((_, _, control)) = self.editing.take() {
                ui.remove(control.id());
            }
            let label = m::key_name(key.name.as_str());
            let control = match key.kind {
                Kind::Range(least, most) => {
                    let field = NumberField::new(label).range(least as i64, most as i64);
                    Control::Number(ui.add(self.slot, field), least, most)
                }
                Kind::Flag => Control::Flag(ui.add(self.slot, Checkbox::new(key.name.as_str()))),
                Kind::Choice(words) => {
                    let options = words.iter().map(|w| String::from(*w)).collect();
                    Control::Choice(ui.add(self.slot, Select::new(label, options)), words)
                }
                Kind::Zone | Kind::Layouts | Kind::Seconds(..) => {
                    Control::Text(ui.add(self.slot, TextArea::field().label(label).submit_on_enter()))
                }
            };
            ui.set_min_size(control.id(), 0, ROW);
            self.editing = Some((key.name.clone(), key.kind, control));
        }
        ui.update(self.name, |label, _| label.set_plain(key.name.as_str()));
        let default = if key.default.is_empty() { None } else { Some(m::default_value(key.default.as_str())) };
        ui.set_visible(self.default, default.is_some());
        if let Some(default) = default {
            ui.update(self.default, |label, _| label.set_message(default));
        }
        ui.set_enabled(self.reset, key.changed());
        let Some((_, _, control)) = self.editing else { return };
        // What's being typed is left alone.
        if ui.focus_within(control.id()) && matches!(control, Control::Number(..) | Control::Text(_)) {
            return;
        }
        let value = key.value.as_str();
        match control {
            Control::Number(id, ..) => {
                if let Ok(n) = value.parse::<i64>() {
                    ui.update(id, |field, cx| {
                        if field.value() != Some(n) {
                            field.set_value(cx, n);
                        }
                    });
                }
            }
            Control::Flag(id) => {
                ui.update(id, |check, _| check.set_checked(value == "1"));
            }
            Control::Choice(id, words) => {
                let at = words.iter().position(|w| *w == value);
                ui.update(id, |select, _| select.set_chosen(at));
            }
            Control::Text(id) => {
                ui.update(id, |field, cx| {
                    if field.text() != value {
                        field.set_text(cx, value);
                    }
                });
            }
        }
    }

    pub fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, event: Event) -> Option<Request> {
        if let Some(asking) = &self.asking
            && let Some(answer) = asking.handle(&event)
        {
            self.asking = None;
            return (answer == Answer::Confirm).then_some(Request::ResetAll);
        }
        match event {
            Event::RowChosen(id, _) if id == self.list => {
                self.show_editor(ui);
                None
            }
            Event::Activated(id) if id == self.reset_all => {
                // Reset is destructive, so Enter cancels.
                let alert = Alert::new(m::reset_all_title(), m::reset_all_detail()).destructive(m::reset());
                self.asking = alert.open(ui).ok();
                None
            }
            Event::Activated(id) if id == self.reset => self.selected().map(|key| Request::Reset(key.name.clone())),
            _ => {
                let (name, _, control) = self.editing.clone()?;
                let value = match (control, event) {
                    (Control::Number(field, least, most), Event::Changed(id)) if id == field => {
                        // Only a whole value in range: typing 350 passes through 3 and 35 on the way.
                        // The field holds what's typed to its range, so what's typed is compared with it.
                        let field = ui.get(field)?;
                        let n = field.value()?;
                        let typed = field.text();
                        let digits: String = typed.chars().filter(char::is_ascii_digit).collect();
                        let whole = digits.parse::<i64>().ok() == Some(n) || ui.intl().number(n) == typed;
                        (whole && (least as i64..=most as i64).contains(&n)).then(|| alloc::format!("{n}"))?
                    }
                    (Control::Flag(check), Event::Changed(id)) if id == check => {
                        String::from(if ui.get(check)?.is_checked() { "1" } else { "0" })
                    }
                    (Control::Choice(select, words), Event::RowChosen(id, at)) if id == select => String::from(*words.get(at)?),
                    (Control::Text(field), Event::Submitted(id)) if id == field => ui.get(field)?.text(),
                    _ => return None,
                };
                Some(set(&name, value))
            }
        }
    }

    /// The Reset All question, while it's open.
    pub fn asking(&self) -> Option<&OpenDialog> {
        self.asking.as_ref()
    }
}
