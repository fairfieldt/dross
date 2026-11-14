//! What happens to an address Rag can't show (1.7): a small dialog that says the whole
//! address, so it can be copied and read somewhere else. dross has no browser to send a link
//! to yet, which is why this is what there is (1.12).
//!
//! It says the address and never the words the link was written with, so that a link can't
//! lie about where it leads.

use crate::m;
use alloc::string::String;
use oscar_ui::{
    Answer, AnyId, Backend, Container, Dialog, Event, Id, OpenDialog, Ui, widgets::TextArea,
};

/// The address, said into whatever is holding it: the body of a dialog on a desktop window,
/// a page of the window on a phone (1.13). It is read-only and all of it is selected, so
/// that one key copies it or one click moves into it (1.7) — and it says the address and
/// never the words the link was written with, so a link can't lie about where it leads.
pub struct Form {
    address: String,
    field: Id<TextArea>,
}

impl Form {
    /// The field for an address, inside `at`. Empty until `shown_with` says it.
    pub fn build<B: Backend, C: Container>(ui: &mut Ui<B>, at: Id<C>) -> Self {
        let field = ui.add(at, TextArea::field().read_only().max_bytes(LONGEST));
        Self {
            address: String::new(),
            field,
        }
    }

    /// The field the address is in. What's in it is what Copy copies, which is why a
    /// program can check what it shows (1.7).
    pub fn field(&self) -> Id<TextArea> {
        self.field
    }

    /// Says the address, all of it selected (1.7).
    pub fn shown_with<B: Backend>(&mut self, ui: &mut Ui<B>, address: &str) {
        self.address = String::from(address);
        ui.update(self.field, |field, cx| {
            field.set_text(cx, address);
            field.select_all(cx);
        });
    }

    /// Copy (1.7): the address goes to the clipboard and stays where it is, because the
    /// address is what was asked for and should still be there to look at afterwards.
    pub fn copied<B: Backend>(&self, ui: &mut Ui<B>) {
        let said = self.address.clone();
        ui.update(self.field, |_, cx| cx.set_clipboard(&said));
    }
}

/// How long an address can be said at all. What a person can copy from one screen is well
/// inside this; it is a limit on the field, not a promise about what qoi would return.
const LONGEST: usize = 4096;

/// The dialog, while it's open.
pub struct Link {
    dialog: OpenDialog,
    form: Form,
    copy: AnyId,
}

/// Opens it over this window, showing `address`. `None` if the window server has no room for
/// it, which leaves the link un-followed and nothing else changed.
/// The Link dialog (1.7), as a dialog over this window. On a phone the address is a page of
/// the window (1.13), so this is what a desktop window opens.
pub fn show<B: Backend>(ui: &mut Ui<B>, address: &str) -> Option<Link> {
    let mut form = Dialog::new(ui, m::link())
        .other(m::copy())
        .dismiss(m::close());
    let body = form.body();
    let mut asked = Form::build(form.window(), body);
    form.window().focus(asked.field);
    let opened = form.open(ui).ok()?;
    asked.shown_with(ui, address);
    // The one button it was given beside its two answers.
    let copy = AnyId::from(
        *opened
            .others()
            .first()
            .expect("the dialog has its Copy button"),
    );
    Some(Link {
        dialog: opened,
        form: asked,
        copy,
    })
}

impl Link {
    /// Which dialog this is, for [`Ui::describe_dialog`] — what a window can see of it.
    pub fn id(&self) -> u32 {
        self.dialog.id()
    }

    /// The field the address is in, while the dialog is open. What's in it is what Copy
    /// copies, which is why a program can check what it shows (1.7).
    pub fn field(&self) -> Id<TextArea> {
        self.form.field
    }

    /// The Copy button, for a window that wants to say it was used.
    pub fn copy(&self) -> AnyId {
        self.copy
    }

    /// One event from the window it's over. Says whether the dialog is still open.
    pub fn handle<B: Backend>(&self, ui: &mut Ui<B>, event: &Event) -> bool {
        match self.dialog.handle(event) {
            // Copy. The dialog stays: the address is what was asked for, and it should still
            // be there to look at afterwards.
            Some(Answer::Other(_)) => {
                self.form.copied(ui);
                true
            }
            // Close, Escape, or the close box.
            Some(_) => {
                self.dialog.close(ui);
                false
            }
            None => true,
        }
    }
}
