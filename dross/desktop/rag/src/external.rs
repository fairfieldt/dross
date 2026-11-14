//! What happens to an address Rag can't show (1.7): a small dialog that says the whole
//! address, so it can be copied and read somewhere else. dross has no browser to send a link
//! to yet, which is why this is what there is (1.12).
//!
//! It says the address and never the words the link was written with, so that a link can't
//! lie about where it leads.

use crate::m;
use alloc::string::String;
use oscar_ui::{Answer, AnyId, Backend, Dialog, Event, Id, OpenDialog, Ui, widgets::TextArea};

/// The dialog, while it's open.
pub struct Link {
    dialog: OpenDialog,
    /// What it shows, and what Copy copies. Kept here because the field is read-only, so
    /// what's in it is this and nothing else.
    address: String,
    field: Id<TextArea>,
    copy: AnyId,
}

/// Opens it over this window, showing `address`. `None` if the window server has no room for
/// it, which leaves the link un-followed and nothing else changed.
/// The Link dialog (1.7). `thumb` is how tall its buttons are asked to be, as the other
/// dialogs' are (1.13).
pub fn show<B: Backend>(ui: &mut Ui<B>, address: &str, thumb: u32) -> Option<Link> {
    let mut form = Dialog::new(ui, m::link())
        .other(m::copy())
        .dismiss(m::close());
    if thumb > 0 {
        form = form.button_least(thumb);
    }
    let body = form.body();
    let field = form.window().add(
        body,
        TextArea::field().read_only().max_bytes(address.len() + 1),
    );
    form.window().focus(field);
    let opened = form.open(ui).ok()?;
    let said = String::from(address);
    ui.update(field, |field, cx| {
        field.set_text(cx, address);
        // The whole of it, so that one key copies it or one click moves into it (1.7).
        field.select_all(cx);
    });
    // The one button it was given beside its two answers.
    let copy = AnyId::from(
        *opened
            .others()
            .first()
            .expect("the dialog has its Copy button"),
    );
    Some(Link {
        dialog: opened,
        address: said,
        field,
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
        self.field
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
                let said = self.address.clone();
                ui.update(self.field, |_, cx| cx.set_clipboard(&said));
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
