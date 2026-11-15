// SPDX-License-Identifier: GPL-2.0-or-later
//! The display's idle policy: with no input for a while the panel dims, then goes off, and the next input lights it
//! again. By default the display goes off after 2 minutes on battery and 10 on the charger (macOS's defaults), dimming
//! 30 s before; the settings service may change both times (`settings`). The window server reports input on a private
//! channel (`activity`, at most about once a second); the display owner takes the steps as suspend participant
//! requests (`participant`: Dim, Quiesce, Resume).
use crate::participant::Kind;

const S: u64 = 1_000_000_000;
pub const DIM_BEFORE_OFF_NS: u64 = 30 * S;

/// When the display goes off, in seconds without input; `None` is never.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Times {
    pub battery: Option<u32>,
    pub charger: Option<u32>,
}
impl Times {
    pub const DEFAULT: Self = Self { battery: Some(120), charger: Some(600) };
    /// The settable range of a time, in seconds.
    pub const RANGE: core::ops::RangeInclusive<u32> = 60..=1800;
    fn off_ns(self, on_battery: bool) -> Option<u64> {
        (if on_battery { self.battery } else { self.charger }).map(|s| s as u64 * S)
    }
    /// As settings carries a time: seconds, or 0 for never.
    pub fn word(time: Option<u32>) -> u32 {
        time.unwrap_or(0)
    }
    /// A time from its word, if it is 0 or in RANGE.
    pub fn from_word(word: u32) -> Option<Option<u32>> {
        match word {
            0 => Some(None),
            s if Self::RANGE.contains(&s) => Some(Some(s)),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Not known: a new run of powerd may find the display dimmed or off. The next input lights it.
    Unknown,
    On,
    Dimmed,
    Off,
}

#[derive(Debug)]
pub struct Policy {
    state: State,
    last_input: u64,
    times: Times,
}
impl Policy {
    pub const fn new(now: u64) -> Self {
        Self { state: State::Unknown, last_input: now, times: Times::DEFAULT }
    }
    pub const fn state(&self) -> State {
        self.state
    }
    pub const fn times(&self) -> Times {
        self.times
    }
    /// New turn-off times, counted from the last input: a shorter one may be due at once.
    pub fn set_times(&mut self, times: Times) {
        self.times = times;
    }
    /// Input at `now`: the request that lights the display, if it isn't known to be lit.
    pub fn input(&mut self, now: u64) -> Option<Kind> {
        self.last_input = now;
        (self.state != State::On).then_some(Kind::Resume)
    }
    /// The request due at `now` with no input, if any. A display dimmed or off whose time became "never" lights again,
    /// and so does a dimmed one whose time grew past its dim.
    pub fn due(&self, now: u64, on_battery: bool) -> Option<Kind> {
        let Some(off) = self.times.off_ns(on_battery) else {
            return matches!(self.state, State::Dimmed | State::Off).then_some(Kind::Resume);
        };
        let idle = now.saturating_sub(self.last_input);
        match self.state {
            State::Off => None,
            _ if idle >= off => Some(Kind::Quiesce),
            _ if idle >= off.saturating_sub(DIM_BEFORE_OFF_NS) => (self.state != State::Dimmed).then_some(Kind::Dim),
            State::Dimmed => Some(Kind::Resume),
            _ => None,
        }
    }
    /// When `due` next has something to do, with no input before.
    pub fn next(&self, on_battery: bool) -> Option<u64> {
        let off = self.last_input + self.times.off_ns(on_battery)?;
        match self.state {
            State::Off => None,
            State::Dimmed => Some(off),
            _ => Some(off.saturating_sub(DIM_BEFORE_OFF_NS)),
        }
    }
    /// The display owner carried out `kind`. One it refused or didn't answer leaves the state as it was (and is
    /// tried again on the next step).
    pub fn done(&mut self, kind: Kind) {
        self.state = match kind {
            Kind::Resume => State::On,
            Kind::Dim => State::Dimmed,
            Kind::Quiesce => State::Off,
        };
    }
    /// After a suspend's resume, which lit the display: count from now.
    pub fn resumed(&mut self, now: u64) {
        self.state = State::On;
        self.last_input = now;
    }
}

/// The settings service's private channel to powerd (its end `power-display`, powerd's `display-settings`), the only
/// way to change the times. Little-endian, no attachments.
/// - `PDQ1`, 4 zero bytes: asks for the times (8 bytes).
/// - `PDS1`, 4 zero bytes, u32 battery seconds, u32 charger seconds: sets both (16 bytes). Each is in Times::RANGE,
///   or 0 for never; anything else is refused and changes nothing.
///
/// Each request gets one reply, in order: `PDV1`, i32 status (0 done, -22 refused), u32 battery seconds, u32 charger
/// seconds (the times in force after the request), u32 flags (20 bytes): HAS_BATTERY once a reading has shown a
/// battery's charge, NOT_KNOWN while powerd has had no reading yet (ask again).
pub mod settings {
    use super::Times;
    pub const REQUEST_BYTES: usize = 16;
    pub const REPLY_BYTES: usize = 20;
    pub const REFUSED: i32 = -22;
    pub const HAS_BATTERY: u32 = 1 << 0;
    pub const NOT_KNOWN: u32 = 1 << 1;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Request {
        Query,
        Set(Times),
    }
    impl Request {
        /// None for anything that isn't a well-formed request with times in range.
        pub fn decode(b: &[u8], attachments: usize) -> Option<Self> {
            if attachments != 0 || b.len() < 8 || b[4..8] != [0; 4] {
                return None;
            }
            match (&b[..4], b.len()) {
                (b"PDQ1", 8) => Some(Self::Query),
                (b"PDS1", 16) => {
                    let word = |at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
                    let battery = Times::from_word(word(8))?;
                    let charger = Times::from_word(word(12))?;
                    Some(Self::Set(Times { battery, charger }))
                }
                _ => None,
            }
        }
        pub fn encode(self) -> ([u8; REQUEST_BYTES], usize) {
            let mut b = [0; REQUEST_BYTES];
            match self {
                Self::Query => {
                    b[..4].copy_from_slice(b"PDQ1");
                    (b, 8)
                }
                Self::Set(times) => {
                    b[..4].copy_from_slice(b"PDS1");
                    b[8..12].copy_from_slice(&Times::word(times.battery).to_le_bytes());
                    b[12..16].copy_from_slice(&Times::word(times.charger).to_le_bytes());
                    (b, 16)
                }
            }
        }
    }
    pub fn reply(status: i32, times: Times, flags: u32) -> [u8; REPLY_BYTES] {
        let mut b = [0; REPLY_BYTES];
        b[..4].copy_from_slice(b"PDV1");
        b[4..8].copy_from_slice(&status.to_le_bytes());
        b[8..12].copy_from_slice(&Times::word(times.battery).to_le_bytes());
        b[12..16].copy_from_slice(&Times::word(times.charger).to_le_bytes());
        b[16..20].copy_from_slice(&flags.to_le_bytes());
        b
    }
    /// A reply's status, times and flags, if it is one.
    pub fn decode_reply(b: &[u8]) -> Option<(i32, Times, u32)> {
        if b.len() != REPLY_BYTES || b[..4] != *b"PDV1" {
            return None;
        }
        let word = |at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
        let times = Times { battery: Times::from_word(word(8))?, charger: Times::from_word(word(12))? };
        Some((i32::from_le_bytes(b[4..8].try_into().unwrap()), times, word(16)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const OFF_ON_BATTERY_NS: u64 = 120 * S;
    const OFF_ON_CHARGER_NS: u64 = 600 * S;
    #[test]
    fn idle_dims_then_turns_off_and_input_lights_it() {
        let mut p = Policy::new(0);
        assert_eq!(p.input(1), Some(Kind::Resume), "a new run doesn't know the display is lit");
        p.done(Kind::Resume);
        assert_eq!(p.input(2), None);
        let dim = 2 + OFF_ON_CHARGER_NS - DIM_BEFORE_OFF_NS;
        assert_eq!(p.next(false), Some(dim));
        assert_eq!(p.due(dim - 1, false), None);
        assert_eq!(p.due(dim, false), Some(Kind::Dim));
        p.done(Kind::Dim);
        assert_eq!(p.due(dim + 1, false), None);
        assert_eq!(p.next(false), Some(2 + OFF_ON_CHARGER_NS));
        assert_eq!(p.due(2 + OFF_ON_CHARGER_NS, false), Some(Kind::Quiesce));
        p.done(Kind::Quiesce);
        assert_eq!(p.due(u64::MAX, false), None);
        assert_eq!(p.next(false), None);
        assert_eq!(p.input(3 + OFF_ON_CHARGER_NS), Some(Kind::Resume));
        p.done(Kind::Resume);
        assert_eq!(p.state(), State::On);
    }
    #[test]
    fn battery_turns_off_sooner_and_a_refusal_is_retried() {
        let mut p = Policy::new(0);
        p.resumed(0);
        assert_eq!(p.due(OFF_ON_BATTERY_NS - DIM_BEFORE_OFF_NS, true), Some(Kind::Dim));
        assert_eq!(p.due(OFF_ON_BATTERY_NS - DIM_BEFORE_OFF_NS, false), None);
        // Dim not done (refused): off is still due on time, and skips the dim.
        assert_eq!(p.due(OFF_ON_BATTERY_NS, true), Some(Kind::Quiesce));
    }
    #[test]
    fn set_times_count_from_the_last_input_and_never_lights_the_display() {
        let mut p = Policy::new(0);
        p.resumed(0);
        p.set_times(Times { battery: Some(60), charger: None });
        assert_eq!(p.due(30 * S, true), Some(Kind::Dim));
        assert_eq!(p.due(60 * S, true), Some(Kind::Quiesce));
        assert_eq!(p.due(u64::MAX, false), None, "never on the charger");
        assert_eq!(p.next(false), None);
        p.done(Kind::Quiesce);
        // The display is off when its time becomes never: it lights again without input.
        p.set_times(Times { battery: None, charger: None });
        assert_eq!(p.due(61 * S, true), Some(Kind::Resume));
        p.done(Kind::Resume);
        assert_eq!(p.due(u64::MAX, true), None);
        // Dimmed, then the time grows: the dim is undone until the new one is due.
        p.set_times(Times { battery: Some(60), charger: Some(60) });
        p.resumed(0);
        p.done(Kind::Dim);
        p.set_times(Times { battery: Some(600), charger: Some(600) });
        assert_eq!(p.due(31 * S, true), Some(Kind::Resume));
        p.done(Kind::Resume);
        assert_eq!(p.due(570 * S, true), Some(Kind::Dim));
    }
    #[test]
    fn settings_requests_round_trip_and_refuse_the_rest() {
        use settings::*;
        let set = Request::Set(Times { battery: Some(60), charger: None });
        let (b, n) = set.encode();
        assert_eq!(Request::decode(&b[..n], 0), Some(set));
        let (b, n) = Request::Query.encode();
        assert_eq!((n, Request::decode(&b[..n], 0)), (8, Some(Request::Query)));
        assert_eq!(Request::decode(&b[..n], 1), None, "no attachments");
        let mut bad = Request::Set(Times::DEFAULT).encode().0;
        bad[8..12].copy_from_slice(&59u32.to_le_bytes());
        assert_eq!(Request::decode(&bad, 0), None, "below the range");
        bad[8..12].copy_from_slice(&1801u32.to_le_bytes());
        assert_eq!(Request::decode(&bad, 0), None, "above the range");
        let mut bad = Request::Set(Times::DEFAULT).encode().0;
        bad[5] = 1;
        assert_eq!(Request::decode(&bad, 0), None);
        assert_eq!(Request::decode(&Request::Set(Times::DEFAULT).encode().0[..12], 0), None);
        let reply = settings::reply(REFUSED, Times::DEFAULT, HAS_BATTERY);
        assert_eq!(decode_reply(&reply), Some((REFUSED, Times::DEFAULT, HAS_BATTERY)));
        assert_eq!(decode_reply(&reply[..16]), None);
    }
}
