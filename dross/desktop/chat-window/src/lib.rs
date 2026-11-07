//! The chat window: a transcript, an input box, Oscar's buddy icon, a status line, and Clear and
//! Send. Enter sends; Page Up and Page Down scroll the transcript. The driver (`desktop/chat`)
//! does the networking and tells this about replies.
#![no_std]

extern crate alloc;

use alloc::{string::String, vec::Vec};
use oscar_text::Truncate;
use oscar_ui::{
    Backend, Cx, Event, Id, Input, Key, PaintCx, Proposal, Rect, Role, Semantics, Size, Ui, Widget,
    widgets::{Align, Button, Column, Frame, Label, Row, Scroll, TextArea},
};

include!(concat!(env!("OUT_DIR"), "/messages.rs"));

pub const WIDTH: u32 = 520;
pub const HEIGHT: u32 = 400;
/// The smallest size the user can make the window.
pub const MIN_WIDTH: u32 = 320;
pub const MIN_HEIGHT: u32 = 280;
/// The user's name in the transcript, and Oscar's (his green).
const YOU: u32 = 0xb0281e;
const OSCAR: u32 = 0x2f7a1f;
const MAX_INPUT: usize = 2000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Who {
    You,
    Oscar,
}

/// What the window asks of its driver.
#[derive(PartialEq, Eq, Debug)]
pub enum Request {
    Send(String),
    Reset,
}

/// Why a reply didn't arrive.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Failure {
    Unreachable,
    Other(String),
}

struct Entry {
    who: Who,
    group: Id<Column>,
    body: Id<Label>,
    text: String,
}

/// The window's state. The application's loop gives it each event from `Ui::wait`.
pub struct ChatWindow {
    transcript: Id<Column>,
    scroll: Id<Scroll>,
    input: Id<TextArea>,
    status: Id<Label>,
    clear: Id<Button>,
    send: Id<Button>,
    entries: Vec<Entry>,
    busy: bool,
    /// The status line says the server isn't up yet.
    waiting: bool,
    requests: Vec<Request>,
    pub closed: bool,
}

impl ChatWindow {
    pub fn build<B: Backend>(ui: &mut Ui<B>) -> Self {
        let root = ui.root();
        let body = ui.add(root, Column::new().padding(10));
        ui.set_flex(body, 1);

        let frame = ui.add(body, Frame::sunken());
        ui.set_flex(frame, 1);
        let scroll = ui.add(frame, Scroll::new().follow_end());
        let transcript = ui.add(scroll, Column::new().padding(4).gap(6));

        let compose = ui.add(body, Row::new().align(Align::Stretch));
        let input = ui.add(
            compose,
            TextArea::lines(4, 4)
                .input_options(oscar_ui::input::InputOptions {
                    action: oscar_ui::input::EnterAction::Send,
                    multiline: true,
                    ..Default::default()
                })
                .label(m::message())
                .submit_on_enter()
                .max_bytes(MAX_INPUT),
        );
        ui.set_flex(input, 1);
        let icon = ui.add(compose, Frame::sunken().color(ui.theme().panel).padding(4));
        ui.add(icon, BuddyIcon);

        let foot = ui.add(body, Row::new());
        let status = ui.add(foot, Label::plain("").truncate(Truncate::End));
        ui.set_flex(status, 1);
        let clear = ui.add(foot, Button::new(m::clear()));
        let send = ui.add(foot, Button::new(m::send()));
        ui.focus(input);
        Self {
            transcript,
            scroll,
            input,
            status,
            clear,
            send,
            entries: Vec::new(),
            busy: false,
            waiting: false,
            requests: Vec::new(),
            closed: false,
        }
    }

