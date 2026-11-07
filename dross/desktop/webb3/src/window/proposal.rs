//! A prompt ready to send, for an Inbox item's proposal and a To-do's next step. It goes only when the user presses, and
//! the press is guarded: a lost answer is checked with the same request and id, and a refusal from the server is final
//! (`windows/Webb.Core/ProposalRunner.cs`).
use alloc::{collections::BTreeMap, string::{String, ToString}, vec::Vec};
use super::{MAX_INPUT, Shared};
use crate::{
    api::{Command, ProposalRun},
    endpoints::{Answer, Api},
    m,
    net::{News, Request},
    route::Route,
    words,
};
use oscar_ui::{
    Backend, Event, Id, Ui,
    widgets::{Button, Column, Frame, Label, Row, TextArea},
};

/// How often to ask how a run is going.
const POLL: u64 = 1_000_000_000;

/// How one proposal's sends are going, kept past what's on screen.
#[derive(Default)]
pub(super) struct Runner {
    busy: bool,
    unsure: bool,
    error: Option<String>,
    mine: Option<ProposalRun>,
    /// What was sent, to send again with the same id if no answer came.
    pending: Option<Api>,
    /// When to ask how it's going, or that an answer to that is on its way.
    poll_at: Option<u64>,
    polling: bool,
}

impl Runner {
    /// The newer of what the server last said and what this knows.
    fn current(&self, last: Option<&ProposalRun>) -> Option<ProposalRun> {
        let Some(mine) = &self.mine else { return last.cloned() };
        let Some(last) = last else { return Some(mine.clone()) };
        let theirs = if last.client_message_id == mine.client_message_id { last.landed() || (mine.in_flight() && !last.in_flight()) } else { last.at > mine.at };
        Some(if theirs { last.clone() } else { mine.clone() })
    }
    fn observe(&mut self, last: Option<&ProposalRun>, now: u64) {
        self.mine = self.current(last);
        self.follow(now);
    }
    fn follow(&mut self, now: u64) {
        if self.mine.as_ref().is_some_and(ProposalRun::in_flight) {
            if self.poll_at.is_none() && !self.polling {
                self.poll_at = Some(now + POLL);
            }
        } else {
            self.poll_at = None;
        }
    }
    fn answered(&mut self, run: Option<ProposalRun>, now: u64) {
        self.pending = None;
        self.unsure = false;
        self.busy = false;
        if run.is_some() {
            self.mine = run;
        }
        self.follow(now);
    }
    /// A 4xx is a refusal. Anything else may have reached the server, so the same request is kept for Check.
    fn failed(&mut self, status: Option<u16>, why: &str) {
        self.busy = false;
        if status.is_some_and(|status| (400..500).contains(&status)) {
            self.pending = None;
            self.unsure = false;
            self.error = Some(why.to_string());
        } else {
            self.unsure = true;
        }
    }
    fn command(&mut self, command: &Command, now: u64) {
        let Some(mine) = self.mine.as_mut().filter(|mine| mine.in_flight() && mine.command_id == command.id) else { return };
        self.polling = false;
        if !command.state.is_empty() {
            mine.state = command.state.clone();
            mine.error = command.error.clone();
            if mine.task.is_none() && mine.kind == "start"
                && let Some(session) = command.session_id.as_ref().filter(|session| !session.is_empty())
            {
                mine.task = Some(crate::api::ActionTask::parse(&serde_json::json!({"id": session})));
            }
        }
        self.follow(now);
    }
}

/// The runners of a section, by what the runs are for: an item's id, or a To-do's.
#[derive(Default)]
pub(super) struct Runners(BTreeMap<String, Runner>);

