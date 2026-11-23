// SPDX-License-Identifier: GPL-2.0-or-later
//! Platform power events: the power button and the lid, from the platform owner
//! (on Apple, the SMC; on the Deck, acpid) to powerd on a private route. Four bytes each, or acpid's and
//! deck-power's 16-byte `DPW1` records, of which only the power button means anything here.
//!
//! A released power button asks the desktop first ([`Prompt`]): powerd sends [`ASK`] on the launcher's `power-menu`
//! channel, and the launcher shows its Shut Down / Restart / Cancel dialog and says [`SHOWN`]. The user's choice comes
//! back as the menu's own `poff` or `rest`, or [`CANCELLED`]. With no launcher route, or none that says it showed the
//! dialog within [`ANSWER_NS`], the button ends the session with power-off, as it always has: a power button must
//! never do nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    PowerButton { pressed: bool },
    /// The button has been held long enough that the hardware will cut power.
    PowerHeld,
    Lid { closed: bool },
}
pub const EVENT_BYTES: usize = 4;
/// acpid's and deck-power's records: `DPW1`, the button (1 power, 2 volume up, 3 volume down), 1 pressed or 0
/// released, two reserved bytes, then the clock (u64, little-endian).
pub const DPW1_BYTES: usize = 16;
/// The most any record on `events` takes.
pub const MAX_EVENT_BYTES: usize = DPW1_BYTES;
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
            // The volume keys (2 and 3) are the seat's business, not powerd's.
            [b'D', b'P', b'W', b'1', 1, v @ (0 | 1), _, _, _, _, _, _, _, _, _, _] => {
                Some(Self::PowerButton { pressed: v == 1 })
            }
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

/// powerd to the launcher, on `power-menu`: the power button was pressed; show the dialog.
pub const ASK: &[u8; 4] = b"pwrb";
/// The launcher to powerd: the dialog is on the screen.
pub const SHOWN: &[u8; 4] = b"show";
/// The launcher to powerd: the user chose Cancel. Nothing ends.
pub const CANCELLED: &[u8; 4] = b"cncl";
/// How long the launcher has to say [`SHOWN`] before the button powers off anyway.
pub const ANSWER_NS: u64 = 3_000_000_000;

/// What to do about a released power button, or about time passing since.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Send [`ASK`] to the launcher.
    Ask,
    /// End the session with power-off: there's no dialog to ask, or it didn't answer in time.
    PowerOff,
    Nothing,
}

