//! Records the microphone to a WAV file: one button, a level meter and a status line. The program
//! talks to the microphone and file services and tells this what happened.
#![no_std]

extern crate alloc;

use alloc::{format, string::String, vec::Vec};
use oscar_ui::{
    Backend, Event, Id, Msg, Ui,
    widgets::{Button, Column, Label, ProgressBar, Row},
};

include!(concat!(env!("OUT_DIR"), "/messages.rs"));

pub const WIDTH: u32 = 320;
pub const HEIGHT: u32 = 132;
pub const RATE: u32 = 48_000;
/// A recording stops by itself at ten minutes (55 MiB).
pub const MAX_FRAMES: u64 = RATE as u64 * 600;
/// The meter's full scale: 16 steps for each doubling of the peak, over 15 bits.
pub const METER_STEPS: u64 = 240;

/// What the window asks of its driver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    Start,
    Stop,
    Play,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// No microphone, or nowhere to save.
    Unavailable,
    Idle,
    Recording,
}

pub struct Recorder {
    button: Id<Button>,
    play: Id<Button>,
    can_play: bool,
    last: Option<String>,
    meter: Id<ProgressBar>,
    status: Id<Label>,
    state: State,
    requests: Vec<Request>,
    pub closed: bool,
}

impl Recorder {
    /// `microphone` and `files`: whether the program was given each.
    pub fn build<B: Backend>(ui: &mut Ui<B>, microphone: bool, files: bool) -> Self {
        let root = ui.root();
        let page = ui.add(root, Column::new().padding(12).gap(8));
        let buttons = ui.add(page, Row::new().gap(8));
        let button = ui.add(buttons, Button::new(m::record()).default());
        let play = ui.add(buttons, Button::new(m::play()));
        ui.set_visible(play, false);
        let meter = ui.add(page, ProgressBar::new(m::level()));
        let (state, message) = match (microphone, files) {
            (false, _) => (State::Unavailable, m::no_microphone()),
            (true, false) => (State::Unavailable, m::no_files()),
            (true, true) => (State::Idle, m::ready()),
        };
        let status = ui.add(page, Label::new(message));
        ui.set_enabled(button, state == State::Idle);
        Self { button, play, can_play: false, last: None, meter, status, state, requests: Vec::new(), closed: false }
    }
    pub fn is_recording(&self) -> bool {
        self.state == State::Recording
    }
    pub fn take_requests(&mut self) -> Vec<Request> {
        core::mem::take(&mut self.requests)
    }
    pub fn handle<B: Backend>(&mut self, _ui: &mut Ui<B>, event: Event) {
        match event {
            Event::Activated(id) if id == self.button => match self.state {
                State::Idle => self.requests.push(Request::Start),
                State::Recording => self.requests.push(Request::Stop),
                State::Unavailable => {}
            },
            Event::Activated(id) if id == self.play && self.state == State::Idle && self.can_play && self.last.is_some() => {
                self.requests.push(Request::Play);
            }
            Event::CloseRequested => {
                // Closing never leaves the microphone on or a recording unsaved.
                if self.state == State::Recording {
                    self.requests.push(Request::Stop);
                }
                self.closed = true;
            }
            _ => {}
        }
    }
    fn show<B: Backend>(&mut self, ui: &mut Ui<B>, state: State, message: Msg) {
        self.state = state;
        ui.set_visible(self.play, state == State::Idle && self.can_play && self.last.is_some());
        let label = if state == State::Recording { m::stop() } else { m::record() };
        ui.update(self.button, |button, _| button.set_message(label));
        ui.update(self.status, |status, _| status.set_message(message));
        if state != State::Recording {
            ui.update(self.meter, |meter, _| meter.set_progress(0, METER_STEPS));
        }
    }
    pub fn started<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.show(ui, State::Recording, m::recording(&clock(0)));
    }
    pub fn start_failed<B: Backend>(&mut self, ui: &mut Ui<B>, why: &Why) {
        let why = ui.intl().format(&why.message());
        self.show(ui, State::Idle, m::cant_start(&why));
    }
    /// While recording: `frames` so far and the loudest sample since the last call.
    pub fn progress<B: Backend>(&mut self, ui: &mut Ui<B>, frames: u64, peak: u16) {
        if self.state != State::Recording {
            return;
        }
        ui.update(self.meter, |meter, _| meter.set_progress(meter_steps(peak), METER_STEPS));
        ui.update(self.status, |status, _| status.set_message(m::recording(&clock(frames / RATE as u64))));
    }
    pub fn saved<B: Backend>(&mut self, ui: &mut Ui<B>, name: &str) {
        self.last = Some(String::from(name));
        self.show(ui, State::Idle, m::saved(name));
    }
    pub fn last_recording(&self) -> Option<&str> { self.last.as_deref() }
    pub fn playback_available<B: Backend>(&mut self, ui: &mut Ui<B>, available: bool) {
        self.can_play = available;
        ui.set_visible(self.play, self.state == State::Idle && available && self.last.is_some());
    }
    pub fn playback_failed<B: Backend>(&mut self, ui: &mut Ui<B>) {
        ui.update(self.status, |label, _| label.set_message(m::cant_play()));
    }
    pub fn save_failed<B: Backend>(&mut self, ui: &mut Ui<B>, why: &Why) {
        let why = ui.intl().format(&why.message());
        self.show(ui, State::Idle, m::cant_save(&why));
    }
}