impl Runners {
    pub(super) fn observe(&mut self, key: &str, run: Option<&ProposalRun>, now: u64) {
        if let Some(run) = run {
            self.0.entry(key.to_string()).or_default().observe(Some(run), now);
        }
    }
    /// Sends what `call` makes of the prompt and a new id, unless something's already on its way.
    pub(super) fn press(&mut self, key: &str, shared: &mut Shared, prompt: &str, call: impl FnOnce(String, String) -> Api) {
        let runner = self.0.entry(key.to_string()).or_default();
        let prompt = prompt.trim();
        if runner.busy || (!runner.unsure && runner.mine.as_ref().is_some_and(ProposalRun::in_flight)) || runner.mine.as_ref().is_some_and(ProposalRun::started) || prompt.is_empty() {
            return;
        }
        runner.busy = true;
        runner.error = None;
        let id = shared.new_id();
        let sent = runner.pending.get_or_insert_with(|| call(prompt.to_string(), id));
        shared.ask(Request::Api(sent.clone()));
    }
    /// Sends again what got no answer, as it was.
    pub(super) fn check(&mut self, key: &str, shared: &mut Shared) {
        let Some(runner) = self.0.get_mut(key) else { return };
        if runner.busy {
            return;
        }
        if let Some(sent) = runner.pending.clone() {
            runner.busy = true;
            runner.error = None;
            shared.ask(Request::Api(sent));
        }
    }
    /// Whether this was about a runner. `now` is on the backend's clock.
    pub(super) fn news(&mut self, news: &News, now: u64) -> bool {
        match news {
            News::Answer(Answer::Run { id, run }) => {
                let Some(runner) = self.0.get_mut(id) else { return false };
                runner.answered(run.clone(), now);
            }
            News::ApiFailed { call: Api::RunProposal { item: id, .. } | Api::RunTodo { id, .. }, status, why } => {
                let Some(runner) = self.0.get_mut(id) else { return false };
                runner.failed(*status, why);
            }
            News::Answer(Answer::Command(command)) => self.0.values_mut().for_each(|runner| runner.command(command, now)),
            // It's asked again.
            News::ApiFailed { call: Api::Command(id), .. } => {
                for runner in self.0.values_mut().filter(|runner| runner.mine.as_ref().is_some_and(|mine| mine.command_id == *id)) {
                    runner.polling = false;
                    runner.follow(now);
                }
            }
            _ => return false,
        }
        true
    }
    pub(super) fn wake_at(&self) -> Option<u64> {
        self.0.values().filter_map(|runner| runner.poll_at).min()
    }
    pub(super) fn tick(&mut self, shared: &mut Shared, now: u64) {
        for runner in self.0.values_mut().filter(|runner| runner.poll_at.is_some_and(|at| at <= now)) {
            runner.poll_at = None;
            if let Some(mine) = &runner.mine {
                runner.polling = true;
                shared.ask(Request::Api(Api::Command(mine.command_id.clone())));
            }
        }
    }
    fn get(&self, key: &str) -> Option<&Runner> {
        self.0.get(key)
    }
}

/// What using a panel comes to.
pub(super) enum Used {
    /// It wasn't for this.
    No,
    Yes,
    /// The button says to send this.
    Send(String),
}

/// A prompt on screen, with what's to be done with it.
pub(super) struct Panel {
    key: String,
    frame: Id<Frame>,
    target: Id<Label>,
    editor: Id<TextArea>,
    status: Id<Label>,
    go: Id<Button>,
    edit: Id<Button>,
    label: String,
    server: Option<ProposalRun>,
    /// A question is being asked before it can go, such as where.
    preparing: bool,
    /// The user has changed the prompt, which is theirs now.
    edited: bool,
    /// The prompt can be changed.
    editing: bool,
    /// What it's for has closed, so it can't go.
    closed: bool,
}

