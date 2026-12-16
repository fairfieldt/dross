//! The window server's and its clients' marks in the kernel's trace ring (dross_abi::trace; vaio/perf/README.md):
//! one input from the seat to the display on the kernel's clock. Each is one system call.
use core::sync::atomic::{AtomicU32, Ordering};
use dross_abi::trace::*;
use dross_rt::sys;
use oscar_desktop::{
    canvas::Rect,
    protocol::{Input, KeyState, Message, Packet},
};

/// The window server's frames, counted as each is composed.
static FRAME: AtomicU32 = AtomicU32::new(0);
/// Its inputs off the seat, counted.
static SEAT_INPUTS: AtomicU32 = AtomicU32::new(0);

/// What an input is, as dross_rt::seat::trace_code says it for the driver's mark.
fn code(input: &Input) -> (u32, u32) {
    match *input {
        Input::SeatKey { usage, state, .. } | Input::Key { usage, state, .. } => {
            (KIND_KEY << 16 | usage as u32 | if state == KeyState::Release { RELEASE } else { 0 }, 0)
        }
        Input::Pointer { x, y, down } => (KIND_POINTER << 16 | down as u32, (x as u32) << 16 | (y as u32 & 0xffff)),
        Input::Wheel { .. } => (KIND_WHEEL << 16, 0),
        Input::SecondaryPress { .. } => (KIND_BUTTON << 16 | 2, 0),
        Input::SecondaryRelease { .. } => (KIND_BUTTON << 16 | 2 | RELEASE, 0),
        _ => (KIND_OTHER << 16, 0),
    }
}

/// An input read off the seat: its number, which the deliveries it causes carry as their serial.
pub fn seat(input: &Input) -> u32 {
    let number = SEAT_INPUTS.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
    let (code, place) = code(input);
    sys::trace_mark(SEAT, number, code, place);
    number
}

/// What a seat input caused, numbered with it: what a client hears of it carries the number as its serial, which the
/// client marks (APP_INPUT), so the two marks pair exactly. Other messages keep theirs (FrameDone's is the client's).
pub fn number(packet: &mut Packet, input: u32) {
    if input != 0 && matches!(packet.message, Message::Input(_) | Message::Text(_)) {
        packet.serial = input;
    }
}

/// A numbered input written to a client.
pub fn delivered(packet: &Packet, client: u32) {
    if packet.serial != 0 && matches!(packet.message, Message::Input(_) | Message::Text(_)) {
        sys::trace_mark(DELIVERED, packet.serial, client, 0);
    }
}

/// A client's present taken: it goes into the next frame.
pub fn present(client: u32, serial: u32) {
    sys::trace_mark(PRESENT, FRAME.load(Ordering::Relaxed).wrapping_add(1), client, serial);
}

/// A frame's composition starts.
pub fn compose() -> u32 {
    let frame = FRAME.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
    sys::trace_mark(COMPOSE, frame, 0, 0);
    frame
}

/// It is composed, with this damage.
pub fn composed(damage: &[Rect]) {
    let pixels = damage.iter().map(|r| r.w * r.h).sum();
    sys::trace_mark(COMPOSED, FRAME.load(Ordering::Relaxed), pixels, damage.len() as u32);
}

/// Its damage is in the display.
pub fn copied(damage: &[Rect], bounds: Rect) {
    let (mut pixels, mut first, mut last) = (0u32, u32::MAX, 0u32);
    for r in damage.iter().map(|r| r.intersect(bounds)).filter(|r| r.w != 0 && r.h != 0) {
        pixels += r.w * r.h;
        first = first.min(r.y as u32);
        last = last.max(r.y as u32 + r.h - 1);
    }
    sys::trace_mark(COPIED, FRAME.load(Ordering::Relaxed), pixels, first.min(0xffff) << 16 | last.min(0xffff));
}

/// A client took an input off its channel.
pub fn app_input(serial: u32, window: u32) {
    sys::trace_mark(APP_INPUT, serial, window, 0);
}

/// A client sent a present with this damage (empty: all of it).
pub fn app_present(serial: u32, window: u32, damage: &[Rect]) {
    sys::trace_mark(APP_PRESENT, serial, window, damage.iter().map(|r| r.w * r.h).sum());
}
