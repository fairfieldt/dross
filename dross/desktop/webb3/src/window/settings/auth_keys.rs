//! Settings > Auth keys: credentials for launching tasks on exe.dev. PARITY.md section 4.7. What's typed is cleared the moment
//! the page is left, the server's words about a credential are never shown, and nothing is sent over plain HTTP.
use alloc::{string::{String, ToString}, vec::Vec};
use super::parts::{Page, buttons, group, joined, line, note, set_line, when};
use super::super::Shared;
use crate::{
    api::{AuthKey, AuthKeys as Status},
    endpoints::{Answer, Api},
    m,
    net::{News, Request},
};
use oscar_ui::{
    Alert, Answer as Choice, Backend, Event, Id, Msg, OpenDialog, Ui,
    widgets::{Button, Label, Stack, TextArea},
};
use serde_json::Value;

/// As much as a credential can be.
const MAX_CREDENTIAL: usize = 102_400;

struct Provider {
    id: &'static str,
    status: Id<Label>,
    field: Id<TextArea>,
    save: Id<Button>,
    cancel: Id<Button>,
    remove: Id<Button>,
}

pub(super) struct AuthKeys {
    page: Page,
    providers: Vec<Provider>,
    refresh: Id<Button>,
    status: Option<Status>,
    /// Whether the server offers this at all.
    available: bool,
    /// How many requests are out. Everything waits for them, as Windows's does.
    busy: u32,
    /// Whose credential is being saved, whose field is cleared if that works.
    saving: Option<&'static str>,
    error: Option<Msg>,
    removing: Option<(OpenDialog, &'static str)>,
}

/// Credentials go over HTTPS, or to this very machine.
fn secure(origin: &str) -> bool {
    if origin.starts_with("https://") {
        return true;
    }
    let Some(host) = origin.strip_prefix("http://") else { return false };
    let host = host.rsplit_once(':').map_or(host, |(host, port)| if port.bytes().all(|b| b.is_ascii_digit()) { host } else { "" });
    host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "[::1]"
}

fn failure(status: Option<u16>) -> Msg {
    match status {
        Some(428) => m::settings_keys_owner_changed(),
        Some(401) => m::signed_out(),
        Some(403) => m::settings_keys_forbidden(),
        Some(404 | 503) => m::settings_keys_unavailable(),
        Some(400 | 413) => m::settings_keys_bad_format(),
        _ => m::settings_keys_failed(),
    }
}

impl AuthKeys {
    pub(super) fn build<B: Backend>(ui: &mut Ui<B>, stack: Id<Stack>) -> Self {
        let page = Page::build(ui, stack);
        note(ui, page.body, m::settings_keys_intro());
        let providers = [
            ("codex", m::settings_keys_codex(), m::settings_keys_codex_detail()),
            ("claude", m::settings_keys_claude(), m::settings_keys_claude_detail()),
            ("github", m::settings_keys_github(), m::settings_keys_github_detail()),
        ]
        .map(|(id, title, detail)| {
            let body = group(ui, page.body, Some(title.clone()));
            note(ui, body, detail);
            let status = line(ui, body);
            let field = TextArea::secret().label(title).max_bytes(MAX_CREDENTIAL);
            // A masked field is one line, so a formatted auth.json is put in whole, as one.
            let field = if id == "codex" { field.paste_to_program() } else { field };
            let field = ui.add(body, field);
            let row = buttons(ui, body);
            let save = ui.add(row, Button::new(m::settings_save()));
            let cancel = ui.add(row, Button::new(m::cancel()));
            let remove = ui.add(row, Button::new(m::settings_remove()));
            Provider { id, status, field, save, cancel, remove }
        });
        let row = buttons(ui, page.body);
        let refresh = ui.add(row, Button::new(m::settings_refresh()));
        Self { page, providers: providers.into_iter().collect(), refresh, status: None, available: true, busy: 0, saving: None, error: None, removing: None }
    }

    pub(super) fn show<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        self.load(shared);
        self.render(ui, shared);
    }

