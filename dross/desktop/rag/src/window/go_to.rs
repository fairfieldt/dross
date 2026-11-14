//! Go to Group (1.9): one field, and the two buttons.
//!
//! What it takes is what a person has in front of them: a name they know, a name with its
//! `r/` on the front, a group made of groups, someone's user name, or an address copied
//! from somewhere else. A name Reddit doesn't have is said in the dialog, which stays
//! open so the words can be corrected — the window doesn't move and nothing is lost.

use super::Place;
use crate::{
    api, m,
    model::Target,
    reddit::{self, Link},
    rows::RED,
};
use alloc::{string::String, string::ToString};
use oscar_ui::{
    Answer, Backend, Container, Dialog, Event, Id, OpenDialog, Ui,
    widgets::{Label, TextArea},
};

/// What a group's or a person's name can be as long as, which is what the field holds
/// (2.2's own bound is on the address, and a `+` group is longer than one name).
const LONGEST: usize = 8 * 64;

/// The place a person is asking for, or nothing when the words aren't one (1.9).
pub fn meant(words: &str) -> Option<Place> {
    let words = words.trim();
    if words.is_empty() {
        return None;
    }
    // An address first, since it's the only one of these that can name a post, and says
    // so itself. What isn't an address comes back as the address it is, and is read the
    // other way below.
    match reddit::link(&addressed(words)) {
        Link::Post { group, link, .. } => return Some(Place::Thread { group, link }),
        Link::Group(name) => return Some(Place::List(Target::Group(name).view())),
        Link::User(name) => return Some(Place::List(Target::User(name).view())),
        _ => {}
    }
    // Then what someone types when they know the name.
    let words = words.trim_matches('/');
    let person =
        |name: &str| api::user_ok(name).map(|_| Place::List(Target::User(name.to_string()).view()));
    if let Some(name) = words
        .strip_prefix("u/")
        .or_else(|| words.strip_prefix("user/"))
    {
        return person(name.trim_matches('/'));
    }
    group(words.strip_prefix("r/").unwrap_or(words))
}

/// A group name: one name, or several joined by `+` (1.4). What isn't one of those is
/// nothing, and the dialog says so.
fn group(name: &str) -> Option<Place> {
    let name = name.trim_matches('/');
    api::group_ok(name).map(|_| Place::List(Target::Group(name.to_string()).view()))
}

/// What a paste looks like when it lost its scheme: `reddit.com/r/rust` is Reddit's own
/// address with one less thing on the front, and people copy it that way.
fn addressed(words: &str) -> String {
    let lower = words.to_ascii_lowercase();
    let host = lower.split('/').next().unwrap_or_default();
    let reddit = host == "reddit.com" || host.ends_with(".reddit.com");
    if reddit && !lower.contains("://") {
        return alloc::format!("https://{words}");
    }
    words.to_string()
}

/// A dialog's field, for a program or a test that needs to say what's in it.
pub type Field = Id<TextArea>;

/// The field and the words for a name that isn't one, built into whatever is holding them:
/// the body of a dialog on a desktop window, a page of the window on a phone (1.13). Both
/// are the same asking, so it is written once: what differs is where the controls go and
/// what closes them.
pub struct Form {
    field: Id<TextArea>,
    /// The words for a name that isn't one, shown where the field is (1.9).
    error: Id<Label>,
}

impl Form {
    /// Asks for a group, inside `at`.
    pub fn build<B: Backend, C: Container>(ui: &mut Ui<B>, at: Id<C>) -> Self {
        let prompt = ui.add(at, Label::new(m::go_to_prompt()));
        let field = ui.add(
            at,
            TextArea::field()
                .label(m::go_to_prompt())
                .max_bytes(LONGEST)
                .submit_on_enter(),
        );
        let error = ui.add(at, Label::new(m::no_such_group()).color(RED));
        let _ = prompt;
        ui.set_visible(error, false);
        Self { field, error }
    }

    /// The field, for a program or a test that needs to say what's in it (1.9).
    pub fn field(&self) -> Field {
        self.field
    }

    /// Go, or Enter (1.9). A name that isn't one is said here, and nothing is asked: the
    /// caller leaves the words where they are, all of them selected so that typing replaces
    /// what was wrong.
    pub fn asked<B: Backend>(&self, ui: &mut Ui<B>) -> Option<Place> {
        let words = ui
            .get(self.field)
            .map(|field| field.text())
            .unwrap_or_default();
        match meant(&words) {
            Some(at) => Some(at),
            None => {
                ui.set_visible(self.error, true);
                ui.update(self.field, |field, cx| field.select_all(cx));
                None
            }
        }
    }
}

/// The dialog, while it's open.
pub struct GoTo {
    dialog: OpenDialog,
    form: Form,
}

/// What using it did.
pub enum Done {
    /// Nothing, or a name that isn't one — which it says for itself and stays open.
    Held,
    /// Cancel, Escape, or the close box.
    Closed,
    /// A place to open.
    Went(Place),
}

/// Opens it over this window. `None` when the window server has no room for it, which
/// leaves the window where it was.
/// Go to Group (1.9). `thumb` is how tall its buttons are asked to be — a phone's are
/// targets a thumb lands in, and a desktop's are however tall they come out (1.13).
pub fn open<B: Backend>(ui: &mut Ui<B>, thumb: u32) -> Option<GoTo> {
    let mut form = Dialog::new(ui, m::go_to_title()).confirm(m::go_to_go());
    if thumb > 0 {
        form = form.button_least(thumb);
    }
    let body = form.body();
    let form2 = Form::build(form.window(), body);
    form.window().focus(form2.field);
    let opened = form.open(ui).ok()?;
    Some(GoTo {
        dialog: opened,
        form: form2,
    })
}

impl GoTo {
    /// Which dialog this is, for [`oscar_ui::Ui::describe_dialog`] (1.13).
    pub fn id(&self) -> u32 {
        self.dialog.id()
    }

    /// The field, for a program or a test that needs to say what's in it (1.9).
    pub fn field(&self) -> Field {
        self.form.field
    }

    /// One event from the window it's over.
    pub fn handle<B: Backend>(&self, ui: &mut Ui<B>, event: &Event) -> Done {
        // Enter in the field is Go, the same as its button (1.9) — the field asks for
        // Enter for itself, so this is where it becomes the answer.
        if matches!(event, Event::Submitted(at) if *at == self.form.field) {
            return self.went(ui);
        }
        match self.dialog.handle(event) {
            // Still typing, or a key the field itself wants.
            None => Done::Held,
            // Go, or Enter (1.9). A name Reddit doesn't have is said, and the dialog
            // stays open with the words still in it to be corrected.
            Some(Answer::Confirm) => self.went(ui),
            Some(_) => {
                self.dialog.close(ui);
                Done::Closed
            }
        }
    }

    /// Go was used: a place, or the words said and the dialog left open (1.9).
    fn went<B: Backend>(&self, ui: &mut Ui<B>) -> Done {
        match self.form.asked(ui) {
            Some(place) => {
                self.dialog.close(ui);
                Done::Went(place)
            }
            None => Done::Held,
        }
    }
}
