//! Settings > Connect: how assistants reach this server, and what has. PARITY.md section 4.6.
use alloc::{string::{String, ToString}, vec::Vec};
use super::parts::{Ago, Code, Copies, Page, QUIET, ago, buttons, group, heading, joined, line, note, set_line};
use super::super::Shared;
use crate::{
    api::{McpGrant, McpInfo},
    endpoints::{Answer, Api},
    m,
    net::{News, Request},
    route::Route,
};
use oscar_ui::{
    Alert, Answer as Choice, Backend, Event, Id, Msg, OpenDialog, Ui,
    widgets::{Button, Checkbox, Column, Label, Stack, TextArea},
};

struct GrantRow {
    root: Id<Column>,
    revoke: Id<Button>,
    id: String,
    name: String,
}

pub(super) struct Connect {
    page: Page,
    url: Code,
    not_public: Id<Label>,
    instructions: Id<Button>,
    machines: Id<Button>,
    copies: Copies,
    name: Id<TextArea>,
    read_only: Id<Checkbox>,
    create: Id<Button>,
    secret_box: Id<Column>,
    secret: Code,
    grants: Id<Column>,
    nothing: Id<Label>,
    rows: Vec<GrantRow>,
    shown: Vec<McpGrant>,
    refresh: Id<Button>,
    /// Whether the server has answered, as a token can't be made before.
    loaded: bool,
    creating: bool,
    revoking: Option<(OpenDialog, String)>,
}

impl Connect {
    pub(super) fn build<B: Backend>(ui: &mut Ui<B>, stack: Id<Stack>) -> Self {
        let page = Page::build(ui, stack);
        let mut copies = Copies::default();

        heading(ui, page.body, m::settings_connect_title());
        let url = copies.code(ui, page.body, "");
        let not_public = line(ui, page.body);

        let chatgpt = group(ui, page.body, Some(m::settings_connect_chatgpt()));
        for step in [m::settings_connect_chatgpt_1(), m::settings_connect_chatgpt_2(), m::settings_connect_chatgpt_3(), m::settings_connect_chatgpt_4()] {
            ui.add(chatgpt, Label::new(step));
        }
        let row = buttons(ui, chatgpt);
        let instructions = copies.button(ui, row, m::settings_connect_copy_instructions(), "");

        let claude = group(ui, page.body, Some(m::settings_connect_claude()));
        for step in [m::settings_connect_claude_1(), m::settings_connect_claude_2(), m::settings_connect_claude_3()] {
            ui.add(claude, Label::new(step));
        }

        let plugins = group(ui, page.body, Some(m::settings_connect_plugins()));
        ui.add(plugins, Label::new(m::settings_connect_plugins_detail()));
        let row = buttons(ui, plugins);
        let machines = ui.add(row, Button::new(m::settings_machines()).link());
        copies.code(ui, plugins, "webb3-daemon install-plugins");

        let other = group(ui, page.body, Some(m::settings_connect_other()));
        ui.add(other, Label::new(m::settings_connect_other_detail()));

        let tokens = group(ui, page.body, Some(m::settings_connect_tokens()));
        ui.add(tokens, Label::new(m::settings_connect_name()));
        let name = ui.add(tokens, TextArea::field().label(m::settings_connect_name()).submit_on_enter().max_bytes(256));
        let read_only = ui.add(tokens, Checkbox::new(m::settings_connect_read_only()));
        let row = buttons(ui, tokens);
        let create = ui.add(row, Button::new(m::settings_connect_new_token()));
        ui.set_enabled(create, false);
        let secret_box = ui.add(tokens, Column::new().gap(4));
        let secret = copies.code(ui, secret_box, "");
        note(ui, secret_box, m::settings_connect_shown_once());
        ui.set_visible(secret_box, false);

        let grants = group(ui, page.body, Some(m::settings_connect_connected()));
        let nothing = line(ui, grants);

        let row = buttons(ui, page.body);
        let refresh = ui.add(row, Button::new(m::settings_refresh()));

        Self {
            page,
            url,
            not_public,
            instructions,
            machines,
            copies,
            name,
            read_only,
            create,
            secret_box,
            secret,
            grants,
            nothing,
            rows: Vec::new(),
            shown: Vec::new(),
            refresh,
            loaded: false,
            creating: false,
            revoking: None,
        }
    }