/// The power button's dialog, as powerd sees it: whether it has asked and is waiting for [`SHOWN`], and whether the
/// launcher says the dialog is up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Prompt {
    /// When the launcher must have answered the last [`ASK`] by.
    waiting: Option<u64>,
    shown: bool,
}
impl Prompt {
    pub const fn new() -> Self {
        Self { waiting: None, shown: false }
    }
    /// The power button was released at `now`. `dialog` says whether there is a launcher route to ask. A press while
    /// the dialog is up asks again, so the dialog stays (and comes forward), and the launcher must answer again: one
    /// that has gone since leaves the button powering off.
    pub fn released(&mut self, now: u64, dialog: bool) -> Step {
        if !dialog {
            return Step::PowerOff;
        }
        // A second press before the answer doesn't put the deadline off.
        if self.waiting.is_none() {
            self.waiting = Some(now.saturating_add(ANSWER_NS));
        }
        Step::Ask
    }
    /// What the launcher said on `power-menu`. True if it was one of the dialog's words.
    pub fn heard(&mut self, message: &[u8]) -> bool {
        match message {
            m if m == SHOWN => {
                self.waiting = None;
                self.shown = true;
            }
            m if m == CANCELLED => {
                self.waiting = None;
                self.shown = false;
            }
            _ => return false,
        }
        true
    }
    /// The session is ending (a choice in the dialog, the menu, a shell): nothing more to wait for.
    pub fn ended(&mut self) {
        *self = Self::new();
    }
    /// At `now`: [`Step::PowerOff`] once, if the launcher didn't answer in time.
    pub fn due(&mut self, now: u64) -> Step {
        match self.waiting {
            Some(deadline) if now >= deadline => {
                *self = Self::new();
                Step::PowerOff
            }
            _ => Step::Nothing,
        }
    }
    /// When `due` next has something to do.
    pub const fn deadline(&self) -> Option<u64> {
        self.waiting
    }
    pub const fn shown(&self) -> bool {
        self.shown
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
    fn dpw1(button: u8, pressed: u8) -> [u8; DPW1_BYTES] {
        let mut record = [0u8; DPW1_BYTES];
        record[..4].copy_from_slice(b"DPW1");
        record[4] = button;
        record[5] = pressed;
        record[8..].copy_from_slice(&123_456_789u64.to_le_bytes());
        record
    }
    #[test]
    fn acpids_records_are_the_power_button_and_nothing_else() {
        assert_eq!(Event::parse(&dpw1(1, 1)), Some(Event::PowerButton { pressed: true }));
        assert_eq!(Event::parse(&dpw1(1, 0)), Some(Event::PowerButton { pressed: false }));
        // Volume keys, an unknown button or state, a short or long record, another magic.
        for bad in [dpw1(2, 1), dpw1(3, 0), dpw1(4, 1), dpw1(1, 2)] {
            assert_eq!(Event::parse(&bad), None);
        }
        assert_eq!(Event::parse(&dpw1(1, 1)[..15]), None);
        let mut long = [0u8; DPW1_BYTES + 1];
        long[..DPW1_BYTES].copy_from_slice(&dpw1(1, 1));
        assert_eq!(Event::parse(&long), None);
        let mut other = dpw1(1, 1);
        other[3] = b'2';
        assert_eq!(Event::parse(&other), None);
    }
    #[test]
    fn only_a_release_ends_the_session() {
        assert_eq!(respond(Event::PowerButton { pressed: false }), Response::EndSession);
        for e in [Event::PowerButton { pressed: true }, Event::PowerHeld, Event::Lid { closed: true }, Event::Lid { closed: false }] {
            assert_eq!(respond(e), Response::Report);
        }
    }
    const S: u64 = 1_000_000_000;
    #[test]
    fn with_no_launcher_the_button_powers_off_at_once() {
        let mut prompt = Prompt::new();
        assert_eq!(prompt.released(5 * S, false), Step::PowerOff);
        assert_eq!(prompt.deadline(), None);
        assert_eq!(prompt.due(100 * S), Step::Nothing);
    }
    #[test]
    fn a_launcher_that_never_answers_still_powers_off() {
        let mut prompt = Prompt::new();
        assert_eq!(prompt.released(5 * S, true), Step::Ask);
        assert_eq!(prompt.deadline(), Some(5 * S + ANSWER_NS));
        assert_eq!(prompt.due(5 * S + ANSWER_NS - 1), Step::Nothing);
        // Something else on the channel isn't an answer.
        assert!(!prompt.heard(b"ok"));
        assert_eq!(prompt.due(5 * S + ANSWER_NS), Step::PowerOff);
        // Once.
        assert_eq!(prompt.due(50 * S), Step::Nothing);
    }
    #[test]
    fn a_shown_dialog_waits_for_the_user_however_long() {
        let mut prompt = Prompt::new();
        assert_eq!(prompt.released(5 * S, true), Step::Ask);
        assert!(prompt.heard(SHOWN));
        assert!(prompt.shown());
        assert_eq!(prompt.deadline(), None);
        assert_eq!(prompt.due(3600 * S), Step::Nothing);
    }
    #[test]
    fn cancel_closes_it_and_ends_nothing() {
        let mut prompt = Prompt::new();
        prompt.released(5 * S, true);
        prompt.heard(SHOWN);
        assert!(prompt.heard(CANCELLED));
        assert!(!prompt.shown());
        assert_eq!(prompt.due(3600 * S), Step::Nothing);
        // The next press asks again.
        assert_eq!(prompt.released(3601 * S, true), Step::Ask);
        assert_eq!(prompt.deadline(), Some(3601 * S + ANSWER_NS));
    }
    #[test]
    fn a_second_press_asks_again_and_needs_its_own_answer() {
        let mut prompt = Prompt::new();
        prompt.released(5 * S, true);
        prompt.heard(SHOWN);
        // The dialog is up; another press asks again (the launcher keeps it open and answers).
        assert_eq!(prompt.released(9 * S, true), Step::Ask);
        assert_eq!(prompt.deadline(), Some(9 * S + ANSWER_NS));
        prompt.heard(SHOWN);
        assert_eq!(prompt.due(60 * S), Step::Nothing);
        // A launcher gone since the dialog opened: the press after powers off.
        prompt.released(70 * S, true);
        assert_eq!(prompt.due(70 * S + ANSWER_NS), Step::PowerOff);
    }
    #[test]
    fn presses_while_waiting_keep_the_first_deadline() {
        let mut prompt = Prompt::new();
        prompt.released(5 * S, true);
        assert_eq!(prompt.released(7 * S, true), Step::Ask);
        assert_eq!(prompt.deadline(), Some(5 * S + ANSWER_NS));
    }
    #[test]
    fn a_session_ending_forgets_the_prompt() {
        let mut prompt = Prompt::new();
        prompt.released(5 * S, true);
        prompt.ended();
        assert_eq!(prompt.due(60 * S), Step::Nothing);
        assert!(!prompt.shown());
    }
}