    /// Leaving forgets what's been typed and what's known.
    pub(super) fn hide<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.clear_fields(ui);
        self.status = None;
        self.error = None;
        self.available = true;
    }

    fn clear_fields<B: Backend>(&self, ui: &mut Ui<B>) {
        for provider in &self.providers {
            ui.update(provider.field, |field, cx| field.set_text(cx, ""));
        }
    }

    fn load(&mut self, shared: &mut Shared) {
        if secure(&shared.origin) {
            self.busy += 1;
            shared.ask(Request::Api(Api::AuthKeys));
        }
    }

    fn key_of<'a>(status: &'a Status, provider: &str) -> Option<&'a AuthKey> {
        match provider {
            "codex" => Some(&status.codex),
            "claude" => Some(&status.claude),
            _ => status.github.as_ref(),
        }
    }

    fn words<B: Backend>(ui: &Ui<B>, shared: &Shared, key: &AuthKey) -> Msg {
        let mut parts = vec![if key.configured { m::settings_keys_saved() } else { m::settings_keys_not_saved() }];
        if let Some(at) = key.expires_at {
            let moment = when(at);
            let past = shared.now().is_some_and(|now| at <= now);
            parts.push(if past { m::settings_keys_expired(moment.as_str()) } else { m::settings_keys_expires(moment.as_str()) });
        }
        if key.fallback_available {
            parts.push(m::settings_keys_fallback());
        }
        joined(ui, &parts)
    }

    fn render<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &Shared) {
        let is_secure = secure(&shared.origin);
        let busy = self.busy > 0;
        if !is_secure {
            self.page.say(ui, m::settings_keys_need_https());
        } else if let Some(error) = &self.error {
            self.page.say(ui, error.clone());
        } else if self.status.is_none() && busy {
            self.page.say(ui, m::settings_loading());
        } else if self.status.as_ref().is_some_and(|status| !status.storage_available) {
            self.page.say(ui, m::settings_keys_no_storage());
        } else {
            self.page.quiet(ui);
        }
        let storing = self.status.as_ref().is_some_and(|status| status.storage_available);
        for provider in &self.providers {
            let key = self.status.as_ref().and_then(|status| Self::key_of(status, provider.id));
            let words = key.map(|key| Self::words(ui, shared, key));
            set_line(ui, provider.status, words);
            let configured = key.is_some_and(|key| key.configured);
            ui.update(provider.save, |save, _| save.set_message(if configured { m::settings_keys_replace() } else { m::settings_save() }));
            let filled = ui.get(provider.field).is_some_and(|field| !field.text().is_empty());
            let open = !busy && self.available && storing;
            ui.set_enabled(provider.field, open);
            ui.set_enabled(provider.save, open && filled);
            ui.set_enabled(provider.cancel, !busy && filled);
            ui.set_enabled(provider.remove, !busy && self.available && configured);
        }
        ui.set_enabled(self.refresh, !busy && is_secure);
    }

    pub(super) fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        if let Some((alert, provider)) = &self.removing
            && let Some(answer) = alert.handle(&event)
        {
            let provider = *provider;
            self.removing = None;
            if answer == Choice::Confirm
                && let Some(owner) = self.status.as_ref().map(|status| status.owner_id.clone())
                && secure(&shared.origin)
            {
                self.busy += 1;
                self.error = None;
                shared.ask(Request::Api(Api::RemoveAuthKey { provider: provider.into(), owner }));
                self.render(ui, shared);
            }
            return true;
        }
        match event {
            Event::Activated(id) if id == self.refresh => {
                self.error = None;
                self.load(shared);
                self.render(ui, shared);
            }
            Event::Changed(id) if self.providers.iter().any(|provider| id == provider.field) => self.render(ui, shared),
            Event::Pasted(id) if self.providers.iter().any(|provider| id == provider.field) => self.pasted(ui, shared, id),
            Event::Activated(id) => {
                let Some(at) = self.providers.iter().position(|provider| id == provider.save || id == provider.cancel || id == provider.remove) else { return false };
                let (provider_id, field) = (self.providers[at].id, self.providers[at].field);
                if id == self.providers[at].save {
                    self.save(ui, shared, provider_id, field);
                } else if id == self.providers[at].cancel {
                    ui.update(field, |field, cx| field.set_text(cx, ""));
                } else {
                    self.removing = Alert::new(m::settings_keys_remove_title(), self.title_of(provider_id))
                        .destructive(m::settings_remove())
                        .open(ui)
                        .ok()
                        .map(|alert| (alert, provider_id));
                }
                self.render(ui, shared);
            }
            _ => return false,
        }
        true
    }

    fn title_of(&self, provider: &str) -> Msg {
        match provider {
            "codex" => m::settings_keys_codex(),
            "claude" => m::settings_keys_claude(),
            _ => m::settings_keys_github(),
        }
    }

    /// A paste into the Codex field, which has to be a whole JSON file and goes in without its line breaks.
    fn pasted<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &Shared, id: oscar_ui::AnyId) {
        let Some(provider) = self.providers.iter().find(|provider| id == provider.field) else { return };
        let field = provider.field;
        let Some(text) = ui.update(field, |field, _| field.take_pasted()).flatten() else { return };
        let compact = (text.len() <= MAX_CREDENTIAL).then(|| serde_json::from_str::<Value>(&text).ok().map(|value| value.to_string())).flatten();
        match compact {
            Some(compact) if compact.len() <= MAX_CREDENTIAL => {
                self.error = None;
                ui.update(field, |field, cx| field.set_text(cx, &compact));
            }
            _ => self.error = Some(m::settings_keys_bad_codex()),
        }
        self.render(ui, shared);
    }

    fn save<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, provider: &'static str, field: Id<TextArea>) {
        let credential: String = ui.get(field).map_or(String::new(), TextArea::text);
        let Some(status) = &self.status else { return };
        if credential.is_empty() || self.busy > 0 || !self.available || !status.storage_available || !secure(&shared.origin) {
            return;
        }
        let owner = status.owner_id.clone();
        self.busy += 1;
        self.saving = Some(provider);
        self.error = None;
        shared.ask(Request::Api(Api::SaveAuthKey { provider: provider.into(), owner, credential }));
    }

    pub(super) fn news<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, news: &News, showing: bool) {
        match news {
            News::Answer(Answer::AuthKeys(status)) => {
                self.busy = self.busy.saturating_sub(1);
                if let Some(provider) = self.saving.take()
                    && let Some(provider) = self.providers.iter().find(|p| p.id == provider)
                {
                    ui.update(provider.field, |field, cx| field.set_text(cx, ""));
                }
                self.available = true;
                // What comes after the page was left isn't kept.
                self.status = showing.then(|| status.clone());
                self.render(ui, shared);
            }
            News::ApiFailed { call: Api::AuthKeys | Api::SaveAuthKey { .. } | Api::RemoveAuthKey { .. }, status, .. } => {
                self.busy = self.busy.saturating_sub(1);
                self.saving = None;
                if !showing {
                    return;
                }
                match status {
                    // Someone else's now: nothing typed for the last owner goes to the new one.
                    Some(428) => {
                        self.clear_fields(ui);
                        self.status = None;
                        self.load(shared);
                    }
                    Some(404 | 503) => self.available = false,
                    _ => {}
                }
                self.error = Some(failure(*status));
                self.render(ui, shared);
            }
            _ => {}
        }
    }
}
