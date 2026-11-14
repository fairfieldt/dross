//! Asking the user something, in a window over this one that holds its input until it closes.
//!
//! An [`Alert`] is a question with buttons. A [`Dialog`] is a form: the program fills it with any controls. Each is sized
//! to what's in it, up to a limit and the screen, and scrolls if it's still too tall. Nothing here waits for the user or
//! calls back. The program's loop goes on as before, serving whatever else it does: the window's `Ui::wait` runs what's
//! open over it, and the program takes each event to [`OpenDialog::handle`] for the answer.
//!
//! ```ignore
//! // Asking.
//! self.replacing = Alert::new(m::replace_title(), m::replace_prompt(name))
//!     .destructive(m::replace())
//!     .open(ui)
//!     .ok();
//! // In the loop, with each event from `ui.wait`.
//! if let Some(alert) = &self.replacing
//!     && let Some(answer) = alert.handle(&event)
//! {
//!     self.replacing = None;
//!     if answer == Answer::Confirm {
//!         self.write(ui);
//!     }
//! }
//! ```
//!
//! A form is filled first, and stays open until the program closes it, so that it can read what's in it and refuse it.
//! Its controls are reached through the window it's over, and their events come from that window's `Ui::wait`.
//!
//! ```ignore
//! let mut form = Dialog::new(ui, m::new_note()).confirm(m::add());
//! let body = form.body();
//! let text = form.window().add(body, TextArea::field().label(m::note()));
//! form.window().focus(text);
//! self.note = form.open(ui).ok().map(|dialog| (dialog, text));
//!
//! if let Some((dialog, text)) = &self.note {
//!     match dialog.handle(&event) {
//!         Some(Answer::Confirm) => {
//!             let words = ui.get(*text).map_or(String::new(), |field| field.text());
//!             dialog.close(ui);
//!             self.note = None;
//!             self.send(words);
//!         }
//!         Some(_) => {
//!             dialog.close(ui);
//!             self.note = None;
//!         }
//!         None => {}
//!     }
//! }
//! ```
//!
//! The user's focus in the window underneath stays where it was, and is back there when this closes. Buttons come in the
//! standard order, the one that goes ahead last in reading direction: Enter uses it, Escape and the window's close box
//! cancel. A window with other work to do at the same time, like a file window or a tool beside a document, is
//! [`Ui::open_child`](crate::Ui::open_child) and [`AnyWindow`](crate::AnyWindow).
use crate::{
    AnyId, Backend, BackendError, Event, Headless, Id, Msg, Relation, Ui, m,
    widgets::{Button, Column, Label, Row},
};
use alloc::{vec, vec::Vec};
use oscar_desktop::server::{MIN_HEIGHT, MIN_WIDTH};

/// How far in from the window's edge everything is.
const PADDING: u32 = 12;
const GAP: u32 = 12;
/// A window narrower than this looks like a mistake, however little it says.
const LEAST_WIDTH: u32 = 240;
/// A dialog's size unless it says otherwise. Past this it wraps and scrolls.
const MOST_WIDTH: u32 = 560;
const MOST_HEIGHT: u32 = 480;
/// Sentences wrap sooner than forms need to.
const ALERT_WIDTH: u32 = 420;

/// Which button was used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The button that goes ahead, or a window's only button.
    Confirm,
    /// The cancel button, Escape or the window's close box.
    Cancel,
    /// One of the others, by the order they were added.
    Other(usize),
}

/// Which buttons to have.
struct Buttons {
    /// The button that goes ahead, and whether Enter uses it.
    confirm: Option<(Msg, bool)>,
    others: Vec<Msg>,
    /// What the only button says, if there's no choice to make and it doesn't say OK.
    dismiss: Option<Msg>,
}
impl Buttons {
    fn new() -> Self {
        Self {
            confirm: None,
            others: Vec::new(),
            dismiss: None,
        }
    }

