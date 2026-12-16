//! A client's side of a popup: what the window server's messages mean, given that they can cross with what the client
//! has just done. Its surface is the caller's.
use crate::{
    canvas::Rect,
    protocol::{Input, Message, Packet},
};

/// Asks have serials of their own, so that their refusals can't be taken for any other error.
const ASK: u32 = 0x8000_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PopupNews {
    /// Not about a popup. The caller deals with it.
    Other,
    /// About a popup that's gone, which needs nothing done.
    Stale,
    /// The popup asked for, here relative to the window, and where a popup can go. Its surface comes with this.
    Placed { placed: Rect, room: Rect },
    /// A popup no longer wanted, which should be closed. Its surface comes with this.
    Unwanted(u32),
    Refused,
    /// The window server closed it, as for a press outside it.
    Dismissed,
    FrameDone,
    /// For the popup, in the window's coordinates, as a control in the same tree expects.
    Input(Input),
    /// Nothing a window server should send.
    Invalid,
}

#[derive(Clone, Copy)]
struct Open {
    id: u32,
    x: i32,
    y: i32,
    in_flight: bool,
}

#[derive(Default)]
pub struct PopupClient {
    next: u32,
    asked: Option<u32>,
    open: Option<Open>,
}
impl PopupClient {
    /// The serial to ask with. An open popup goes, as the window server replaces it, and an earlier ask is abandoned.
    pub fn ask(&mut self) -> u32 {
        self.next = self.next.wrapping_add(1);
        let serial = ASK | self.next;
        self.asked = Some(serial);
        self.open = None;
        serial
    }
    /// Stops wanting any popup. Returns the one that the window server must be told to close.
    pub fn close(&mut self) -> Option<u32> {
        self.asked = None;
        self.open.take().map(|open| open.id)
    }
    /// The open popup, which may be drawn on if `can_present`.
    pub fn open(&self) -> Option<u32> {
        self.open.map(|open| open.id)
    }
    pub fn can_present(&self) -> bool {
        self.open.is_some_and(|open| !open.in_flight)
    }
    pub fn presented(&mut self) {
        if let Some(open) = &mut self.open {
            open.in_flight = true;
        }
    }
    /// What a packet from the window server means for the popup, for a client whose window is `window`.
    pub fn read(&mut self, window: u32, packet: &Packet) -> PopupNews {
        match packet.message {
            Message::PopupPlaced {
                x,
                y,
                width,
                height,
                room_x,
                room_y,
                room_width,
                room_height,
            } => {
                if self.asked != Some(packet.serial) {
                    return PopupNews::Unwanted(packet.window);
                }
                self.asked = None;
                self.open = Some(Open {
                    id: packet.window,
                    x,
                    y,
                    in_flight: false,
                });
                PopupNews::Placed {
                    placed: Rect::new(x, y, width, height),
                    room: Rect::new(room_x, room_y, room_width, room_height),
                }
            }
            Message::Error(_) if packet.serial & ASK != 0 => {
                if self.asked == Some(packet.serial) {
                    self.asked = None;
                    PopupNews::Refused
                } else {
                    PopupNews::Stale
                }
            }
            _ if packet.window == window => PopupNews::Other,
            Message::Closed if self.open() == Some(packet.window) => {
                self.open = None;
                PopupNews::Dismissed
            }
            Message::FrameDone if self.open() == Some(packet.window) => {
                if let Some(open) = &mut self.open {
                    open.in_flight = false;
                }
                PopupNews::FrameDone
            }
            Message::Input(input) if self.open() == Some(packet.window) => {
                let (dx, dy) = self.open.map_or((0, 0), |open| (open.x, open.y));
                PopupNews::Input(in_window(input, dx, dy))
            }
            // What was on its way when the popup closed, including a frame the window server no longer takes.
            Message::Closed | Message::FrameDone | Message::Input(_) | Message::Error(_) => PopupNews::Stale,
            _ => PopupNews::Invalid,
        }
    }
}

fn in_window(input: Input, dx: i32, dy: i32) -> Input {
    let at = |x: i32, y: i32| (x.saturating_add(dx), y.saturating_add(dy));
    match input {
        Input::Pointer { x, y, down } => {
            let (x, y) = at(x, y);
            Input::Pointer { x, y, down }
        }
        Input::Wheel { x, y, delta } => {
            let (x, y) = at(x, y);
            Input::Wheel { x, y, delta }
        }
        Input::SecondaryPress { x, y } => {
            let (x, y) = at(x, y);
            Input::SecondaryPress { x, y }
        }
        Input::SecondaryRelease { x, y } => {
            let (x, y) = at(x, y);
            Input::SecondaryRelease { x, y }
        }
        other => other,
    }
}
