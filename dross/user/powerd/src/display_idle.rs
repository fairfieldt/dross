// SPDX-License-Identifier: GPL-2.0-or-later
//! The display's idle policy: with no input for a while the panel dims, then goes off, and the next input lights it
//! again. Times follow macOS's defaults (display off after 2 minutes on battery, 10 on the charger), dimming 30 s
//! before. The window server reports input on a private channel (`activity`, at most about once a second); the
//! display owner takes the steps as suspend participant requests (`participant`: Dim, Quiesce, Resume).
use crate::participant::Kind;

const S: u64 = 1_000_000_000;
pub const OFF_ON_BATTERY_NS: u64 = 120 * S;
pub const OFF_ON_CHARGER_NS: u64 = 600 * S;
pub const DIM_BEFORE_OFF_NS: u64 = 30 * S;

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
}
impl Policy {
    pub const fn new(now: u64) -> Self {
        Self { state: State::Unknown, last_input: now }
    }
    pub const fn state(&self) -> State {
        self.state
    }
    /// Input at `now`: the request that lights the display, if it isn't known to be lit.
    pub fn input(&mut self, now: u64) -> Option<Kind> {
        self.last_input = now;
        (self.state != State::On).then_some(Kind::Resume)
    }
    /// The request due at `now` with no input, if any.
    pub fn due(&self, now: u64, on_battery: bool) -> Option<Kind> {
        let off = if on_battery { OFF_ON_BATTERY_NS } else { OFF_ON_CHARGER_NS };
        let idle = now.saturating_sub(self.last_input);
        match self.state {
            State::Off => None,
            _ if idle >= off => Some(Kind::Quiesce),
            State::Dimmed => None,
            _ if idle >= off - DIM_BEFORE_OFF_NS => Some(Kind::Dim),
            _ => None,
        }
    }
    /// When `due` next has something to do, with no input before.
    pub fn next(&self, on_battery: bool) -> Option<u64> {
        let off = self.last_input + if on_battery { OFF_ON_BATTERY_NS } else { OFF_ON_CHARGER_NS };
        match self.state {
            State::Off => None,
            State::Dimmed => Some(off),
            _ => Some(off - DIM_BEFORE_OFF_NS),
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

#[cfg(test)]
mod tests {
    use super::*;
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
}
