// SPDX-License-Identifier: GPL-2.0-only
//! The key worker's logic, free of hardware: raw key levels and slider pin levels in, `ipc::Record`s out. The binary
//! (`user/phone-buttonsd`) reads the hardware and sends what this produces; the supervisor's `ipc::Receiver` is its peer.
//!
//! - Keys are debounced (`Keys`); a key already held when the worker starts produces no press, and its first release is
//!   swallowed, because the receiver refuses a release of a key it never saw go down.
//! - The slider is a state: the first reading is sent at once as the seed (sequence 1); after that a change is sent only
//!   once the pins have held the new reading long enough: `SLIDER_POSITION_MS` for a position, `SLIDER_UNKNOWN_MS` for no
//!   pin or several low. The moments between positions are therefore not reported, and a quick pass through an end
//!   position is (buttonsd-selftest-7: the top position was only ever reported as unknown, where the pins at rest read it
//!   cleanly, so it was probably crossed faster than the old 30 ms hold).
use crate::ipc::{Payload, Record, SliderState};
use crate::{Keys, Raw, decode_slider};

/// How long the slider pins must hold a position before it is reported: two polls, enough to ride out contact bounce.
pub const SLIDER_POSITION_MS: u32 = 10;
/// How long a reading with no pin low, or several, must hold before it is reported as unknown: the switch passes through
/// it between positions, so it must outlast any ordinary move.
pub const SLIDER_UNKNOWN_MS: u32 = 100;
/// At most one record per key and one for the slider from a single poll.
pub const MAX_PER_POLL: usize = 4;

/// Decode the slider pins (`true` = high) in the order top 126, middle 52, bottom 24.
pub const fn slider_state(pin126: bool, pin52: bool, pin24: bool) -> SliderState {
    match decode_slider(pin126, pin52, pin24) {
        Ok(position) => SliderState::Position(position),
        Err(_) => SliderState::Unknown,
    }
}

/// A refused slider has no electrical sample. Its state stays unknown while keys continue.
fn sampled_state(pins: Option<(bool, bool, bool)>) -> SliderState {
    pins.map_or(SliderState::Unknown, |(top, middle, bottom)| slider_state(top, middle, bottom))
}

#[derive(Clone, Copy, Debug)]
struct SliderTracker {
    reported: SliderState,
    candidate: SliderState,
    since: u32,
}
impl SliderTracker {
    fn sample(&mut self, now_ms: u32, state: SliderState) -> Option<SliderState> {
        if state != self.candidate {
            self.candidate = state;
            self.since = now_ms;
        }
        let hold = if self.candidate == SliderState::Unknown { SLIDER_UNKNOWN_MS } else { SLIDER_POSITION_MS };
        if self.candidate != self.reported && now_ms.wrapping_sub(self.since) >= hold {
            self.reported = self.candidate;
            return Some(self.reported);
        }
        None
    }
}

#[derive(Debug)]
pub struct Worker {
    keys: Keys,
    /// Keys held at start: their first release is not sent.
    swallow: [bool; 3],
    slider: SliderTracker,
    epoch: u64,
    sequence: u64,
    ended: bool,
}

impl Worker {
    /// Start from the first readings. Returns the worker and the seed record (the slider's state, sequence 1).
    pub fn new(epoch: u64, raw: Raw, pins: impl Into<Option<(bool, bool, bool)>>, now_ms: u32, time_ns: u64) -> (Worker, Record) {
        let keys = Keys::new(raw, now_ms);
        let mut swallow = [false; 3];
        for key in crate::Key::ALL {
            swallow[key.index()] = raw.pressed(key);
        }
        let state = sampled_state(pins.into());
        let worker = Worker {
            keys,
            swallow,
            slider: SliderTracker { reported: state, candidate: state, since: now_ms },
            epoch,
            sequence: 1,
            ended: false,
        };
        let seed = Record { sequence: 1, epoch, time_ns, payload: Payload::Slider(state) };
        (worker, seed)
    }

    fn next(&mut self, time_ns: u64, payload: Payload) -> Record {
        self.sequence += 1;
        Record { sequence: self.sequence, epoch: self.epoch, time_ns, payload }
    }

    /// One poll. `out` receives the records in order (key events, then a slider change); the count is returned.
    pub fn poll(&mut self, raw: Raw, pins: impl Into<Option<(bool, bool, bool)>>, now_ms: u32, time_ns: u64, out: &mut [Option<Record>; MAX_PER_POLL]) -> usize {
        *out = [None; MAX_PER_POLL];
        if self.ended {
            return 0;
        }
        let mut n = 0;
        for event in self.keys.poll(raw, now_ms).into_iter().flatten() {
            let i = event.key.index();
            if event.edge == crate::Edge::Release && self.swallow[i] {
                self.swallow[i] = false;
                continue;
            }
            // A press after a swallowed hold cannot happen without that release; clear defensively.
            self.swallow[i] = false;
            out[n] = Some(self.next(time_ns, Payload::Key(event)));
            n += 1;
        }
        if let Some(state) = self.slider.sample(now_ms, sampled_state(pins.into())) {
            out[n] = Some(self.next(time_ns, Payload::Slider(state)));
            n += 1;
        }
        n
    }

    /// The terminal record; nothing is produced after it.
    pub fn terminal(&mut self, time_ns: u64) -> Record {
        self.ended = true;
        self.next(time_ns, Payload::Terminal)
    }

    pub fn sequence(&self) -> u64 {
        self.sequence
    }
    pub fn keys(&self) -> &Keys {
        &self.keys
    }
}
