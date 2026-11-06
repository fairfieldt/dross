//! The Inbox section: its list, and the page of the item open beside it.
use alloc::{collections::BTreeMap, string::{String, ToString}, vec::Vec};
use super::{MAX_INPUT, QUIET, Shared, list::Row as ListEntry, truncated};
use crate::{api::Question, m, net::{News, Request}, route::Route, text};
use oscar_text::Truncate;
use oscar_ui::{
    AnyId, Backend, Event, Id, Ui,
    widgets::{Button, Column, Frame, Label, Row, Scroll, Stack, TextArea},
};
use serde_json::{Map, Value, json};

/// One option of an inbox question.
struct Choice {
    question: String,
    label: String,
    multiple: bool,
}

pub(super) struct Inbox {
    from: Id<Label>,
    text: Id<Label>,
    body: Id<Column>,
    answer: Id<TextArea>,
    buttons: Id<Row>,
    actions: Vec<(Id<Button>, Value)>,
    complete: Option<Id<Button>>,
    choices: Vec<(Id<Button>, Choice)>,
    chosen: BTreeMap<String, (Id<Label>, Vec<String>)>,
    groups: Vec<Id<Column>>,
    open: Option<String>,
}

fn first_line(text: &str) -> &str {
    text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim()
}

impl Inbox {
    pub(super) fn build<B: Backend>(ui: &mut Ui<B>, pages: Id<Stack>) -> Self {
        let item = ui.add(pages, Column::new().gap(6));
        let from = ui.add(item, Label::plain("").truncate(Truncate::End).color(QUIET));
        let frame = ui.add(item, Frame::sunken());
        ui.set_flex(frame, 1);
        let scroll = ui.add(frame, Scroll::new());
        let body = ui.add(scroll, Column::new().padding(6).gap(8));
        let text = ui.add(body, Label::plain(""));
        let answer = ui.add(item, TextArea::lines(2, 4).label(m::answer_label()).max_bytes(MAX_INPUT));
        let buttons = ui.add(item, Row::new().gap(4));
        Self {
            from,
            text,
            body,
            answer,
            buttons,
            actions: Vec::new(),
            complete: None,
            choices: Vec::new(),
            chosen: BTreeMap::new(),
            groups: Vec::new(),
            open: None,
        }
    }

    pub(super) fn rows<B: Backend>(&self, ui: &Ui<B>, shared: &Shared) -> Vec<ListEntry> {
        let mut rows = Vec::new();
        for permission in &shared.permissions {
            let title = ui.intl().format(&m::permission(permission.tool.as_str()));
            rows.push(ListEntry::item(title, permission.summary.clone(), Route::Permission(permission.id.clone())));
        }
        for item in &shared.inbox {
            let unread = if item.seen() { "" } else { "• " };
            rows.push(ListEntry::item(format!("{unread}{}", first_line(&item.text)), item.from_name().unwrap_or_default(), Route::Inbox(Some(item.id.clone()))));
        }
        rows
    }

