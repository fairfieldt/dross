//! The Inbox section: its list, and the page of the item open beside it.
use alloc::{string::{String, ToString}, vec::Vec};
use super::{MAX_INPUT, QUIET, Shared, list::Row as ListEntry, questions::QuestionForm, truncated};
use crate::{
    api::InboxItem,
    endpoints::Api,
    m, markdown,
    net::{News, Request},
    route::Route,
    rules, text,
};
use oscar_text::Truncate;
use oscar_ui::{
    AnyId, Backend, Event, Id, Ui,
    widgets::{Activated, Button, Column, Document, Frame, Label, Row, Scroll, Section, Stack, TextArea},
};
use serde_json::{Value, json};

/// What a button on an item's page does.
enum Action {
    /// Sends this.
    Send(Value),
    /// Replies with what's in the box.
    Reply,
    /// Sends the answers to its questions.
    Answer,
    /// Marks a notification read, which is all it asks.
    Read,
}

pub(super) struct Inbox {
    from: Id<Label>,
    words: Id<Document>,
    body: Id<Column>,
    form: QuestionForm,
    /// Where a reply box goes: a need has one, and others have nothing here.
    reply_box: Id<Column>,
    reply: Option<Id<TextArea>>,
    buttons: Id<Row>,
    actions: Vec<(Id<Button>, Action)>,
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
        let words = ui.add(body, Document::new());
        let reply_box = ui.add(item, Column::new());
        let buttons = ui.add(item, Row::new().gap(4));
        Self { from, words, body, form: QuestionForm::default(), reply_box, reply: None, buttons, actions: Vec::new(), open: None }
    }

    pub(super) fn rows<B: Backend>(&self, ui: &Ui<B>, shared: &Shared) -> Vec<ListEntry> {
        let mut rows = Vec::new();
        for permission in &shared.permissions {
            let title = ui.intl().format(&m::permission(permission.tool.as_str()));
            rows.push(ListEntry::item(title, permission.summary.clone(), Route::Permission(permission.id.clone())));
        }
        for item in &shared.inbox {
            let unread = if rules::shows_unread_dot(item) { "• " } else { "" };
            rows.push(ListEntry::item(format!("{unread}{}", first_line(&item.text)), item.from_name().unwrap_or_default(), Route::Inbox(Some(item.id.clone()))));
        }
        rows
    }

    pub(super) fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        if self.form.handle(ui, shared, event) {
            return true;
        }
        let Event::Activated(id) = event else { return false };
        self.activated(ui, shared, id)
    }

    fn activated<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, id: AnyId) -> bool {
        if id == self.words {
            if let Some(Activated::Link(url)) = ui.update(self.words, |document, _| document.take_activated()).flatten() {
                shared.follow(ui, self.words, &url);
            }
            return true;
        }
        let Some(at) = self.actions.iter().position(|(button, _)| id == *button) else { return false };
        match &self.actions[at].1 {
            Action::Send(body) => {
                let body = body.clone();
                self.send(shared, body);
            }
            Action::Reply => {
                // Reply says something, so it waits for words.
                let typed = self.reply.and_then(|reply| ui.get(reply)).map_or(String::new(), |reply| reply.text().trim().to_string());
                if !typed.is_empty() {
                    self.send(shared, json!({"action": "reply", "text": typed}));
                }
            }
            Action::Answer => self.send_answers(ui, shared),
            Action::Read => {
                if let Some(item) = self.open_item(shared) {
                    let request = Request::Seen { id: item.id.clone(), revision: item.revision };
                    shared.ask(request);
                }
            }
        }
        true
    }

    fn open_item<'a>(&self, shared: &'a Shared) -> Option<&'a InboxItem> {
        let id = self.open.as_ref()?;
        shared.inbox.iter().find(|item| item.id == *id)
    }

    pub(super) fn news<B: Backend>(&mut self, _ui: &mut Ui<B>, shared: &mut Shared, news: &News) {
        match news {
            // What it was showing is dealt with.
            News::Replied if self.open.is_some() => {
                self.open = None;
                shared.close_detail(Route::Inbox(None));
            }
            News::Lists { .. } if self.open.is_some() && self.open_item(shared).is_none() => {
                self.open = None;
                shared.close_detail(Route::Inbox(None));
            }
            _ => {}
        }
    }

    /// Fills the page with the item, if it's there. `list` takes the focus if the item doesn't want it.
    pub(super) fn show_item<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, id: &str, list: AnyId) {
        let Some(item) = shared.inbox.iter().find(|i| i.id == id).cloned() else { return };
        self.open = Some(item.id.clone());
        for (button, _) in self.actions.drain(..) {
            ui.remove(button);
        }
        if let Some(reply) = self.reply.take() {
            ui.remove(reply);
        }
        self.form.clear(ui);

        ui.update(self.from, |from, _| from.set_plain(item.from_name().unwrap_or_default()));
        // An open question shows its questions only: the item's text repeats them.
        let body = if item.kind == "question" && !item.questions.is_empty() {
            Vec::new()
        } else {
            vec![Section { key: String::from("body"), blocks: markdown::blocks(&truncated(&text::strip_ansi(&item.text))) }]
        };
        ui.update(self.words, |document, _| document.set_sections(body));
        self.form.add(ui, self.body, &item.questions);
        match item.kind.as_str() {
            "question" => {
                if !item.questions.is_empty() {
                    self.action(ui, m::answer(), Action::Answer);
                }
                self.action(ui, m::skip(), Action::Send(json!({"action": "skip"})));
            }
            "approval" => {
                self.action(ui, m::allow(), Action::Send(json!({"action": "approve"})));
                self.action(ui, m::deny(), Action::Send(json!({"action": "deny"})));
            }
            _ if item.state == "notified" && !item.seen() => self.action(ui, m::mark_read(), Action::Read),
            _ if item.needs.is_some() => {
                let reply = ui.add(self.reply_box, TextArea::lines(2, 4).label(m::answer_label()).max_bytes(MAX_INPUT));
                self.reply = Some(reply);
                self.action(ui, m::reply(), Action::Reply);
                self.action(ui, m::complete(), Action::Send(json!({"action": "dismiss"})));
            }
            _ => self.action(ui, m::complete(), Action::Send(json!({"action": "dismiss"}))),
        }
        match self.reply.or(self.form.first_field(&item.questions)) {
            Some(field) => ui.focus(field),
            None => ui.focus(list),
        }
        // A notification is read when the user says so. Otherwise being on screen is enough.
        if !item.seen() && item.state == "open" {
            shared.ask(Request::Api(Api::MarkSeen(vec![item.id.clone()])));
        }
    }

    fn action<B: Backend>(&mut self, ui: &mut Ui<B>, message: oscar_ui::Msg, action: Action) {
        let button = ui.add(self.buttons, Button::new(message));
        self.actions.push((button, action));
    }

    /// Sends the answers. Nothing happens until every question has one.
    fn send_answers<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let Some(item) = self.open_item(shared) else { return };
        let Some(answers) = self.form.answers(ui, &item.questions) else { return };
        self.send(shared, json!({"action": "answer", "answers": answers}));
    }

    fn send(&mut self, shared: &mut Shared, body: Value) {
        let Some(id) = self.open.clone() else { return };
        shared.ask(Request::Reply { id, body });
    }
}
