// SPDX-License-Identifier: GPL-2.0-only
//! Private key-worker records, the key counterpart of `qcom_platform::touch_ipc`: one worker sends them to the one
//! supervisor that owns the desktop seat, which turns each into an `Input::SeatKey`. The record carries a sequence number
//! from 1 with no gaps, a nonzero epoch and a nonzero time; a terminal record ends the worker, and the receiver then
//! says which keys the supervisor must release so a dead worker cannot leave a key down.
use crate::{Edge, Event, Key, Position};

pub const BYTES: usize = 48;
const MAGIC: &[u8; 4] = b"BTW1";
const VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Fault {
    Size,
    Magic,
    Version,
    Fields,
    /// A record repeated, skipped or arrived out of order.
    Sequence,
    /// A record after the terminal one, or from another epoch.
    Closed,
    /// A handle rode with the record; none may.
    Handles,
}

/// The alert slider as a state, not as keys: one of three positions, or unknown while no single pin is low.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SliderState {
    Position(Position),
    Unknown,
}
impl SliderState {
    const fn code(self) -> u8 {
        match self {
            SliderState::Position(Position::Silent) => 0,
            SliderState::Position(Position::Vibrate) => 1,
            SliderState::Position(Position::Ring) => 2,
            SliderState::Unknown => 0xff,
        }
    }
    const fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            0 => SliderState::Position(Position::Silent),
            1 => SliderState::Position(Position::Vibrate),
            2 => SliderState::Position(Position::Ring),
            0xff => SliderState::Unknown,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Payload {
    Key(Event),
    Slider(SliderState),
    /// Terminates the worker: it is a cancellation, never a key release.
    Terminal,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Record {
    pub sequence: u64,
    pub epoch: u64,
    pub time_ns: u64,
    pub payload: Payload,
}

impl Record {
    pub fn encode(self) -> Result<[u8; BYTES], Fault> {
        if self.sequence == 0 || self.epoch == 0 || self.time_ns == 0 {
            return Err(Fault::Fields);
        }
        let mut b = [0u8; BYTES];
        b[..4].copy_from_slice(MAGIC);
        b[4..8].copy_from_slice(&VERSION.to_le_bytes());
        b[8..16].copy_from_slice(&self.sequence.to_le_bytes());
        b[16..24].copy_from_slice(&self.epoch.to_le_bytes());
        b[24..32].copy_from_slice(&self.time_ns.to_le_bytes());
        match self.payload {
            Payload::Key(e) => {
                b[32] = e.key.usage();
                b[33] = (e.edge == Edge::Press) as u8;
                b[36..40].copy_from_slice(&e.at_ms.to_le_bytes());
            }
            Payload::Terminal => b[34] = 1,
            Payload::Slider(state) => {
                b[34] = 2;
                b[32] = state.code();
            }
        }
        Ok(b)
    }

    pub fn decode(bytes: &[u8]) -> Result<Record, Fault> {
        if bytes.len() != BYTES {
            return Err(Fault::Size);
        }
        if &bytes[..4] != MAGIC {
            return Err(Fault::Magic);
        }
        if u32::from_le_bytes(bytes[4..8].try_into().unwrap()) != VERSION {
            return Err(Fault::Version);
        }
        let u64_at = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        let (sequence, epoch, time_ns) = (u64_at(8), u64_at(16), u64_at(24));
        let kind = bytes[34];
        if sequence == 0 || epoch == 0 || time_ns == 0 || kind > 2 || bytes[35] != 0 || bytes[40..].iter().any(|&b| b != 0) {
            return Err(Fault::Fields);
        }
        let payload = match kind {
            1 => {
                if bytes[32] != 0 || bytes[33] != 0 || bytes[36..40] != [0; 4] {
                    return Err(Fault::Fields);
                }
                Payload::Terminal
            }
            2 => {
                if bytes[33] != 0 || bytes[36..40] != [0; 4] {
                    return Err(Fault::Fields);
                }
                Payload::Slider(SliderState::from_code(bytes[32]).ok_or(Fault::Fields)?)
            }
            _ => {
                let key = Key::ALL.into_iter().find(|k| k.usage() == bytes[32]).ok_or(Fault::Fields)?;
                if bytes[33] > 1 {
                    return Err(Fault::Fields);
                }
                Payload::Key(Event { key, edge: if bytes[33] == 1 { Edge::Press } else { Edge::Release }, at_ms: u32::from_le_bytes(bytes[36..40].try_into().unwrap()) })
            }
        };
        Ok(Record { sequence, epoch, time_ns, payload })
    }
}

/// What the supervisor does with an accepted record.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Output {
    /// Send `Input::SeatKey { usage, state, modifiers: 0 }`.
    Key { usage: u8, pressed: bool },
    /// The slider moved or was first read; it is a state for the shell, never a key.
    Slider(SliderState),
    /// The worker ended: send a release for each usage in `release[..count]`, then nothing more.
    Terminal { release: [u8; 3], count: usize },
}

#[derive(Debug, Default)]
pub struct Receiver {
    epoch: u64,
    last: u64,
    closed: bool,
    down: [bool; 3],
    slider: Option<SliderState>,
}

impl Receiver {
    /// Accept one message: its bytes and the number of handles it carried.
    pub fn accept(&mut self, bytes: &[u8], handles: usize) -> Result<Output, Fault> {
        if handles != 0 {
            return Err(Fault::Handles);
        }
        if self.closed {
            return Err(Fault::Closed);
        }
        let r = Record::decode(bytes)?;
        if self.last == 0 {
            // The first record fixes the epoch and must be sequence 1.
            if r.sequence != 1 {
                return Err(Fault::Sequence);
            }
            self.epoch = r.epoch;
        } else if r.epoch != self.epoch {
            return Err(Fault::Closed);
        } else if r.sequence != self.last + 1 {
            return Err(Fault::Sequence);
        }
        self.last = r.sequence;
        match r.payload {
            Payload::Slider(state) => {
                self.slider = Some(state);
                Ok(Output::Slider(state))
            }
            Payload::Key(e) => {
                let pressed = e.edge == Edge::Press;
                // A press of a key already down, or a release of one that is up, is a worker fault.
                if self.down[e.key.index()] == pressed {
                    self.closed = true;
                    return Err(Fault::Fields);
                }
                self.down[e.key.index()] = pressed;
                Ok(Output::Key { usage: e.key.usage(), pressed })
            }
            Payload::Terminal => {
                self.closed = true;
                let mut release = [0u8; 3];
                let mut count = 0;
                for key in Key::ALL {
                    if self.down[key.index()] {
                        release[count] = key.usage();
                        count += 1;
                        self.down[key.index()] = false;
                    }
                }
                Ok(Output::Terminal { release, count })
            }
        }
    }

    /// Whether `bytes` is the first record of a new run of the worker: sequence 1 under an epoch other than the one
    /// this receiver has (a restarted worker takes a new epoch from its start time). Only after a first record.
    pub fn restarts(&self, bytes: &[u8]) -> bool {
        self.last != 0 && Record::decode(bytes).is_ok_and(|r| r.sequence == 1 && r.epoch != self.epoch)
    }

    /// A new run of the worker: what the old one held is released (as `abandon` gives it), and the next record must be
    /// the new run's first. The slider state stays until the new run's seed replaces it.
    pub fn restart(&mut self) -> Output {
        let released = self.abandon();
        *self = Self { slider: self.slider, ..Self::default() };
        released
    }

    /// The last slider state accepted.
    pub fn slider(&self) -> Option<SliderState> {
        self.slider
    }

    /// The worker vanished without a terminal record: what to release.
    pub fn abandon(&mut self) -> Output {
        let mut release = [0u8; 3];
        let mut count = 0;
        for key in Key::ALL {
            if self.down[key.index()] {
                release[count] = key.usage();
                count += 1;
            }
        }
        self.closed = true;
        self.down = [false; 3];
        Output::Terminal { release, count }
    }
}
