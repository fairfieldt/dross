//! A task's page: its heading, its conversation, what it's waiting on, and the message box.
use alloc::{string::{String, ToString}, vec::Vec};
use super::{MAX_INPUT, QUIET, Shared, questions::QuestionForm, transcript_view::TranscriptView, truncated};
use crate::api::{Permission, Session};
use crate::endpoints::{Answer, Answers, Api};
use crate::net::{News, Request};
use crate::pending;
use crate::route::Route;
use crate::rules::{self, composer, machine_color};
use crate::{m, words};
use oscar_text::{Truncate, clean};
use oscar_ui::{
    Alert, Answer as Said, AnyId, Backend, Event, Id, OpenDialog, Ui,
    widgets::{Align, Button, Column, Label, MenuButton, MenuEntry, MenuItem, Row, Stack, TextArea},
};
use serde_json::Value;

/// After a send, Stop waits this long, so that a double press can't stop what was just sent.
const STOP_GUARD: u64 = 600_000_000;

// What the task's menu says. Only this menu's window has these.
const COMMAND_FIND: u32 = 0x5740_0001;
const COMMAND_COPY_LINK: u32 = 0x5740_0002;
const COMMAND_COPY_CONVERSATION: u32 = 0x5740_0003;
const COMMAND_ARCHIVE: u32 = 0x5740_0004;
/// How many things the line under the heading can say.
const META_LABELS: usize = 9;

/// One button on the permission strip.
struct Allow {
    id: String,
    /// What's sent as the decision.
    kind: String,
}

/// A message on its way. It's kept after a failure, so that sending the same words again is the same message: the
/// server treats the two as one.
struct Sending {
    session: String,
    text: String,
    client_id: String,
    failed: bool,
}

pub(super) struct TaskPage {
    page: Id<Column>,
    heading: Id<Label>,
    menu: Id<MenuButton>,
    meta: [Id<Label>; META_LABELS],
    /// Leads to who started the task.
    origin: Id<Button>,
    pub(super) view: TranscriptView,
    asks: Id<Column>,
    input: Id<TextArea>,
    send: Id<Button>,
    stop: Id<Button>,
    /// The permissions on the strip, in order, with the questions each asks.
    ask_ids: Vec<String>,
    ask_forms: Vec<QuestionForm>,
    ask_choices: Vec<(Id<Button>, Allow)>,
    ask_rows: Vec<Id<Column>>,
    resume_note: Option<Id<Label>>,
    sending: Vec<Sending>,
    /// Until when Stop waits, after a send.
    stop_guard: Option<u64>,
    /// The Stop that was sent, by its client id, to know when it's done with.
    stopping: Option<String>,
    /// Asking whether to delete a VM along with its task.
    archiving: Option<OpenDialog>,
    /// It's showing Webb's chat, whose heading is its name.
    webb_chat: bool,
}

/// Shows one or the other, in the same place.
fn swap<B: Backend, A: Into<AnyId>, C: Into<AnyId>>(ui: &mut Ui<B>, show: A, hide: C) {
    ui.set_visible(hide, false);
    ui.set_visible(show, true);
}

/// A count as few characters as it can be.
fn tokens(count: i64) -> String {
    if count < 1000 {
        return count.to_string();
    }
    if count < 1_000_000 {
        return if count < 10_000 { format!("{}.{}k", count / 1000, count % 1000 / 100) } else { format!("{}k", (count + 500) / 1000) };
    }
    format!("{}.{}M", count / 1_000_000, count % 1_000_000 / 100_000)
}

/// A folder, with a home at its start said short.
fn short_path(path: &str) -> String {
    for prefix in ["/Users/", "/home/"] {
        if let Some(rest) = path.strip_prefix(prefix) {
            return match rest.split_once('/') {
                Some((_, under)) => format!("~/{under}"),
                None => String::from("~"),
            };
        }
    }
    path.to_string()
}

