// SPDX-License-Identifier: GPL-2.0-only
//! Touch frames for the window server's seat. A frame is the whole set of contacts, in panel pixels: the sensor's
//! maxima are the panel's last pixel (qcom_geni::rmi4::reporting::PANELS), and the window server scales once.
//!
//! Each run starts with a cancel, so contacts a previous run left down (a crash mid-touch) are dropped rather than
//! lifted, and a stopping run that has contacts down cancels them. A seat that is full for `SEND_MS` drops a frame
//! but keeps it as the one to send next: frames are snapshots, so the newest replaces any unsent one.
use oscar_desktop::protocol::{Input, Message, Packet, TouchPoint};
use qcom_geni::rmi4::reporting::Report;

/// The seat's name for this touchscreen.
pub const DEVICE: u32 = 1;

/// The frame a report carries, if it carries one: `None` when the sensor had nothing new.
pub fn frame(report: &Report, time: u64) -> Option<Input> {
    let frame = report.frame?;
    let mut contacts = [TouchPoint::default(); 16];
    for (to, contact) in contacts.iter_mut().zip(&frame.contacts[..usize::from(frame.count)]) {
        *to = TouchPoint { id: u32::from(contact.id), x: i32::from(contact.x), y: i32::from(contact.y) };
    }
    Some(Input::TouchFrame { device: DEVICE, time, count: frame.count, contacts, cancel: false })
}

pub fn cancel(time: u64) -> Input {
    Input::TouchFrame { device: DEVICE, time, count: 0, contacts: [TouchPoint::default(); 16], cancel: true }
}

/// The seat's bytes for one input.
pub fn encode(input: Input) -> Option<alloc::vec::Vec<u8>> {
    Packet::new(0, 0, Message::Input(input)).encode().ok()
}

/// What has been written and what is still to write.
#[derive(Default)]
pub struct Seat {
    /// A frame the seat had no room for, sent before anything newer.
    pending: Option<Input>,
    /// Contacts are down as far as the seat knows (the last frame it took had some).
    down: bool,
    pub sent: u64,
    pub dropped: u64,
}

/// What a send to the seat came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sent {
    Taken,
    /// No room within the send's bound: kept to send next.
    Full,
    /// The seat is gone.
    Closed,
}

impl Seat {
    /// Offer a frame (or a cancel). `write` puts one input on the seat and says how it went.
    pub fn offer(&mut self, input: Input, mut write: impl FnMut(Input) -> Sent) -> Sent {
        if let Some(older) = self.pending.take() {
            // A cancel still owed goes first; a snapshot is replaced by the newer one.
            if matches!(older, Input::TouchFrame { cancel: true, .. }) {
                match write(older) {
                    Sent::Taken => self.taken(older),
                    other => {
                        self.pending = Some(older);
                        self.dropped += 1;
                        return other;
                    }
                }
            }
        }
        match write(input) {
            Sent::Taken => {
                self.taken(input);
                Sent::Taken
            }
            Sent::Full => {
                self.pending = Some(input);
                self.dropped += 1;
                Sent::Full
            }
            Sent::Closed => Sent::Closed,
        }
    }
    /// Send what is pending, if anything, with no newer frame.
    pub fn flush(&mut self, write: impl FnMut(Input) -> Sent) -> Sent {
        match self.pending.take() {
            Some(input) => self.offer(input, write),
            None => Sent::Taken,
        }
    }
    fn taken(&mut self, input: Input) {
        self.sent += 1;
        if let Input::TouchFrame { count, cancel, .. } = input {
            self.down = !cancel && count > 0;
        }
    }
    /// Contacts are down on the seat, or a frame with them is waiting: a stop must cancel them.
    pub fn down(&self) -> bool {
        self.down || matches!(self.pending, Some(Input::TouchFrame { count, cancel: false, .. }) if count > 0)
    }
}
