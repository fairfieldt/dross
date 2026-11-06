//! The strip across the top of the window when the server can't be reached or won't say: PARITY.md section 2.1. It says so
//! in plain words, and whether what's showing is what was saved, and offers to try again. What went wrong, as the machine
//! put it, is its tooltip. Something that failed once, such as an archive, says so on the status line instead.
use alloc::string::{String, ToString};
use crate::m;
use oscar_ui::{
    AnyId, Backend, Id, Msg, Ui,
    widgets::{Align, Button, Column, Frame, Label, Row},
};

/// A pale yellow, as a note is.
const STRIP: u32 = 0xfff3c4;

pub(super) struct Strip {
    frame: Id<Frame>,
    words: Id<Label>,
    saved: Id<Label>,
    retry: Id<Button>,
    dismiss: Id<Button>,
    /// The user has seen it, and it stays away until something has worked again.
    dismissed: bool,
}

impl Strip {
    pub(super) fn build<B: Backend>(ui: &mut Ui<B>, parent: Id<Column>) -> Self {
        let frame = ui.add(parent, Frame::raised().color(STRIP).padding(4));
        let row = ui.add(frame, Row::new().gap(6).align(Align::Center));
        let words = ui.add(row, Label::plain(""));
        let saved = ui.add(row, Label::new(m::strip_saved()));
        let room = ui.add(row, Column::new());
        ui.set_flex(room, 1);
        let retry = ui.add(row, Button::new(m::strip_retry()));
        let dismiss = ui.add(row, Button::new(m::strip_dismiss()));
        ui.set_visible(frame, false);
        Self { frame, words, saved, retry, dismiss, dismissed: false }
    }

    /// Says something's wrong. `why` is the machine's words, and `saved` that there's something showing from before.
    pub(super) fn show<B: Backend>(&mut self, ui: &mut Ui<B>, words: Msg, why: &str, saved: bool) {
        if self.dismissed {
            return;
        }
        let tip = why.to_string();
        ui.update(self.words, |label, _| {
            label.set_message(words);
            label.set_tooltip(tip);
        });
        ui.set_visible(self.saved, saved);
        ui.set_visible(self.frame, true);
    }

    /// Something has worked, or is about to be tried again. If it fails again, that's news.
    pub(super) fn clear<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.dismissed = false;
        ui.set_visible(self.frame, false);
        ui.update(self.words, |label, _| label.set_tooltip(String::new()));
    }

    pub(super) fn retry_id(&self) -> AnyId {
        self.retry.into()
    }

    /// Whether this was its dismiss button.
    pub(super) fn dismissed<B: Backend>(&mut self, ui: &mut Ui<B>, id: AnyId) -> bool {
        if id != self.dismiss {
            return false;
        }
        self.dismissed = true;
        ui.set_visible(self.frame, false);
        true
    }
}