/// What's known of a task, in order, each with its color and what to say of it when the pointer rests on it. A permission
/// that only asks questions isn't an approval.
fn meta_of<B: Backend>(ui: &Ui<B>, session: &Session, asking: bool) -> [(String, Option<u32>, String); META_LABELS] {
    let intl = ui.intl();
    let status = rules::task_status(session);
    let status_words = if asking && session.state == "awaitingApproval" {
        intl.format(&m::needs_an_answer())
    } else {
        words::status(status).map_or(String::new(), |said| intl.format(&said))
    };
    let harness = match session.harness.as_deref() {
        Some("claude") => "Claude",
        Some("codex") => "Codex",
        Some("pi") => "Pi",
        Some(other) => other,
        None => "",
    };
    let usage = &session.usage;
    let count = |key: &str| usage.get(key).and_then(Value::as_i64);
    let used = if count("outputTokens").is_some() {
        let cached = count("cachedInputTokens");
        let input = count("inputTokens").unwrap_or(0) + cached.unwrap_or(0) + count("cacheWriteTokens").unwrap_or(0);
        let output = tokens(count("outputTokens").unwrap_or(0));
        let said = match cached.filter(|_| input > 0) {
            Some(cached) => m::tokens_cached(tokens(input).as_str(), output.as_str(), (100 * cached + input / 2) / input),
            None => m::tokens_used(tokens(input).as_str(), output.as_str()),
        };
        intl.format(&said)
    } else {
        String::new()
    };
    let cost = usage.get("costUsd").and_then(Value::as_f64).map_or(String::new(), |cost| format!("${cost:.2}"));
    let plain = |text: &str| (clean::block(text).into_owned(), None, String::new());
    [
        (status_words, Some(rules::status_color(session, status)), String::new()),
        (clean::block(&session.machine).into_owned(), Some(machine_color(session.machine_color.as_deref())), String::new()),
        plain(harness),
        // A folder says more than a project's name, whose last part it usually is.
        if session.cwd.is_empty() { plain(&session.project) } else { (clean::block(&short_path(&session.cwd)).into_owned(), None, session.cwd.clone()) },
        plain(session.git_branch.as_deref().unwrap_or("")),
        plain(session.model.as_deref().unwrap_or("")),
        plain(&used),
        plain(&cost),
        plain(&context_metric(session, intl)),
    ]
}

/// How much of the model's context the last prompt took, if the task has said of this model.
fn context_metric(session: &Session, intl: &oscar_intl::Intl) -> String {
    let reading = |key: &str| {
        let reading = session.ext.get(key)?;
        (reading.get("model")?.as_str()? == session.model.as_deref()?).then(|| reading.get("tokens")?.as_i64())?.filter(|t| *t > 0)
    };
    let (used, limit) = (reading("promptContext"), reading("modelContext"));
    match (used, limit) {
        (Some(used), Some(limit)) => intl.format(&m::context_percent(tokens(used).as_str(), tokens(limit).as_str(), (100 * used + limit / 2) / limit)),
        (Some(used), None) => intl.format(&m::context_used(tokens(used).as_str(), "—")),
        _ => String::new(),
    }
}

impl TaskPage {
    pub(super) fn build<B: Backend>(ui: &mut Ui<B>, pages: Id<Stack>) -> Self {
        let task = ui.add(pages, Column::new().gap(6));
        let head = ui.add(task, Row::new().gap(4).align(Align::Center));
        let heading = ui.add(head, Label::plain("").truncate(Truncate::End));
        ui.set_flex(heading, 1);
        let entries = vec![
            MenuEntry::Item(MenuItem::new(m::find(), COMMAND_FIND)),
            MenuEntry::Item(MenuItem::new(m::copy_conversation(), COMMAND_COPY_CONVERSATION)),
            MenuEntry::Item(MenuItem::new(m::copy_link(), COMMAND_COPY_LINK)),
            MenuEntry::Item(MenuItem::new(m::archive(), COMMAND_ARCHIVE)),
        ];
        let menu = ui.add(head, MenuButton::new(m::task_menu(), entries));
        let line = ui.add(task, Row::new().wrap().gap(8));
        let meta = core::array::from_fn(|_| {
            let label = ui.add(line, Label::plain("").color(QUIET));
            ui.set_visible(label, false);
            label
        });
        let origin = ui.add(line, Button::plain("").link());
        ui.set_visible(origin, false);
        let view = TranscriptView::build(ui, task);
        let asks = ui.add(task, Column::new().gap(4));
        let compose = ui.add(task, Row::new().gap(4).align(Align::Stretch));
        let input = ui.add(compose, TextArea::lines(2, 6).label(m::message()).submit_on_enter().max_bytes(MAX_INPUT));
        ui.set_flex(input, 1);
        let send = ui.add(compose, Button::new(m::send()));
        let stop = ui.add(compose, Button::new(m::stop()));
        ui.set_visible(stop, false);
        Self {
            page: task,
            heading,
            menu,
            meta,
            origin,
            view,
            asks,
            input,
            send,
            stop,
            ask_ids: Vec::new(),
            ask_forms: Vec::new(),
            ask_choices: Vec::new(),
            ask_rows: Vec::new(),
            resume_note: None,
            sending: Vec::new(),
            stop_guard: None,
            stopping: None,
            archiving: None,
            webb_chat: false,
        }
    }

