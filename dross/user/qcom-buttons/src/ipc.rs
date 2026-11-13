// SPDX-License-Identifier: GPL-2.0-only
//! Private key-worker records, the key counterpart of `qcom_platform::touch_ipc`: one worker sends them to the one
//! supervisor that owns the desktop seat, which turns each into an `Input::SeatKey`. The record carries a sequence number
//! from 1 with no gaps, a nonzero epoch and a nonzero time; a terminal record ends the worker, and the receiver then
//! says which keys the supervisor must release so a dead worker cannot leave a key down.
use crate::{Edge, Event, Key};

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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Record {
    pub sequence: u64,
    pub epoch: u64,
    pub time_ns: u64,
    /// None terminates the worker: it is a cancellation, never a key release.
    pub event: Option<Event>,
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
        match self.event {
            Some(e) => {
                b[32] = e.key.usage();
                b[33] = (e.edge == Edge::Press) as u8;
                b[36..40].copy_from_slice(&e.at_ms.to_le_bytes());
            }
            None => b[34] = 1,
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
        let terminal = bytes[34];
        if sequence == 0 || epoch == 0 || time_ns == 0 || terminal > 1 || bytes[35] != 0 || bytes[40..].iter().any(|&b| b != 0) {
            return Err(Fault::Fields);
        }
        let event = if terminal == 1 {
            if bytes[32] != 0 || bytes[33] != 0 || bytes[36..40] != [0; 4] {
                return Err(Fault::Fields);
            }
            None
        } else {
            let key = Key::ALL.into_iter().find(|k| k.usage() == bytes[32]).ok_or(Fault::Fields)?;
            if bytes[33] > 1 {
                return Err(Fault::Fields);
            }
            Some(Event { key, edge: if bytes[33] == 1 { Edge::Press } else { Edge::Release }, at_ms: u32::from_le_bytes(bytes[36..40].try_into().unwrap()) })
        };
        Ok(Record { sequence, epoch, time_ns, event })
    }
}

/// What the supervisor does with an accepted record.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Output {
    /// Send `Input::SeatKey { usage, state, modifiers: 0 }`.
    Key { usage: u8, pressed: bool },
    /// The worker ended: send a release for each usage in `release[..count]`, then nothing more.
    Terminal { release: [u8; 3], count: usize },
}

#[derive(Debug, Default)]
pub struct Receiver {
    epoch: u64,
    last: u64,
    closed: bool,
    down: [bool; 3],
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
        match r.event {
            Some(e) => {
                let pressed = e.edge == Edge::Press;
                // A press of a key already down, or a release of one that is up, is a worker fault.
                if self.down[e.key.index()] == pressed {
                    self.closed = true;
                    return Err(Fault::Fields);
                }
                self.down[e.key.index()] = pressed;
                Ok(Output::Key { usage: e.key.usage(), pressed })
            }
            None => {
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