    /// Adds them to a row in reading order, the one that goes ahead last. Returns it and the cancel button, which are
    /// the same if it's alone, and the others, and which Enter uses.
    fn add(
        self,
        window: &mut Ui<Headless>,
        row: Id<Row>,
    ) -> (Id<Button>, Id<Button>, Vec<Id<Button>>, Id<Button>) {
        let others = self
            .others
            .into_iter()
            .map(|label| window.add(row, Button::new(label)))
            .collect();
        let Some((label, enter)) = self.confirm else {
            let label = self.dismiss.unwrap_or_else(m::ok);
            let only = window.add(row, Button::new(label).default().cancel());
            return (only, only, others, only);
        };
        let cancel = if enter {
            Button::new(m::cancel()).cancel()
        } else {
            Button::new(m::cancel()).default().cancel()
        };
        let cancel = window.add(row, cancel);
        let confirm = if enter {
            Button::new(label).default()
        } else {
            Button::new(label)
        };
        let confirm = window.add(row, confirm);
        (
            confirm,
            cancel,
            others,
            if enter { confirm } else { cancel },
        )
    }
}

macro_rules! button_choices {
    () => {
        /// A button that goes ahead, which Enter uses. There's a Cancel button with it.
        pub fn confirm(mut self, label: Msg) -> Self {
            self.buttons.confirm = Some((label, true));
            self
        }
        /// A button that goes ahead with something that can't be undone. There's a Cancel button with it, which Enter uses.
        pub fn destructive(mut self, label: Msg) -> Self {
            self.buttons.confirm = Some((label, false));
            self
        }
        /// Another button, before the rest.
        pub fn other(mut self, label: Msg) -> Self {
            self.buttons.others.push(label);
            self
        }
        /// Says this on the only button, instead of OK, when there's no choice to make.
        pub fn dismiss(mut self, label: Msg) -> Self {
            self.buttons.dismiss = Some(label);
            self
        }
    };
}

/// A form, not open yet: fill it, then [`open`](Dialog::open) it over a window. With no choice of buttons, it has an OK.
pub struct Dialog {
    window: Ui<Headless>,
    column: Id<Column>,
    body: Id<Column>,
    title: Msg,
    buttons: Buttons,
    most: (u32, u32),
    /// How tall its buttons are asked to be, 0 for however tall they come out. A thumb
    /// needs more room than a mouse pointer does.
    button_least: u32,
    closes_itself: bool,
}

impl Dialog {
    /// A form with this title, with the fonts and languages of the window it's for.
    pub fn new<B: Backend>(parent: &Ui<B>, title: Msg) -> Self {
        let mut window = parent
            .draft(MOST_WIDTH, MOST_HEIGHT)
            .expect("a window of a fixed size");
        let column = window.add(window.root(), Column::new().padding(PADDING).gap(GAP));
        window.set_flex(column, 1);
        let body = window.add(column, Column::new());
        window.set_flex(body, 1);
        Self {
            window,
            column,
            body,
            title,
            buttons: Buttons::new(),
            most: (MOST_WIDTH, MOST_HEIGHT),
            button_least: 0,
            closes_itself: false,
        }
    }

    /// Where to add its controls and to give them focus. They keep working through the handles it gives once it's open.
    pub fn window(&mut self) -> &mut Ui<Headless> {
        &mut self.window
    }

    /// The column to add controls to.
    pub fn body(&self) -> Id<Column> {
        self.body
    }

    /// Lets it grow to this logical size, as a large picture needs, or stops it sooner.
    pub fn max_size(mut self, width: u32, height: u32) -> Self {
        self.most = (width, height);
        self
    }

    /// Asks its buttons to be at least this tall, as a list can be asked for its rows. A
    /// form a thumb will answer wants targets a thumb lands in; the height is asked for
    /// before the form is sized, so the form is tall enough for them. A button taller than
    /// this is left as tall as it is.
    pub fn button_least(mut self, height: u32) -> Self {
        self.button_least = height;
        self
    }

    button_choices!();