    /// The task open here, shown or not.
    pub(super) fn open_id(&self) -> Option<&str> {
        self.view.open_id()
    }

    /// Whether the keyboard is in the conversation, which Super-F then finds in.
    pub(super) fn has_keyboard<B: Backend>(&self, ui: &Ui<B>) -> bool {
        ui.focus_within(self.page)
    }

    /// What it's asking in front of the user, as the server knows it.
    pub(super) fn shown_keys<B: Backend>(&self, ui: &mut Ui<B>) -> Vec<String> {
        let mut keys: Vec<String> = self.ask_ids.iter().map(|id| format!("perm:{id}")).collect();
        keys.extend(self.view.cards_in_view(ui));
        keys
    }

    /// Where F6 stops in it, in order, each with what the keyboard is in when it's there: what's left of the page goes with
    /// the conversation.
    pub(super) fn panes(&self) -> [(AnyId, AnyId); 2] {
        [(self.page.into(), self.view.document.into()), (self.input.into(), self.input.into())]
    }

    /// The task open here, once what it has said has come.
    pub(super) fn ready_id(&self) -> Option<&str> {
        self.view.ready_id()
    }

    pub(super) fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        if let Some(dialog) = &self.archiving
            && let Some(answer) = dialog.handle(&event)
        {
            dialog.close(ui);
            self.archiving = None;
            if answer == Said::Confirm {
                self.archive(shared);
            }
            return true;
        }
        if self.ask_forms.iter_mut().any(|form| form.handle(ui, shared, event)) {
            return true;
        }
        match event {
            Event::Activated(id) if id == self.send => self.send_message(ui, shared),
            Event::Submitted(id) if id == self.input => self.send_message(ui, shared),
            Event::Activated(id) if id == self.stop => self.interrupt(ui, shared),
            Event::Changed(id) if id == self.input => {
                self.keep_draft(ui, shared);
                self.update_composer(ui, shared);
            }
            Event::Activated(id) if id == self.origin => {
                let session = self.view.session();
                if let Some(id) = session.and_then(|s| s.launched_by.as_ref().or(s.parent_id.as_ref())) {
                    shared.go_to(Route::task(id));
                }
            }
            Event::Command(COMMAND_FIND) => self.view.show_find(ui),
            Event::Command(COMMAND_COPY_LINK) => {
                if let Some(id) = self.open_id() {
                    let link = format!("{}{}", shared.origin, Route::task(id).to_hash());
                    ui.update(self.menu, |_, cx| cx.set_clipboard(&link));
                    shared.say(ui, m::link_copied());
                }
            }
            Event::Command(COMMAND_COPY_CONVERSATION) => {
                let text = self.view.conversation_text(ui);
                ui.update(self.menu, |_, cx| cx.set_clipboard(&text));
                shared.say(ui, m::conversation_copied());
            }
            Event::Command(COMMAND_ARCHIVE) => self.ask_archive(ui, shared),
            event => {
                let used = self.view.handle(ui, shared, event) || self.activated(ui, shared, event);
                if used {
                    self.take_restored(ui, shared);
                }
                if self.view.take_find_closed() {
                    ui.focus(self.input);
                }
                return used;
            }
        }
        true
    }

    fn activated<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        let Event::Activated(id) = event else { return false };
        if let Some((_, allow)) = self.ask_choices.iter().find(|(b, _)| id == *b) {
            let (permission, kind) = (allow.id.clone(), allow.kind.clone());
            let form = self.ask_ids.iter().position(|shown| *shown == permission).and_then(|at| self.ask_forms.get(at));
            let answers = form.and_then(|form| form.answers(ui));
            // Allowing needs its questions answered. Denying doesn't.
            if answers.is_none() && kind.starts_with("allow") {
                if let Some(missing) = form.and_then(|form| form.first_missing(ui)) {
                    ui.focus(missing);
                }
                shared.say(ui, m::inbox_answer_all());
                return true;
            }
            let answers = answers.unwrap_or_else(Answers::new);
            if let Some(form) = form {
                form.clear_secrets(ui);
            }
            shared.ask(Request::Permission { id: permission, decision: kind, answers, client_id: shared.new_id() });
            return true;
        }
        false
    }

    /// Archiving a task on a VM deletes the VM, so that's asked first.
    fn ask_archive<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let Some(session) = self.view.session() else { return };
        let vm = shared.machines.iter().find(|machine| Some(&machine.id) == session.machine_id.as_ref()).and_then(|machine| machine.vm.as_ref());
        if !session.archived && vm.is_some_and(|vm| matches!(vm.state.as_str(), "creating" | "ready")) {
            self.archiving = Alert::new(m::tasks_archive_vm_title(), m::tasks_archive_vm()).destructive(m::tasks_archive()).open(ui).ok();
        } else {
            self.archive(shared);
        }
    }

    fn archive(&mut self, shared: &mut Shared) {
        if let Some(session) = self.view.session() {
            shared.ask(Request::Api(Api::Archive { session: session.id.clone(), archived: !session.archived }));
        }
    }

    /// Words of a send that was taken back go in the message box, before what's there.
    fn take_restored<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let Some(words) = self.view.take_restored() else { return };
        let Some(id) = self.open_id().map(str::to_string) else { return };
        let there = ui.get(self.input).map_or(String::new(), |input| input.text());
        let text = if there.trim().is_empty() { words } else { format!("{words}\n\n{there}") };
        ui.update(self.input, |input, cx| input.set_text(cx, &text));
        shared.store.set_draft(&id, &text);
        self.update_composer(ui, shared);
    }

    /// What's only about the open task.
    pub(super) fn take_news<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, news: News) {
        match news {
            News::Sent { client_id, .. } => self.sending.retain(|sending| sending.client_id != client_id),
            News::SendFailed { session, client_id, why } => {
                self.view.send_failed(ui, shared, &client_id);
                // The words go back in their task's box, unless the user has started on something else.
                if let Some(sending) = self.sending.iter_mut().find(|sending| sending.client_id == client_id) {
                    sending.failed = true;
                    let text = sending.text.clone();
                    if self.view.open_id() == Some(session.as_str()) {
                        let empty = ui.get(self.input).is_some_and(|i| i.text().is_empty());
                        if empty {
                            ui.update(self.input, |input, cx| input.set_text(cx, &text));
                            shared.store.set_draft(&session, &text);
                        }
                    } else if shared.store.draft(&session).is_none() {
                        shared.store.set_draft(&session, &text);
                    }
                }
                shared.say_plain(ui, &why);
                self.update_composer(ui, shared);
            }
            news => {
                let command = matches!(news, News::Command(_));
                self.view.take_news(ui, shared, news);
                self.take_restored(ui, shared);
                if command {
                    self.update_composer(ui, shared);
                }
            }
        }
    }

    /// What everyone hears.
    pub(super) fn news<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, news: &News) {
        // The server tells of every task all the time, and most of them aren't this one.
        if let News::Session(session) | News::Answer(Answer::Session(session)) = news
            && Some(session.id.as_str()) != self.open_id()
        {
            return;
        }
        self.view.news(ui, shared, news);
        self.take_restored(ui, shared);
        match news {
            News::Lists { .. } => {
                self.update_open_task(ui, shared);
                self.update_asks(ui, shared);
            }
            // The Inbox has come on its own.
            News::Answer(Answer::Permissions(_)) => self.update_asks(ui, shared),
            News::Session(_) | News::Answer(Answer::Session(_) | Answer::Command(_) | Answer::Commands { .. }) => self.update_open_task(ui, shared),
            _ => {}
        }
    }

    pub(super) fn wake_at(&self) -> Option<u64> {
        [self.view.wake_at(), self.stop_guard].into_iter().flatten().min()
    }

    pub(super) fn tick<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, now: u64) {
        self.view.tick(ui, shared, now);
        if self.stop_guard.is_some_and(|at| at <= now) {
            self.stop_guard = None;
            self.update_composer(ui, shared);
        }
    }

    pub(super) fn set_showing<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, showing: bool) {
        self.view.set_showing(ui, shared, showing);
    }

    pub(super) fn focus_changed<B: Backend>(&mut self, ui: &Ui<B>, shared: &Shared) {
        self.view.focus_changed(ui, shared);
    }

    fn keep_draft<B: Backend>(&self, ui: &Ui<B>, shared: &mut Shared) {
        if let Some(id) = self.open_id() {
            let text = ui.get(self.input).map_or(String::new(), |input| input.text().to_string());
            shared.store.set_draft(id, &text);
        }
    }

    /// Closes the open task, which nothing shows any more. Its draft stays with it.
    pub(super) fn leave<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        if self.open_id().is_some() {
            self.view.leave(ui, shared);
            ui.update(self.input, |input, cx| input.set_text(cx, ""));
        }
    }

    /// Opens Webb's chat: its session, whose heading is Webb, showing what Settings says.
    pub(super) fn open_webb<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, id: &str, item: Option<&str>) {
        // Before what's asked to open it, so that it's answered first.
        shared.want_webb_display();
        self.open(ui, shared, id, item);
        self.webb_chat = true;
        self.view.is_webbs_thread(ui, shared);
        self.update_open_task(ui, shared);
    }

    pub(super) fn open<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, id: &str, item: Option<&str>) {
        self.webb_chat = false;
        if self.open_id() == Some(id) {
            self.view.open(ui, shared, id, item);
            return;
        }
        self.leave(ui, shared);
        self.view.open(ui, shared, id, item);
        self.stopping = None;
        self.stop_guard = None;
        if let Some(draft) = shared.store.draft(id) {
            ui.update(self.input, |input, cx| input.set_text(cx, draft));
        }
        self.update_open_task(ui, shared);
        self.update_asks(ui, shared);
        ui.focus(self.input);
    }

    /// Gives the keyboard to the message box.
    pub(super) fn take_keyboard<B: Backend>(&self, ui: &mut Ui<B>) {
        ui.focus(self.input);
    }

    /// The open task's heading and what can be done to it.
    fn update_open_task<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        if self.open_id().is_none() {
            return;
        }
        self.view.session_changed(ui, shared);
        let session = self.view.session();
        let label = if self.webb_chat { ui.intl().format(&m::webb_name()) } else { session.map_or(String::new(), Session::label) };
        let mut permissions = shared.permissions.iter().filter(|p| session.is_some_and(|s| s.id == p.session)).peekable();
        let asking = permissions.peek().is_some() && permissions.all(|p| !p.questions.is_empty());
        let meta = session.map(|session| meta_of(ui, session, asking));
        let origin = session.and_then(|s| match (&s.launched_by, &s.parent_id) {
            (Some(_), _) => Some(s.launched_by_number.filter(|n| *n != 0).map_or_else(m::started_by_task, m::started_by_number)),
            (None, Some(_)) => Some(m::parent_session()),
            (None, None) => None,
        });
        let archived = session.is_some_and(|s| s.archived);
        ui.update(self.heading, |heading, _| heading.set_plain(label));
        for (at, label) in self.meta.iter().enumerate() {
            let (text, color, tip) = meta.as_ref().map_or((String::new(), None, String::new()), |all| all[at].clone());
            ui.set_visible(*label, !text.is_empty());
            ui.update(*label, |label, _| {
                label.set_plain(text);
                label.set_color(color.unwrap_or(QUIET));
                label.set_tooltip(tip);
            });
        }
        ui.set_visible(self.origin, origin.is_some());
        if let Some(words) = origin {
            ui.update(self.origin, |button, _| button.set_message(words));
        }
        let entries = vec![
            MenuEntry::Item(MenuItem::new(m::find(), COMMAND_FIND)),
            MenuEntry::Item(MenuItem::new(m::copy_conversation(), COMMAND_COPY_CONVERSATION)),
            MenuEntry::Item(MenuItem::new(m::copy_link(), COMMAND_COPY_LINK)),
            MenuEntry::Item(MenuItem::new(if archived { m::unarchive() } else { m::archive() }, COMMAND_ARCHIVE)),
        ];
        ui.update(self.menu, |menu, cx| menu.set_entries(cx, entries));
        let resumes = session.map(|s| composer(s, false)).is_some_and(|r| r.resume);
        match self.resume_note {
            Some(note) if !resumes => {
                ui.remove(note);
                self.resume_note = None;
            }
            None if resumes => self.resume_note = Some(ui.add(self.asks, Label::new(m::will_resume()).color(QUIET))),
            _ => {}
        }
        self.update_composer(ui, shared);
    }

    /// What the message box offers. Stop takes Send's place while the task is running and the box is empty.
    fn update_composer<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &Shared) {
        let session = self.view.session();
        let rules = session.map(|s| composer(s, false));
        let can_send = rules.is_some_and(|r| r.can_send);
        let empty = ui.get(self.input).is_none_or(|input| input.text().trim().is_empty());
        let running = session.is_some_and(|s| s.state == "running");
        let on_its_way = self.sending.iter().any(|s| !s.failed && Some(s.session.as_str()) == self.open_id());
        let commands = self.view.commands();
        let stop = self.stopping.as_ref().and_then(|id| commands.iter().find(|c| c.client_message_id.as_ref() == Some(id)));
        if let Some(stop) = stop.filter(|stop| matches!(stop.state.as_str(), "failed" | "expired")) {
            let said = match &stop.error {
                Some(why) if !why.is_empty() => m::couldnt_stop_because(why.as_str()),
                _ => m::couldnt_stop(),
            };
            shared.say(ui, said);
            self.stopping = None;
        }
        let stop = self.stopping.as_ref().and_then(|id| commands.iter().find(|c| c.client_message_id.as_ref() == Some(id)));
        let pending_stop = session.zip(stop).is_some_and(|(session, stop)| pending::stop_pending(session, commands, stop));
        let can_stop = rules.is_some_and(|r| r.can_interrupt) && !pending_stop && self.stop_guard.is_none();
        ui.set_enabled(self.send, can_send);
        ui.set_enabled(self.input, can_send);
        ui.set_enabled(self.stop, can_stop);
        if running && empty && !on_its_way {
            swap(ui, self.stop, self.send);
        } else {
            swap(ui, self.send, self.stop);
        }
    }

    /// Permissions the open task is waiting on with no questions, above its message box. Those with questions are answered
    /// in the conversation. Left alone while they're the same, so that what's being typed into one stays.
    fn update_asks<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &Shared) {
        let pending: Vec<Permission> = match self.open_id() {
            Some(open) => shared.permissions.iter().filter(|p| p.session == open && p.questions.is_empty()).cloned().collect(),
            None => Vec::new(),
        };
        if pending.iter().map(|p| &p.id).eq(self.ask_ids.iter()) {
            return;
        }
        for row in self.ask_rows.drain(..) {
            ui.remove(row);
        }
        self.ask_choices.clear();
        self.ask_forms.clear();
        self.ask_ids = pending.iter().map(|p| p.id.clone()).collect();
        for permission in pending {
            let row = ui.add(self.asks, Column::new().gap(2));
            ui.add(row, Label::new(m::permission(permission.tool.as_str())));
            if !permission.summary.is_empty() {
                ui.add(row, Label::plain(truncated(&permission.summary)).color(QUIET));
            }
            let mut form = QuestionForm::default();
            form.add(ui, row, &permission.questions);
            self.ask_forms.push(form);
            // With no options, only the Claude app can answer it, as the server would say.
            if permission.options.is_empty() {
                ui.add(row, Label::new(m::answer_in_claude()).color(QUIET));
            } else {
                let buttons = ui.add(row, Row::new().gap(4));
                for option in &permission.options {
                    let button = ui.add(buttons, Button::plain(option.label.clone()));
                    self.ask_choices.push((button, Allow { id: permission.id.clone(), kind: option.kind.clone() }));
                }
            }
            self.ask_rows.push(row);
        }
    }

    fn send_message<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let Some(session) = self.view.session() else { return };
        if !composer(session, false).can_send {
            return;
        }
        let Some(id) = self.open_id().map(str::to_string) else { return };
        let Some(text) = ui.get(self.input).map(|i| i.text().to_string()) else { return };
        if text.trim().is_empty() {
            return;
        }
        let again = self.sending.iter().find(|s| s.failed && s.session == id && s.text == text).map(|s| s.client_id.clone());
        let client_id = again.unwrap_or_else(|| shared.new_id());
        // Only this one is to be sent as a retry now: others of this task were given up on.
        self.sending.retain(|s| !(s.failed && s.session == id));
        self.sending.push(Sending { session: id.clone(), text: text.clone(), client_id: client_id.clone(), failed: false });
        ui.update(self.input, |input, cx| input.set_text(cx, ""));
        shared.store.set_draft(&id, "");
        shared.say_plain(ui, "");
        self.view.send(ui, shared, &text, client_id);
        self.stop_guard = Some(ui.backend().now() + STOP_GUARD);
        self.update_composer(ui, shared);
    }

    fn interrupt<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        if let Some(session) = self.open_id().map(str::to_string) {
            let client_id = shared.new_id();
            self.stopping = Some(client_id.clone());
            self.stop_guard = Some(ui.backend().now() + STOP_GUARD);
            shared.ask(Request::Interrupt { session, client_id });
            self.update_composer(ui, shared);
        }
    }
}