    /// The driver's work: messages to send, conversations to reset.
    pub fn take_requests(&mut self) -> Vec<Request> {
        core::mem::take(&mut self.requests)
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    /// Responds to one event from `Ui::wait`.
    pub fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, event: Event) {
        match event {
            Event::Submitted(id) if id == self.input => self.submit(ui),
            Event::Activated(id) if id == self.send => self.submit(ui),
            Event::Activated(id) if id == self.clear => self.clear(ui),
            Event::UnhandledKey {
                key: Key::PageUp, ..
            } => self.page(ui, -1),
            Event::UnhandledKey {
                key: Key::PageDown, ..
            } => self.page(ui, 1),
            // Typing always goes to the input box, wherever focus was left.
            Event::UnhandledKey {
                key: key @ Key::Character(_),
                mods,
            } => {
                ui.focus(self.input);
                ui.input(Input::Key { key, mods });
            }
            Event::CloseRequested => self.closed = true,
            _ => {}
        }
    }

    fn page<B: Backend>(&mut self, ui: &mut Ui<B>, pages: i32) {
        ui.update(self.scroll, |scroll, cx| scroll.page(cx, pages));
    }

    fn add_entry<B: Backend>(&mut self, ui: &mut Ui<B>, who: Who, text: &str) {
        let group = ui.add(self.transcript, Column::new().gap(0));
        let (name, color) = match who {
            Who::You => (m::you(), YOU),
            Who::Oscar => (m::oscar(), OSCAR),
        };
        ui.add(group, Label::new(name).color(color));
        let body = ui.add(group, Label::plain(text));
        self.entries.push(Entry {
            who,
            group,
            body,
            text: String::from(text),
        });
    }

    /// Sends `text` as if typed (an opening message).
    pub fn say<B: Backend>(&mut self, ui: &mut Ui<B>, text: &str) {
        ui.update(self.input, |input, cx| input.set_text(cx, text));
        self.submit(ui);
    }

    fn submit<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let text = ui.get(self.input).map(|i| i.text()).unwrap_or_default();
        let text = text.trim();
        if self.busy || text.is_empty() {
            return;
        }
        let text = String::from(text);
        ui.update(self.input, |input, cx| input.set_text(cx, ""));
        self.add_entry(ui, Who::You, &text);
        self.requests.push(Request::Send(text));
        self.set_busy(ui, true);
        ui.update(self.status, |status, _| status.set_message(m::typing()));
        ui.update(self.scroll, |scroll, cx| scroll.scroll_to(cx, u32::MAX));
    }

    fn set_busy<B: Backend>(&mut self, ui: &mut Ui<B>, busy: bool) {
        self.busy = busy;
        ui.set_enabled(self.send, !busy);
        ui.set_enabled(self.clear, !busy);
    }

    fn clear<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if self.busy {
            return;
        }
        for entry in self.entries.drain(..) {
            ui.remove(entry.group);
        }
        ui.update(self.status, |status, _| status.set_plain(""));
        self.requests.push(Request::Reset);
    }

    /// The server isn't up yet and the driver is still trying.
    pub fn waiting<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.waiting = true;
        ui.update(self.status, |status, _| status.set_message(m::waiting()));
    }

    /// Oscar's reply begins.
    pub fn reply_start<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if !self
            .entries
            .last()
            .is_some_and(|e| e.who == Who::Oscar && e.text.is_empty())
        {
            self.add_entry(ui, Who::Oscar, "");
        }
    }

    /// More of Oscar's reply (already plain text).
    pub fn reply_text<B: Backend>(&mut self, ui: &mut Ui<B>, text: &str) {
        if let Some(entry) = self.entries.last_mut().filter(|e| e.who == Who::Oscar) {
            entry.text.push_str(text);
            if core::mem::take(&mut self.waiting) {
                ui.update(self.status, |status, _| status.set_message(m::typing()));
            }
            ui.update(entry.body, |body, _| body.push_plain(text));
        }
    }

    pub fn reply_done<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.waiting = false;
        self.set_busy(ui, false);
        ui.update(self.status, |status, _| status.set_plain(""));
    }

    /// The reply failed: the reason goes on the status line, and the unanswered message is taken back.
    pub fn reply_failed<B: Backend>(&mut self, ui: &mut Ui<B>, failure: &Failure) {
        if let Some(entry) = self
            .entries
            .pop_if(|e| e.who == Who::Oscar && e.text.is_empty())
        {
            ui.remove(entry.group);
        }
        if let Some(entry) = self.entries.pop_if(|e| e.who == Who::You) {
            ui.remove(entry.group);
            if ui.get(self.input).is_some_and(|i| i.text().is_empty()) {
                ui.update(self.input, |input, cx| input.set_text(cx, &entry.text));
            }
        }
        self.set_busy(ui, false);
        let message = match failure {
            Failure::Unreachable => m::unreachable(),
            Failure::Other(why) => m::failed(why.as_str()),
        };
        ui.update(self.status, |status, _| status.set_message(message));
    }
}