    pub(super) fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        let Event::Activated(id) = event else { return false };
        self.activated(ui, shared, id)
    }

    fn activated<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, id: AnyId) -> bool {
        if let Some((_, body)) = self.actions.iter().find(|(b, _)| id == *b) {
            let mut body = body.clone();
            if body["action"] == "reply" {
                let typed = ui.get(self.answer).map_or(String::new(), |a| a.text().trim().to_string());
                if typed.is_empty() {
                    return true;
                }
                body["text"] = Value::String(typed);
            }
            self.reply(shared, body);
            return true;
        }
        if self.complete.is_some_and(|b| id == b) {
            self.complete_answers(ui, shared);
            return true;
        }
        let picked = self.choices.iter().find(|(b, _)| id == *b).map(|(_, choice)| (choice.question.clone(), choice.label.clone(), choice.multiple));
        match picked {
            Some((question, label, multiple)) => {
                self.pick(ui, &question, label, multiple);
                true
            }
            None => false,
        }
    }

    pub(super) fn news<B: Backend>(&mut self, _ui: &mut Ui<B>, shared: &mut Shared, news: &News) {
        match news {
            // What it was showing is dealt with.
            News::Replied if self.open.is_some() => {
                self.open = None;
                shared.close_detail(Route::Inbox(None));
            }
            News::Lists { .. } => {
                if let Some(id) = &self.open
                    && !shared.inbox.iter().any(|i| i.id == *id)
                {
                    self.open = None;
                    shared.close_detail(Route::Inbox(None));
                }
            }
            _ => {}
        }
    }

    /// Fills the page with the item, if it's there. `list` takes the focus if the item doesn't want it.
    pub(super) fn open_item<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, id: &str, list: AnyId) {
        let Some(item) = shared.inbox.iter().find(|i| i.id == id).cloned() else { return };
        self.open = Some(item.id.clone());
        for (button, _) in self.actions.drain(..) {
            ui.remove(button);
        }
        if let Some(button) = self.complete.take() {
            ui.remove(button);
        }
        for group in self.groups.drain(..) {
            ui.remove(group);
        }
        self.choices.clear();
        self.chosen.clear();

        ui.update(self.from, |from, _| from.set_plain(item.from_name().unwrap_or_default()));
        ui.update(self.text, |body, _| body.set_plain(truncated(&text::strip_ansi(&item.text))));
        ui.update(self.answer, |answer, cx| answer.set_text(cx, ""));
        let mut wants_text = false;
        for question in &item.questions {
            wants_text |= self.add_question(ui, question);
        }
        let buttons = self.buttons;
        let action = |ui: &mut Ui<B>, this: &mut Self, message, body: Value| {
            let button = ui.add(buttons, Button::new(message));
            this.actions.push((button, body));
        };
        match item.kind.as_str() {
            "question" => {
                if !item.questions.is_empty() {
                    self.complete = Some(ui.add(buttons, Button::new(m::complete())));
                }
                action(ui, self, m::skip(), json!({"action": "skip"}));
            }
            "approval" => {
                action(ui, self, m::approve(), json!({"action": "approve"}));
                action(ui, self, m::deny(), json!({"action": "deny"}));
            }
            _ if item.needs.is_some() => {
                wants_text = true;
                action(ui, self, m::reply(), json!({"action": "reply"}));
                action(ui, self, m::complete(), json!({"action": "dismiss"}));
            }
            _ => action(ui, self, m::mark_read(), json!({"action": "dismiss"})),
        }
        ui.set_enabled(self.answer, wants_text);
        if wants_text {
            ui.focus(self.answer);
        } else {
            ui.focus(list);
        }
        if !item.seen() {
            shared.ask(Request::Seen { id: item.id.clone(), revision: item.revision });
        }
    }

    /// Whether the question can be answered in the text box.
    fn add_question<B: Backend>(&mut self, ui: &mut Ui<B>, question: &Question) -> bool {
        let group = ui.add(self.body, Column::new().gap(4));
        self.groups.push(group);
        ui.add(group, Label::plain(question.text.clone()));
        let row = ui.add(group, Column::new().gap(2));
        for option in &question.options {
            let button = ui.add(row, Button::plain(option.label.clone()));
            self.choices.push((button, Choice { question: question.id.clone(), label: option.label.clone(), multiple: question.multi }));
        }
        let chosen = ui.add(group, Label::plain("").color(QUIET));
        self.chosen.insert(question.id.clone(), (chosen, Vec::new()));
        !question.secret && (question.other || question.options.is_empty())
    }

    fn pick<B: Backend>(&mut self, ui: &mut Ui<B>, question: &str, label: String, multiple: bool) {
        let Some((chosen, picked)) = self.chosen.get_mut(question) else { return };
        if multiple {
            match picked.iter().position(|p| *p == label) {
                Some(at) => {
                    picked.remove(at);
                }
                None => picked.push(label),
            }
        } else {
            *picked = vec![label];
        }
        let shown = picked.join(", ");
        let chosen = *chosen;
        ui.update(chosen, |chosen, _| chosen.set_plain(shown));
    }

    /// Sends what's chosen. The text box answers the one question that has nothing chosen.
    fn complete_answers<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let Some(id) = &self.open else { return };
        let Some(item) = shared.inbox.iter().find(|i| i.id == *id) else { return };
        let typed = ui.get(self.answer).map_or(String::new(), |a| a.text().trim().to_string());
        let mut answers = Map::new();
        for question in &item.questions {
            let mut picked = self.chosen.get(&question.id).map_or(Vec::new(), |(_, p)| p.clone());
            if picked.is_empty() && !typed.is_empty() && !question.secret && (question.other || question.options.is_empty()) {
                picked.push(typed.clone());
            }
            if picked.is_empty() {
                return;
            }
            answers.insert(question.id.clone(), json!(picked));
        }
        self.reply(shared, json!({"action": "answer", "answers": answers}));
    }

    fn reply(&mut self, shared: &mut Shared, body: Value) {
        let Some(id) = self.open.clone() else { return };
        shared.ask(Request::Reply { id, body });
    }
}