    /// Opens it over this window, which takes no input until it closes. It stays until [`OpenDialog::close`]. Fails if
    /// the window server has no room for it, and nothing has been asked.
    pub fn open<B: Backend>(self, parent: &mut Ui<B>) -> Result<OpenDialog, BackendError> {
        let Self {
            mut window,
            column,
            body,
            title,
            buttons,
            most,
            button_least,
            closes_itself,
        } = self;
        let row = window.add(column, Row::new().at_end());
        let (confirm, cancel, others, first) = buttons.add(&mut window, row);
        if button_least > 0 {
            for at in others
                .iter()
                .copied()
                .map(AnyId::from)
                .chain([confirm.into(), cancel.into()])
            {
                window.set_min_size(at, 0, button_least);
            }
        }
        let least = LEAST_WIDTH.min(most.0);
        // How wide and tall it may be is what the program said and what the screen lets it:
        // `open_child` below takes the size the window server will actually give, and a form
        // taller than that is scrolled to below. A form is not bounded by the window it is
        // over: a big form opened from a small window is a thing people do, and the server
        // places it on the screen rather than inside the window.
        let width = window.natural_width().clamp(least, most.0).max(MIN_WIDTH);
        let height = window.height_at(width).min(most.1).max(MIN_HEIGHT);
        let scale = window.scale();
        let title = parent.title_of(&title);
        let (backend, width, height) =
            parent
                .backend()
                .open_child(width * scale, height * scale, &title, Relation::Modal)?;
        let mut window = window.fitted(backend, width, height)?;
        // What the screen or the limit took off the bottom can be scrolled to.
        if window.height_at(width / scale) > height / scale {
            window.scroll_around(body.into());
        }
        if !window.has_focus() {
            window.focus(first);
        }
        // Its first frame is what the user should see first.
        window.frame()?;
        parent.next_dialog += 1;
        let id = parent.next_dialog;
        let mut every: Vec<AnyId> = vec![confirm.into(), cancel.into()];
        every.extend(others.iter().map(|id: &Id<Button>| AnyId::from(*id)));
        parent.dialogs.push(Held {
            id,
            window,
            cancel: cancel.into(),
            buttons: every,
            closes_itself,
        });
        Ok(OpenDialog {
            id,
            confirm,
            cancel,
            others,
        })
    }
}

/// A question with buttons. With no choice of buttons, it has an OK.
pub struct Alert {
    title: Msg,
    message: Msg,
    detail: Option<Msg>,
    buttons: Buttons,
}

impl Alert {
    /// The window's title, and what it says.
    pub fn new(title: Msg, message: Msg) -> Self {
        Self {
            title,
            message,
            detail: None,
            buttons: Buttons::new(),
        }
    }

    /// More to say, below the message.
    pub fn detail(mut self, detail: Msg) -> Self {
        self.detail = Some(detail);
        self
    }

    button_choices!();

    /// Opens it over this window, which takes no input until it closes. It closes when answered. Fails if the window
    /// server has no room for it, and nothing has been asked.
    pub fn open<B: Backend>(self, parent: &mut Ui<B>) -> Result<OpenDialog, BackendError> {
        let mut dialog = Dialog::new(parent, self.title);
        dialog.buttons = self.buttons;
        dialog.most.0 = ALERT_WIDTH;
        dialog.closes_itself = true;
        let body = dialog.body;
        dialog.window.add(body, Label::new(self.message));
        if let Some(detail) = self.detail {
            dialog.window.add(body, Label::new(detail));
        }
        dialog.open(parent)
    }
}

/// A dialog or alert that's open. A handle: its window belongs to the window it's over, and closes with it.
#[derive(Clone, Debug)]
pub struct OpenDialog {
    id: u32,
    confirm: Id<Button>,
    cancel: Id<Button>,
    others: Vec<Id<Button>>,
}

impl OpenDialog {
    /// Which one this is, for [`Ui::describe_dialog`] — what's in it, and where.
    pub fn id(&self) -> u32 {
        self.id
    }

    /// Takes an event from the window it's over, and says which button was used, if one was.
    pub fn handle(&self, event: &Event) -> Option<Answer> {
        let Event::Activated(id) = *event else {
            return None;
        };
        if id == self.confirm {
            Some(Answer::Confirm)
        } else if id == self.cancel {
            Some(Answer::Cancel)
        } else {
            self.others
                .iter()
                .position(|other| id == *other)
                .map(Answer::Other)
        }
    }

    /// The buttons beside the two it answers with, in reading order. A program that gives one
    /// of them a key of its own, or a test that wants to use one, needs to know which it is.
    pub fn others(&self) -> &[Id<Button>] {
        &self.others
    }

    /// Closes it. The window under it gets its input back. Closing what's closed does nothing.
    pub fn close<B: Backend>(&self, parent: &mut Ui<B>) {
        parent.dialogs.retain(|held| held.id != self.id);
    }
}

/// A dialog's window, kept by the window it's over.
pub(crate) struct Held<B: Backend> {
    pub(crate) id: u32,
    pub(crate) window: Ui<B>,
    pub(crate) cancel: AnyId,
    pub(crate) buttons: Vec<AnyId>,
    pub(crate) closes_itself: bool,
}