/// Oscar's buddy icon, 48 pixels square: his can, the lid up, his eyes in the gap.
struct BuddyIcon;
impl Widget for BuddyIcon {
    fn measure(&mut self, _cx: &mut Cx, _proposal: Proposal) -> Size {
        Size {
            width: 48,
            height: 48,
        }
    }
    fn paint(&self, cx: &mut PaintCx) {
        const METAL: u32 = 0x8c949a;
        const DARK: u32 = 0x3c4246;
        const FUR: u32 = 0x5f9a32;
        let ink = cx.theme().ink;
        // Centered in whatever height the row gave it.
        let y = (cx.height() as i32 - 48) / 2;
        // Lid and handle, raised.
        cx.fill(Rect::new(2, y + 6, 44, 5), METAL);
        cx.fill(Rect::new(2, y + 10, 44, 1), DARK);
        cx.fill(Rect::new(18, y + 2, 12, 4), DARK);
        // Oscar between lid and can.
        cx.fill(Rect::new(6, y + 11, 36, 9), FUR);
        for x in [14, 26] {
            cx.fill(Rect::new(x, y + 12, 8, 7), 0xffffff);
            cx.fill(Rect::new(x + 3, y + 15, 3, 3), ink);
        }
        cx.fill(Rect::new(12, y + 11, 24, 1), DARK);
        // The can: rim, ribs, base.
        cx.fill(Rect::new(4, y + 20, 40, 26), METAL);
        cx.fill(Rect::new(3, y + 20, 42, 2), DARK);
        for x in (9..42).step_by(7) {
            cx.fill(Rect::new(x, y + 24, 2, 19), DARK);
        }
        cx.fill(Rect::new(5, y + 45, 38, 2), DARK);
    }
    fn semantics(&self) -> Semantics {
        Semantics {
            role: Role::Image,
            name: String::new(),
            value: String::new(),
        }
    }
}

/// A conversation in several scripts, for tests and the native check.
pub fn sample_conversation<B: Backend>(window: &mut ChatWindow, ui: &mut Ui<B>) {
    window.say(ui, "Hi Oscar, can you read this? مرحبا بالعالم");
    window.take_requests();
    window.reply_start(ui);
    window.reply_text(ui, "Scram! Sure I can read it. שלום עולם, नमस्ते, สวัสดี, ");
    window.reply_text(
        ui,
        "こんにちは世界。 And e\u{301}te\u{301} too. Now leave me in my can.",
    );
    window.reply_done(ui);
    window.say(ui, "هل تحب القمامة؟");
    window.take_requests();
    window.reply_start(ui);
    window.reply_text(ui, "نعم! I love trash.");
    window.reply_done(ui);
}

/// FNV-1a of a window's pixels, without the unused top byte.
pub fn hash(width: u32, height: u32, pixels: &[u32]) -> u64 {
    let mut value = 0xcbf29ce484222325u64;
    let mut feed = |byte: u8| {
        value ^= byte as u64;
        value = value.wrapping_mul(0x100000001b3);
    };
    for byte in width.to_le_bytes().into_iter().chain(height.to_le_bytes()) {
        feed(byte);
    }
    for pixel in pixels {
        for byte in (pixel & 0xffffff).to_le_bytes() {
            feed(byte);
        }
    }
    value
}