impl Panel {
    /// `target` says where it goes, unless that can be seen already.
    pub(super) fn add<B: Backend>(ui: &mut Ui<B>, parent: Id<Column>, key: &str, target: Option<oscar_ui::Msg>, prompt: &str, label: &str, run: Option<ProposalRun>) -> Self {
        let frame = ui.add(parent, Frame::raised());
        let group = ui.add(frame, Column::new().padding(6).gap(4));
        let shown = target.is_some();
        let target = ui.add(group, Label::new(target.unwrap_or_else(|| m::proposal_label(""))));
        ui.set_visible(target, shown);
        let editor = ui.add(group, TextArea::lines(2, 10).read_only().label(m::proposal_prompt()).max_bytes(MAX_INPUT));
        ui.update(editor, |editor, cx| editor.set_text(cx, prompt));
        let status = ui.add(group, Label::plain(""));
        ui.set_visible(status, false);
        let buttons = ui.add(group, Row::new().gap(4));
        let go = ui.add(buttons, Button::new(m::proposal_label(label)));
        let edit = ui.add(buttons, Button::new(m::proposal_edit()));
        Self { key: key.to_string(), frame, target, editor, status, go, edit, label: label.to_string(), server: run, preparing: false, edited: false, editing: false, closed: false }
    }

    pub(super) fn remove<B: Backend>(&self, ui: &mut Ui<B>) {
        ui.remove(self.frame);
    }

    pub(super) fn set_server_run(&mut self, run: Option<ProposalRun>) {
        self.server = run;
    }

    pub(super) fn set_label(&mut self, label: &str) {
        self.label = label.to_string();
    }

    pub(super) fn set_target<B: Backend>(&self, ui: &mut Ui<B>, target: oscar_ui::Msg) {
        ui.set_visible(self.target, true);
        ui.update(self.target, |label, _| label.set_message(target));
    }

    /// Where the keyboard is in the prompt, if it's there.
    pub(super) fn caret<B: Backend>(&self, ui: &Ui<B>) -> Option<core::ops::Range<usize>> {
        ui.focus_within(self.editor).then(|| ui.get(self.editor).map(TextArea::selection)).flatten()
    }

    /// Puts the keyboard back there.
    pub(super) fn take_caret<B: Backend>(&self, ui: &mut Ui<B>, at: core::ops::Range<usize>) {
        ui.update(self.editor, |editor, cx| editor.select(cx, at));
        ui.focus(self.editor);
    }

    /// What it's for has closed. The prompt stays, to read and copy.
    pub(super) fn close<B: Backend>(&mut self, ui: &mut Ui<B>, runners: &Runners) {
        self.closed = true;
        self.update(ui, runners);
    }

    pub(super) fn set_preparing(&mut self, preparing: bool) {
        self.preparing = preparing;
    }

    /// Whether the user has changed the prompt.
    pub(super) fn edited(&self) -> bool {
        self.edited
    }

    /// Whether the user has changed the prompt, and what it is now, if so.
    pub(super) fn edited_prompt<B: Backend>(&self, ui: &Ui<B>) -> Option<String> {
        self.edited.then(|| self.prompt(ui))
    }

    /// Goes back to the user's own prompt, ready to go on changing it.
    pub(super) fn restore_edit<B: Backend>(&mut self, ui: &mut Ui<B>, prompt: &str) {
        self.edited = true;
        self.editing = true;
        ui.update(self.editor, |editor, cx| {
            editor.set_read_only(false);
            editor.set_text(cx, prompt);
        });
        ui.update(self.edit, |edit, _| edit.set_message(m::proposal_done()));
    }

    /// Replaces the prompt, as a program's change: it's still not the user's.
    pub(super) fn set_prompt<B: Backend>(&self, ui: &mut Ui<B>, prompt: &str) {
        ui.update(self.editor, |editor, cx| editor.set_text(cx, prompt));
    }

    pub(super) fn prompt<B: Backend>(&self, ui: &Ui<B>) -> String {
        ui.get(self.editor).map_or(String::new(), TextArea::text)
    }

