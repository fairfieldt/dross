//! The reply window (1.8): a child window, not modal, one per parent, opened beside the
//! thread and left there. What's in it when it's closed is kept as a draft; what's in it
//! when Send is used is asked for once, and not again until Send is used again.
//!
//! It is the same shape as the new post window, and shares nothing with it but the
//! reading of an answer: a reply answers a comment or a post, and a post answers nothing.

use crate::{m, request::MAX_REPLY, store::Draft};
use alloc::string::{String, ToString};
use oscar_intl::Msg;
use oscar_ui::{
    AnyId, Backend, Event, Id, Key, Ui,
    widgets::{Button, Column, Label, Row, TextArea},
};

/// What 1.8 says it is.
pub const WIDTH: u32 = 560;
pub const HEIGHT: u32 = 360;
/// The room the window spends around what's in it.
const ROOM: u32 = 12;

/// What a reply window is: what it answers, and who wrote that (the window is named for
/// them, because several are open at once and a person has to tell them apart).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parent {
    pub id: String,
    pub author: String,
}

/// What the window said back.
pub enum Done {
    /// Nothing yet.
    Held,
    /// Send was used, and this is what to ask for. The window stays exactly as it is
    /// until the answer says (1.8).
    Sending(String),
    /// The person stopped with it: Cancel, Escape, or the close box. What's in it is a
    /// draft now (1.8).
    Closed(String),
}

/// What a selection becomes when it's answered: quoted line by line, and a blank line
/// after so the answer starts on its own (1.8).
pub fn quoted(words: &str) -> String {
    if words.is_empty() {
        return String::new();
    }
    let mut said = String::with_capacity(words.len() + 3 * words.lines().count() + 1);
    for line in words.lines() {
        said.push_str("> ");
        said.push_str(line);
        said.push('\n');
    }
    said.push('\n');
    said
}

/// What an answer said about a send, kept until the window is next drawn: the answer
/// comes to the program, and the window is a window of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Said {
    /// It didn't work, in these words (1.8).
    Refused(String),
}

pub struct Window {
    parent: Parent,
    text: Id<TextArea>,
    error: Id<Label>,
    send: Id<Button>,
    sending: bool,
    closed: bool,
    said: Option<Said>,
}

impl Window {
    /// Builds it in a window the program has been given. `said` is what was being written
    /// here before (1.8); `quote` is text selected in the thread, which starts as the
    /// words being answered.
    pub fn build<B: Backend>(
        window: &mut Ui<B>,
        parent: &Parent,
        said: Option<&Draft>,
        quote: &str,
    ) -> Self {
        let column = window.add(window.root(), Column::new().padding(ROOM).gap(8));
        window.set_flex(column, 1);
        let text = window.add(
            column,
            TextArea::field()
                .label(m::reply_title(parent.author.clone()))
                .max_bytes(MAX_REPLY),
        );
        window.set_flex(text, 1);
        // What the words will be read as, said once, where it can be seen before it's
        // too late to change one's mind (1.8).
        let hint = window.add(
            column,
            Label::new(m::markdown_hint()).color(window.theme().detail_ink),
        );
        let _ = hint;
        let bar = window.add(column, Row::new().gap(8).at_end());
        // Said only when a send has failed (1.8).
        let error = window.add(bar, Label::plain(String::new()).color(crate::rows::RED));
        window.set_flex(error, 1);
        let cancel = window.add(bar, Button::new(m::cancel()).cancel());
        let send = window.add(bar, Button::new(m::send()));
        window.focus(text);
        let me = Self {
            parent: parent.clone(),
            text,
            error,
            send,
            sending: false,
            closed: false,
            said: None,
        };
        // A draft comes back as it was left; a selection comes back quoted (1.8).
        let words = said
            .map(|draft| draft.text.clone())
            .unwrap_or_else(|| quote.to_string());
        if !words.is_empty() {
            window.update(text, move |pane, cx| pane.set_text(cx, &words));
        }
        // Nothing to send yet, and nothing to say about a send that hasn't happened.
        window.set_enabled(send, false);
        window.set_visible(error, false);
        let _ = cancel;
        me
    }

    /// What this window answers.
    pub fn parent(&self) -> &Parent {
        &self.parent
    }

    /// The field and the Send button, for a program or a test that needs to use them.
    pub fn controls(&self) -> (Id<TextArea>, Id<Button>) {
        (self.text, self.send)
    }

    /// What's in it now.
    pub fn text<B: Backend>(&self, window: &Ui<B>) -> String {
        window
            .get(self.text)
            .map(|pane| pane.text())
            .unwrap_or_default()
    }

    /// One event from it (1.8).
    pub fn event<B: Backend>(&mut self, window: &mut Ui<B>, event: &Event) -> Done {
        match event {
            // Send is only there when there's something to send, and never while a send
            // is on its way (1.8).
            Event::Changed(at) if *at == AnyId::from(self.text) => {
                let words = self.text(window);
                window.set_enabled(self.send, !self.sending && !words.is_empty());
                Done::Held
            }
            Event::Activated(at) if *at == AnyId::from(self.send) => self.sending(window),
            // Super-Enter is Send, from anywhere in the window (1.8).
            Event::UnhandledKey {
                key: Key::Enter,
                mods,
            } if mods.shortcut() => self.sending(window),
            Event::CloseRequested
            | Event::Activated(_)
            | Event::UnhandledKey {
                key: Key::Escape, ..
            } => {
                self.closed = true;
                Done::Closed(self.text(window))
            }
            _ => Done::Held,
        }
    }

    /// Send was used, or Super-Enter: the words go as they are, the button says what
    /// it's doing, and the text is stopped being edited until there's an answer (1.8).
    fn sending<B: Backend>(&mut self, window: &mut Ui<B>) -> Done {
        if self.sending {
            return Done::Held;
        }
        let words = self.text(window);
        if words.is_empty() {
            return Done::Held;
        }
        self.sending = true;
        window.update(self.send, |button, _cx| button.set_message(m::sending()));
        window.set_enabled(self.send, false);
        window.update(self.text, |pane, _cx| pane.set_read_only(true));
        window.set_visible(self.error, false);
        Done::Sending(words)
    }

    /// An answer came about the send that was on its way. It says nothing to the window
    /// itself — that's another window's drawing — but what to say when it's next drawn.
    pub fn answered(&mut self, said: Said) {
        self.said = Some(said);
    }

    /// What to say to the window now, if anything (1.8).
    pub fn take_said(&mut self) -> Option<Said> {
        self.said.take()
    }

    /// The send didn't work: the window stays with the words as they were and says why
    /// above the buttons (1.8). Nothing is asked again by itself.
    pub fn refused<B: Backend>(&mut self, window: &mut Ui<B>, why: &str) {
        self.sending = false;
        window.update(self.text, |pane, _cx| pane.set_read_only(false));
        window.update(self.send, |button, _cx| button.set_message(m::send()));
        window.set_enabled(self.send, true);
        window.update(self.error, |line, _cx| line.set_plain(why));
        window.set_visible(self.error, true);
    }

    /// That it worked: the window's done with (1.8).
    pub fn finish(&mut self) {
        self.closed = true;
    }

    /// Whether the program can stop keeping this window.
    pub fn closed(&self) -> bool {
        self.closed
    }

    /// What the window is called by (1.8).
    pub fn title(&self) -> Msg {
        m::reply_title(self.parent.author.clone())
    }
}
