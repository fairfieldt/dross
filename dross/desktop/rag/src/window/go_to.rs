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
    Answer, Backend, Dialog, Event, Id, OpenDialog, Ui,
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

/// The dialog, while it's open.
pub struct GoTo {
    dialog: OpenDialog,
    field: Id<TextArea>,
    /// The words for a name that isn't one, shown where the field is (1.9).
    error: Id<Label>,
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
    let window = form.window();
    let prompt = window.add(body, Label::new(m::go_to_prompt()));
    let field = window.add(
        body,
        TextArea::field()
            .label(m::go_to_prompt())
            .max_bytes(LONGEST),
    );
    let error = window.add(body, Label::new(m::no_such_group()).color(RED));
    let _ = prompt;
    window.focus(field);
    let opened = form.open(ui).ok()?;
    // The words for a name that isn't one are said only when one has been asked for.
    if let Some(window) = ui.dialog_window() {
        window.set_visible(error, false);
    }
    Some(GoTo {
        dialog: opened,
        field,
        error,
    })
}

impl GoTo {
    /// Which dialog this is, for [`oscar_ui::Ui::describe_dialog`] (1.13).
    pub fn id(&self) -> u32 {
        self.dialog.id()
    }

    /// The field, for a program or a test that needs to say what's in it (1.9).
    pub fn field(&self) -> Id<TextArea> {
        self.field
    }

    /// One event from the window it's over.
    pub fn handle<B: Backend>(&self, ui: &mut Ui<B>, event: &Event) -> Done {
        match self.dialog.handle(event) {
            // Still typing, or a key the field itself wants.
            None => Done::Held,
            // Go, or Enter (1.9). A name Reddit doesn't have is said, and the dialog
            // stays open with the words still in it to be corrected.
            Some(Answer::Confirm) => {
                let words = ui
                    .get(self.field)
                    .map(|field| field.text())
                    .unwrap_or_default();
                match meant(&words) {
                    Some(place) => {
                        self.dialog.close(ui);
                        Done::Went(place)
                    }
                    None => {
                        ui.set_visible(self.error, true);
                        // All of it, so that typing replaces what was wrong.
                        ui.update(self.field, |field, cx| field.select_all(cx));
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
}