    /// Whether something's on its way or done, so that what's chosen stays as it is.
    pub(super) fn locked(&self, runners: &Runners) -> bool {
        let runner = runners.get(&self.key);
        let current = runner.map_or(self.server.clone(), |runner| runner.current(self.server.as_ref()));
        current.as_ref().is_some_and(|run| run.started() || run.in_flight()) || self.preparing || runner.is_some_and(|runner| runner.busy || runner.unsure)
    }

    /// Shows how it's going.
    pub(super) fn update<B: Backend>(&self, ui: &mut Ui<B>, runners: &Runners) {
        let runner = runners.get(&self.key);
        let current = runner.map_or(self.server.clone(), |runner| runner.current(self.server.as_ref()));
        let started = current.as_ref().is_some_and(ProposalRun::started);
        let busy = runner.is_some_and(|runner| runner.busy);
        let unsure = runner.is_some_and(|runner| runner.unsure);
        let in_flight = current.as_ref().is_some_and(ProposalRun::in_flight);
        let locked = self.locked(runners);
        let label = self.label.as_str();
        let message = if self.preparing {
            m::proposal_preparing()
        } else if started {
            m::proposal_started()
        } else if unsure {
            m::proposal_check()
        } else if current.as_ref().is_some_and(ProposalRun::landed) {
            m::proposal_again(label)
        } else {
            m::proposal_label(label)
        };
        ui.update(self.go, |go, _| go.set_message(message));
        let enabled = if started {
            current.as_ref().and_then(ProposalRun::started_task).is_some()
        } else {
            !self.preparing && !busy && !(in_flight && !unsure) && (unsure || !self.prompt(ui).trim().is_empty())
        };
        ui.set_enabled(self.go, enabled && (started || !self.closed));
        ui.set_enabled(self.editor, !locked);
        ui.set_enabled(self.edit, !locked);
        ui.set_visible(self.edit, !started);
        let error = runner.and_then(|runner| runner.error.clone());
        ui.set_visible(self.status, unsure || error.is_some() || current.is_some());
        ui.update(self.status, |status, _| {
            if unsure {
                status.set_message(m::proposal_unsure());
            } else if let Some(error) = error {
                status.set_plain(error);
            } else if let Some(run) = &current {
                status.set_message(words::run_status(run));
            } else {
                status.set_plain("");
            }
        });
    }

    /// Takes what the user did with it.
    pub(super) fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, runners: &mut Runners, event: Event) -> Used {
        match event {
            Event::Changed(id) if id == self.editor => {
                self.edited = true;
                self.update(ui, runners);
                Used::Yes
            }
            Event::Activated(id) if id == self.edit => {
                self.editing = !self.editing;
                let editing = self.editing;
                ui.update(self.editor, |editor, _| editor.set_read_only(!editing));
                let word = if editing { m::proposal_done() } else { m::proposal_edit() };
                ui.update(self.edit, |edit, _| edit.set_message(word));
                if editing {
                    ui.focus(self.editor);
                }
                Used::Yes
            }
            Event::Activated(id) if id == self.go => {
                let runner = runners.get(&self.key);
                let current = runner.map_or(self.server.clone(), |runner| runner.current(self.server.as_ref()));
                if let Some(task) = current.as_ref().filter(|run| run.started()).and_then(ProposalRun::started_task) {
                    shared.go_to(Route::task(task));
                    return Used::Yes;
                }
                if runner.is_some_and(|runner| runner.unsure) {
                    runners.check(&self.key, shared);
                    self.update(ui, runners);
                    return Used::Yes;
                }
                let prompt = self.prompt(ui).trim().to_string();
                ui.update(self.editor, |editor, cx| editor.set_text(cx, &prompt));
                Used::Send(prompt)
            }
            _ => Used::No,
        }
    }
}

/// These, with what's empty left out, as a line of details says them.
pub(super) fn joined(parts: &[&str]) -> String {
    let parts: Vec<&str> = parts.iter().copied().filter(|part| !part.is_empty()).collect();
    parts.join(" · ")
}
