//! Server (1.11): where qoi is. One field, **Cancel** and **Connect**, and Connect only
//! closes when something at that address answered — an address that doesn't answer isn't
//! one, and the window shouldn't be left looking at nothing.
//!
//! The address itself belongs to the program's files (2.6), and the launcher can say it
//! too; this is how a person changes it when neither got it right.

use crate::{m, rows};
use alloc::string::String;
use oscar_ui::{
    Answer, Backend, Dialog, Event, Id, OpenDialog, Ui,
    widgets::{Label, TextArea},
};

/// How long an address can be. qoi's own bound is on what follows the host; a host name
/// is nothing next to that, and this is only a limit on the field.
const LONGEST: usize = 253;

/// The dialog, while it's open.
pub struct Server {
    dialog: OpenDialog,
    field: Id<TextArea>,
    /// What went wrong with the address, said in the dialog rather than in the status
    /// line behind it, which the person can't see from here.
    error: Id<Label>,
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
    let window = form.window();
    let prompt = window.add(body, Label::new(m::server_address()));
    let field = window.add(
        body,
        TextArea::field()
            .label(m::server_address())
            .placeholder(m::server_prompt())
            .max_bytes(LONGEST),
    );
    let error = window.add(
        body,
        Label::plain("")
            .color(rows::RED)
            .truncate(oscar_text::Truncate::End),
    );
    let _ = prompt;
    window.focus(field);
    let opened = form.open(ui).ok()?;
    if let Some(said) = at {
        ui.update(field, |field, cx| field.set_text(cx, said));
    }
    if let Some(window) = ui.dialog_window() {
        window.set_visible(error, false);
    }
    Some(Server {
        dialog: opened,
        field,
        error,
    })
}

impl Server {
    /// Which dialog this is, for [`oscar_ui::Ui::describe_dialog`] (1.13).
    pub fn id(&self) -> u32 {
        self.dialog.id()
    }

    /// The field, for a program or a test that needs to say what's in it.
    pub fn field(&self) -> Id<TextArea> {
        self.field
    }

    /// One event from the window it's over.
    pub fn handle<B: Backend>(&self, ui: &mut Ui<B>, event: &Event) -> Done {
        match self.dialog.handle(event) {
            None => Done::Held,
            // Connect. An address that looks like nothing is said so without asking
            // anything; the rest is tried, and the dialog waits for the answer (1.11).
            Some(Answer::Confirm) => {
                let words = ui
                    .get(self.field)
                    .map(|field| field.text())
                    .unwrap_or_default();
                match meant(&words) {
                    Some(address) => Done::Connect(address),
                    None => {
                        self.said(ui, ui.intl().format(&m::server_no_host()));
                        Done::Held
                    }
                }
            }
            Some(_) => {
                self.dialog.close(ui);
                Done::Closed
            }
        }
    }

    /// That the address answered: the dialog closes with it (1.11).
    pub fn close<B: Backend>(&self, ui: &mut Ui<B>) {
        self.dialog.close(ui);
    }

    /// That it didn't. The words are 1.11's, and the dialog stays open to be changed.
    pub fn refused<B: Backend>(&self, ui: &mut Ui<B>, why: &crate::request::Failure) {
        let words = rows::words(why, ui.intl());
        self.said(ui, words);
    }

    /// Says something under the field.
    fn said<B: Backend>(&self, ui: &mut Ui<B>, words: String) {
        ui.update(self.error, |line, _| line.set_plain(words));
        ui.set_visible(self.error, true);
        ui.update(self.field, |field, cx| field.select_all(cx));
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
