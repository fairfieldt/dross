//! The GPS window: one button to start and stop the receiver, and how it is doing while it runs: satellites in
//! view, satellites heard, the best signal and whether there is a fix. It has no position to show: the location
//! service's control protocol carries none. The program asks the service; this is the window alone.
#![no_std]

extern crate alloc;

use alloc::format;
use oscar_location_control::{State, Status};
use oscar_ui::{
    Backend, Event, Id, Ui,
    widgets::{Button, Column, Label, Row},
};

include!(concat!(env!("OUT_DIR"), "/messages.rs"));

pub const WIDTH: u32 = 340;
pub const HEIGHT: u32 = 300;
/// The least the button and each row are high: a finger's, as the touch shell's targets are. A mouse loses nothing.
pub const ROW: u32 = 44;
/// How often the program asks the service while a session runs, in milliseconds.
pub const ASK_MS: u64 = 1000;

/// What the window asks its program to ask the service.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    Start,
    Stop,
}

pub struct Gps {
    button: Id<Button>,
    note: Id<Label>,
    in_view: Id<Label>,
    heard: Id<Label>,
    best: Id<Label>,
    fix: Id<Label>,
    running: bool,
    pub closed: bool,
}

impl Gps {
    pub fn build<B: Backend>(ui: &mut Ui<B>) -> Self {
        let root = ui.root();
        let body = ui.add(root, Column::new().padding(12).gap(4));
        ui.set_flex(body, 1);
        let button = ui.add(body, Button::new(m::start()).default());
        ui.set_min_size(button, 0, ROW);
        let note = ui.add(body, Label::plain(""));
        ui.set_min_size(note, 0, 24);
        let mut row = |name| {
            let row = ui.add(body, Row::new().gap(8).rule_top());
            ui.set_min_size(row, 0, ROW);
            let label = ui.add(row, Label::new(name));
            ui.set_flex(label, 1);
            ui.add(row, Label::plain(""))
        };
        let in_view = row(m::in_view());
        let heard = row(m::heard());
        let best = row(m::best());
        let fix = row(m::fix());
        ui.focus(button);
        let mut gps = Self { button, note, in_view, heard, best, fix, running: false, closed: false };
        gps.show(ui, Some(Status::default()));
        gps
    }

    /// Whether a session is running, as last heard: the program asks again every `ASK_MS` while it is.
    pub fn running(&self) -> bool {
        self.running
    }

    /// Shows what the service said. `None` is no service, or one that has stopped answering.
    pub fn show<B: Backend>(&mut self, ui: &mut Ui<B>, status: Option<Status>) {
        let Some(status) = status else {
            self.running = false;
            ui.set_enabled(self.button, false);
            ui.update(self.button, |button, _| button.set_message(m::start()));
            ui.update(self.note, |note, _| note.set_message(m::unavailable()));
            for value in [self.in_view, self.heard, self.best, self.fix] {
                ui.update(value, |label, _| label.set_plain(""));
            }
            return;
        };
        self.running = matches!(status.state, State::Starting | State::Searching | State::Fix);
        ui.set_enabled(self.button, true);
        ui.update(self.button, |button, _| button.set_message(if self.running { m::stop() } else { m::start() }));
        ui.update(self.note, |note, _| match status.state {
            State::Starting => note.set_message(m::starting()),
            State::Searching => note.set_message(m::searching()),
            State::Failed => note.set_message(m::failed()),
            State::Fix => match status.first_fix_ms {
                Some(ms) if ms < 1000 => note.set_message(m::first_fix_ms(i64::from(ms))),
                Some(ms) => note.set_message(m::first_fix_s((i64::from(ms) + 500) / 1000)),
                None => note.set_plain(""),
            },
            State::Off => note.set_plain(""),
        });
        // A session that has ended, or failed, keeps its last counts on the screen until the next Start.
        let counts = status.state != State::Off && status.state != State::Starting;
        let number = |n: u8| if counts { format!("{n}") } else { alloc::string::String::new() };
        ui.update(self.in_view, |label, _| label.set_plain(number(status.in_view)));
        ui.update(self.heard, |label, _| label.set_plain(number(status.heard)));
        ui.update(self.best, |label, _| match (counts, status.best_cn0) {
            (false, _) => label.set_plain(""),
            (true, 0) => label.set_message(m::none()),
            (true, strength) => label.set_message(m::signal(&format!("{strength}"))),
        });
        ui.update(self.fix, |label, _| match (counts, status.fix()) {
            (false, _) => label.set_plain(""),
            (true, true) => label.set_message(m::yes()),
            (true, false) => label.set_message(m::no()),
        });
    }

    /// Responds to one event from `Ui::wait`.
    pub fn handle<B: Backend>(&mut self, _ui: &mut Ui<B>, event: Event) -> Option<Request> {
        match event {
            Event::Activated(id) if id == self.button => Some(if self.running { Request::Stop } else { Request::Start }),
            Event::CloseRequested => {
                self.closed = true;
                None
            }
            _ => None,
        }
    }
}
