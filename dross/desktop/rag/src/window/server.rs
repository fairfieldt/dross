//! Server (1.11): where qoi is. One field, **Cancel** and **Connect**, and Connect only
//! closes when something at that address answered — an address that doesn't answer isn't
//! one, and the window shouldn't be left looking at nothing.
//!
//! The address itself belongs to the program's files (2.6), and the launcher can say it
//! too; this is how a person changes it when neither got it right.

use crate::{m, rows};
use alloc::string::String;
use oscar_ui::{
    Answer, Backend, Container, Dialog, Event, Id, OpenDialog, Ui,
    widgets::{Label, TextArea},
};

/// How long an address can be. qoi's own bound is on what follows the host; a host name
/// is nothing next to that, and this is only a limit on the field.
const LONGEST: usize = 253;

/// The field and what went wrong with the address, built into whatever is holding them:
/// the body of a dialog on a desktop window, a page of the window on a phone (1.13). Both
/// are the same asking, so it is written once. What goes wrong is said here rather than in
/// the status line behind, which the person can't see from a dialog or a page.
pub struct Form {
    field: Id<TextArea>,
    error: Id<Label>,
}

impl Form {
    /// Asks for an address, inside `at`.
    pub fn build<B: Backend, C: Container>(ui: &mut Ui<B>, at: Id<C>) -> Self {
        let prompt = ui.add(at, Label::new(m::server_address()));
        let field = ui.add(
            at,
            TextArea::field()
                .label(m::server_address())
                .placeholder(m::server_prompt())
                .max_bytes(LONGEST)
                .submit_on_enter(),
        );
        let error = ui.add(
            at,
            Label::plain("")
                .color(rows::RED)
                .truncate(oscar_text::Truncate::End),
        );
        let _ = prompt;
        ui.set_visible(error, false);
        Self { field, error }
    }

    /// The field, for a program or a test that needs to say what's in it.
    pub fn field(&self) -> Id<TextArea> {
        self.field
    }

    /// Puts the address it has now in the field, which may be nothing — and then the field
    /// is empty and says so with its placeholder (1.11).
    pub fn shown_with<B: Backend>(&self, ui: &mut Ui<B>, at: Option<&str>) {
        if let Some(said) = at {
            ui.update(self.field, |field, cx| field.set_text(cx, said));
        }
        ui.set_visible(self.error, false);
    }

    /// Connect, or Enter (1.11): an address to ask, or nothing and the reason said. The
    /// real test is whether it answers, which is what the caller goes on to do.
    pub fn asked<B: Backend>(&self, ui: &mut Ui<B>) -> Option<String> {
        let words = ui
            .get(self.field)
            .map(|field| field.text())
            .unwrap_or_default();
        match meant(&words) {
            Some(address) => Some(address),
            None => {
                self.said(ui, ui.intl().format(&m::server_no_host()));
                None
            }
        }
    }

    /// That nothing answered there. The words are 1.11's, and the asking stays open to be
    /// changed.
    pub fn refused<B: Backend>(&self, ui: &mut Ui<B>, why: &crate::request::Failure) {
        let words = rows::words(why, ui.intl());
        self.said(ui, words);
    }

    /// Says something under the field, and selects the address so typing replaces it.
    fn said<B: Backend>(&self, ui: &mut Ui<B>, words: String) {
        ui.update(self.error, |line, _| line.set_plain(words));
        ui.set_visible(self.error, true);
        ui.update(self.field, |field, cx| field.select_all(cx));
    }
}

/// The dialog, while it's open.
pub struct Server {
    dialog: OpenDialog,
    form: Form,
}

/// What using it did.
pub enum Done {
    /// Nothing yet, or an address that didn't answer: it says so and stays open.
    Held,
    /// Cancel, Escape, or the close box. Nothing changes.
    Closed,
    /// An address to ask. The dialog stays open until something answers (1.11).
    Connect(String),
}

/// Opens it over this window, with the address it has now — which may be nothing, and
/// then the field is empty and that's what it should say (1.11).
/// The Server dialog (1.11). `thumb` is how tall its buttons are asked to be, as Go to
/// Group's are (1.13).
pub fn open<B: Backend>(ui: &mut Ui<B>, at: Option<&str>, thumb: u32) -> Option<Server> {
    let mut form = Dialog::new(ui, m::server_title()).confirm(m::server_connect());
    if thumb > 0 {
        form = form.button_least(thumb);
    }
    let body = form.body();
    let asked = Form::build(form.window(), body);
    form.window().focus(asked.field);
    let opened = form.open(ui).ok()?;
    asked.shown_with(ui, at);
    Some(Server {
        dialog: opened,
        form: asked,
    })
}

impl Server {
    /// Which dialog this is, for [`oscar_ui::Ui::describe_dialog`] (1.13).
    pub fn id(&self) -> u32 {
        self.dialog.id()
    }

    /// The field, for a program or a test that needs to say what's in it.
    pub fn field(&self) -> Id<TextArea> {
        self.form.field
    }

    /// One event from the window it's over.
    pub fn handle<B: Backend>(&self, ui: &mut Ui<B>, event: &Event) -> Done {
        // Enter in the field is Connect, the same as its button (1.11).
        if matches!(event, Event::Submitted(at) if *at == self.form.field) {
            return self.connect(ui);
        }
        match self.dialog.handle(event) {
            None => Done::Held,
            // Connect. An address that looks like nothing is said so without asking
            // anything; the rest is tried, and the dialog waits for the answer (1.11).
            Some(Answer::Confirm) => self.connect(ui),
            Some(_) => {
                self.dialog.close(ui);
                Done::Closed
            }
        }
    }

    /// Connect was used (1.11): an address to ask, or the reason there isn't one.
    fn connect<B: Backend>(&self, ui: &mut Ui<B>) -> Done {
        match self.form.asked(ui) {
            Some(address) => Done::Connect(address),
            None => Done::Held,
        }
    }

    /// That the address answered: the dialog closes with it (1.11).
    pub fn close<B: Backend>(&self, ui: &mut Ui<B>) {
        self.dialog.close(ui);
    }

    /// That it didn't. The words are 1.11's, and the dialog stays open to be changed.
    pub fn refused<B: Backend>(&self, ui: &mut Ui<B>, why: &crate::request::Failure) {
        self.form.refused(ui, why);
    }
}

/// An address that can be asked. A host and nothing else: no scheme, no path, no space.
/// The real test is whether it answers, which is what Connect does (1.11).
fn meant(words: &str) -> Option<String> {
    let words = words.trim().trim_end_matches('/');
    let shaped = !words.is_empty()
        && words.len() <= LONGEST
        && !words.contains(' ')
        && !words.contains('/')
        && !words.contains(':')
        && words.contains('.');
    shaped.then(|| words.to_ascii_lowercase())
}