    pub(super) fn show<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        if !self.loaded {
            self.page.say(ui, m::settings_loading());
        }
        shared.ask(Request::Api(Api::Mcp));
    }

    fn update_create<B: Backend>(&self, ui: &mut Ui<B>) {
        let named = ui.get(self.name).is_some_and(|name| !name.text().trim().is_empty());
        ui.set_enabled(self.create, self.loaded && !self.creating && named);
    }

    fn make_token<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let name = ui.get(self.name).map_or(String::new(), |name| name.text().trim().to_string());
        if !self.loaded || self.creating || name.is_empty() {
            return;
        }
        let read_only = ui.get(self.read_only).is_some_and(Checkbox::is_checked);
        self.creating = true;
        self.page.quiet(ui);
        self.update_create(ui);
        shared.ask(Request::Api(Api::NewMcpToken { name, read_only }));
    }

    pub(super) fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        if let Some((alert, grant)) = &self.revoking
            && let Some(answer) = alert.handle(&event)
        {
            if answer == Choice::Confirm {
                shared.ask(Request::Api(Api::RevokeMcpGrant(grant.clone())));
            }
            self.revoking = None;
            return true;
        }
        match event {
            Event::Activated(id) if id == self.refresh => shared.ask(Request::Api(Api::Mcp)),
            Event::Activated(id) if id == self.machines => shared.go_to(Route::Machines),
            Event::Activated(id) if id == self.create => self.make_token(ui, shared),
            Event::Submitted(id) if id == self.name => self.make_token(ui, shared),
            Event::Changed(id) if id == self.name => self.update_create(ui),
            Event::Activated(id) if self.copies.handle(ui, shared, id) => {}
            Event::Activated(id) => {
                let Some(row) = self.rows.iter().find(|row| id == row.revoke) else { return false };
                let (grant, name) = (row.id.clone(), row.name.clone());
                self.revoking = Alert::new(m::settings_connect_revoke_title(), m::settings_value(name.as_str()))
                    .destructive(m::settings_connect_revoke())
                    .open(ui)
                    .ok()
                    .map(|alert| (alert, grant));
            }
            _ => return false,
        }
        true
    }

    fn about<B: Backend>(ui: &Ui<B>, shared: &Shared, grant: &McpGrant) -> Msg {
        let kind = if grant.kind == "app" { m::settings_connect_app() } else { m::settings_connect_token() };
        let scope = if grant.scope.contains("control") { m::settings_connect_read_control() } else { m::settings_connect_read_only() };
        let used = match (grant.last_used_at, ago(ui, grant.last_used_at, shared.now())) {
            (None, _) => m::settings_connect_not_used(),
            (Some(_), Some(Ago::JustNow)) => m::settings_connect_used_now(),
            (Some(_), Some(Ago::Since(age))) => m::settings_connect_used(age.as_str()),
            (Some(_), Some(Ago::On(date))) => m::settings_connect_used_on(date.as_str()),
            // This machine has no clock to say how long ago.
            (Some(_), None) => return joined(ui, &[kind, scope]),
        };
        joined(ui, &[kind, scope, used])
    }

    fn take_info<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &Shared, info: &McpInfo) {
        let code = &self.url;
        self.copies.set_code(ui, code, &info.url);
        set_line(ui, self.not_public, (!info.public).then(m::settings_connect_not_public));
        self.copies.set_copied(self.instructions, &info.instructions);
        if info.grants != self.shown {
            self.shown = info.grants.clone();
            for row in self.rows.drain(..) {
                ui.remove(row.root);
            }
            for grant in &info.grants {
                let root = ui.add(self.grants, Column::new().gap(2));
                ui.add(root, Label::plain(grant.name.clone()));
                let about = Self::about(ui, shared, grant);
                ui.add(root, Label::new(about).color(QUIET));
                let row = buttons(ui, root);
                let revoke = ui.add(row, Button::new(m::settings_connect_revoke()));
                self.rows.push(GrantRow { root, revoke, id: grant.id.clone(), name: grant.name.clone() });
            }
        }
        set_line(ui, self.nothing, info.grants.is_empty().then(m::settings_connect_nothing));
    }

    pub(super) fn news<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, news: &News) {
        match news {
            News::Answer(Answer::Mcp(info)) => {
                if !self.loaded {
                    self.loaded = true;
                    self.page.quiet(ui);
                }
                self.take_info(ui, shared, info);
                self.update_create(ui);
            }
            News::Answer(Answer::McpToken { token, .. }) => {
                self.creating = false;
                let code = &self.secret;
                self.copies.set_code(ui, code, token);
                ui.set_visible(self.secret_box, true);
                ui.update(self.name, |name, cx| name.set_text(cx, ""));
                self.update_create(ui);
                shared.ask(Request::Api(Api::Mcp));
            }
            News::Answer(Answer::Done(Api::RevokeMcpGrant(_))) => shared.ask(Request::Api(Api::Mcp)),
            News::ApiFailed { call: Api::NewMcpToken { .. }, why, .. } => {
                self.creating = false;
                self.page.say_plain(ui, why);
                self.update_create(ui);
            }
            News::ApiFailed { call: Api::Mcp | Api::RevokeMcpGrant(_), why, .. } => self.page.say_plain(ui, why),
            _ => {}
        }
    }
}
