// SPDX-License-Identifier: GPL-2.0-or-later
//! Platform power events: the power button and the lid, from the platform owner
//! (on Apple, the SMC) to powerd on a private route. Four bytes each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    PowerButton { pressed: bool },
    /// The button has been held long enough that the hardware will cut power.
    PowerHeld,
    Lid { closed: bool },
}
pub const EVENT_BYTES: usize = 4;
impl Event {
    pub const fn encode(self) -> [u8; EVENT_BYTES] {
        match self {
            Self::PowerButton { pressed } => [b'E', 1, pressed as u8, 0],
            Self::PowerHeld => [b'E', 2, 1, 0],
            Self::Lid { closed } => [b'E', 3, closed as u8, 0],
        }
    }
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        match *bytes {
            [b'E', 1, v @ (0 | 1), 0] => Some(Self::PowerButton { pressed: v == 1 }),
            [b'E', 2, 1, 0] => Some(Self::PowerHeld),
            [b'E', 3, v @ (0 | 1), 0] => Some(Self::Lid { closed: v == 1 }),
            _ => None,
        }
    }
}
/// What powerd does about an event. Releasing the power button ends the session
/// and powers off: acting on the press turned hallow off with the button still
/// down, which starts the Mac again. The lid is reported only, until there is sleep.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Response {
    EndSession,
    Report,
}
pub const fn respond(event: Event) -> Response {
    match event {
        Event::PowerButton { pressed: false } => Response::EndSession,
        _ => Response::Report,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wire_round_trip_and_rejects_the_rest() {
        for e in [Event::PowerButton { pressed: true }, Event::PowerButton { pressed: false }, Event::PowerHeld,
                  Event::Lid { closed: true }, Event::Lid { closed: false }] {
            assert_eq!(Event::parse(&e.encode()), Some(e));
        }
        for bad in [&[b'E', 1, 2, 0][..], &[b'E', 3, 1], &[b'E', 2, 0, 0], &[b'F', 1, 1, 0], &[b'E', 1, 1, 0, 0]] {
            assert_eq!(Event::parse(bad), None);
        }
    }
    #[test]
    fn only_a_release_ends_the_session() {
        assert_eq!(respond(Event::PowerButton { pressed: false }), Response::EndSession);
        for e in [Event::PowerButton { pressed: true }, Event::PowerHeld, Event::Lid { closed: true }, Event::Lid { closed: false }] {
            assert_eq!(respond(e), Response::Report);
        }
    }
}