/// Why something failed, for `cant_start` and `cant_save`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Why {
    DiskFull,
    NotAllowed,
    Busy,
    /// The capture endpoint closed. A driver restart keeps it open, so this is the driver failing.
    Gone,
    /// Anything else, by its code name.
    Other(String),
}
impl Why {
    pub fn message(&self) -> Msg {
        match self {
            Why::DiskFull => m::disk_full(),
            Why::NotAllowed => m::not_allowed(),
            Why::Busy => m::busy(),
            Why::Gone => m::gone(),
            Why::Other(code) => m::failed(code),
        }
    }
}

/// Minutes and seconds.
pub fn clock(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// The meter position for a peak of 0..=32768: logarithmic, 16 steps per doubling (about 0.4 dB each).
pub fn meter_steps(peak: u16) -> u64 {
    if peak == 0 {
        return 0;
    }
    let peak = (peak as u64).min(32768);
    let bits = 63 - peak.leading_zeros() as u64;
    // The four bits below the leading one place it within its doubling.
    let within = ((peak << 4) >> bits) & 15;
    (bits * 16 + within).min(METER_STEPS)
}

/// One microphone sample per frame from interleaved S16 LE frames of `channels`: the channels' mean.
/// Returns the loudest result.
pub fn mix(frames: &[u8], channels: usize, out: &mut Vec<u8>) -> u16 {
    let mut peak = 0u16;
    for frame in frames.chunks_exact(channels * 2) {
        let sum: i32 = frame.chunks_exact(2).map(|s| i16::from_le_bytes([s[0], s[1]]) as i32).sum();
        let sample = (sum / channels as i32) as i16;
        peak = peak.max(sample.unsigned_abs());
        out.extend_from_slice(&sample.to_le_bytes());
    }
    peak
}

pub const WAV_HEADER: usize = 44;
/// The header of a mono 16-bit PCM WAV file holding `frames` samples at `RATE`.
pub fn wav_header(frames: u64) -> [u8; WAV_HEADER] {
    let data = (frames * 2) as u32;
    let mut h = [0; WAV_HEADER];
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&(36 + data).to_le_bytes());
    h[8..16].copy_from_slice(b"WAVEfmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&1u16.to_le_bytes());
    h[22..24].copy_from_slice(&1u16.to_le_bytes());
    h[24..28].copy_from_slice(&RATE.to_le_bytes());
    h[28..32].copy_from_slice(&(RATE * 2).to_le_bytes());
    h[32..34].copy_from_slice(&2u16.to_le_bytes());
    h[34..36].copy_from_slice(&16u16.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&data.to_le_bytes());
    h
}

/// The name of recording number `n`, from 1.
pub fn file_name(n: u32) -> String {
    format!("Recording {n}.wav")
}
