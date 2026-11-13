//! One message, one byte of type, bounded, and nothing undefined is invented.
//!
//! Every decoder here answers `Err` to anything it does not recognise: a length
//! that does not match its type, a trailing byte, a discriminant that has never
//! been assigned, a coordinate outside the world. The alternative - a decoder
//! that defaults - turns a protocol disagreement into a plausible position, and a
//! plausible wrong position is worse than no position, because the app has no
//! reason to doubt it.

use alloc::vec::Vec;

/// The largest message this protocol can carry. Positions are fixed-size, so
/// this bounds a reader's buffer with room to spare rather than growing with
/// anything a modem decides.
pub const MAX_MESSAGE: usize = 64;

/// Where the service stands, when it is not reporting a position.
///
/// These are deliberately separate. `Searching` and `NoTime` both mean "nothing
/// to show yet", and they ask an app for different words: the first is normal
/// and may be waited out, the second says the daemon cannot yet turn a fix into
/// a time, which is a thing the user may be able to fix.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum State {
    /// Asking, and nothing yet. The ordinary state of a cold modem.
    Searching = 1,
    /// A fix exists, but the daemon has no credible UTC to stamp it with, so it
    /// has not reported one. Assistance is what removes this state.
    NoTime = 2,
    /// No session: no modem, no service announcement, or the modem restarted and
    /// the ports moved. Not the same as searching, because waiting will not help.
    Unavailable = 3,
}

impl State {
    fn from_byte(b: u8) -> Option<Self> {
        match b {
            1 => Some(Self::Searching),
            2 => Some(Self::NoTime),
            3 => Some(Self::Unavailable),
            _ => None,
        }
    }
}

/// A position, in the units a position is defined in.
///
/// Degrees times ten million fit an `i32` and are what every other system
/// exchanges; centimetres for altitude and accuracy stay integers so that no
/// listener and the daemon can disagree by rounding. A value is never rounded
/// into existence here: the producer rounds, or it sends the accuracy it has.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Position {
    /// Latitude in 1e-7 degrees, north positive.
    pub latitude_e7: i32,
    /// Longitude in 1e-7 degrees, east positive.
    pub longitude_e7: i32,
    /// Altitude above the WGS84 ellipsoid, in centimetres.
    pub altitude_cm: i32,
    /// Horizontal accuracy, in centimetres. What the modem claimed, not what a
    /// listener would like.
    pub accuracy_cm: u32,
    /// Satellites used for the fix. The one number a user reads as "is it
    /// really working", and the one a modem will say.
    pub satellites: u8,
    /// UTC of the fix, in milliseconds since the epoch.
    pub utc_ms: u64,
}

impl Position {
    /// Whether the coordinates could be a place on Earth.
    ///
    /// A decoder rejects what this rejects, and nothing more. It is deliberately
    /// not a check for "has the modem actually fixed": zero is a valid
    /// coordinate, an unmeasured fix reports it, and a protocol that reserved one
    /// of the world's places to mean "nothing yet" would make a real position off
    /// the coast of Ghana unspeakable. That question belongs to `State`, which
    /// says so in words - which is why `State` exists.
    pub fn plausible(&self) -> bool {
        self.latitude_e7.checked_abs().is_some_and(|v| v <= 90 * 10_000_000)
            && self.longitude_e7.checked_abs().is_some_and(|v| v <= 180 * 10_000_000)
    }
}

/// What may be said on the wire, in either direction.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Message {
    /// An app asks to be told, at no more than this interval. A daemon may
    /// report less often; never more.
    Subscribe { report_ms: u32 },
    /// An app stops caring. The daemon releases the modem's session when nobody
    /// is listening, because a session is a radio and a radio is a battery.
    Unsubscribe,
    /// Where the service stands. Carries no position, because there isn't one.
    Status { state: State },
    /// A position. The only message that carries coordinates.
    Position(Position),
}

const SUBSCRIBE: u8 = 1;
const UNSUBSCRIBE: u8 = 2;
const STATUS: u8 = 3;
const POSITION: u8 = 4;

/// A reason a byte sequence is not a message.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    /// Fewer bytes than the type requires.
    Short,
    /// More bytes than the type allows, or more than `MAX_MESSAGE`.
    Long,
    /// A first byte that has never been a message.
    Unknown,
    /// Well-formed bytes whose values cannot be meant: a state that is not one
    /// of the three, or a coordinate off the planet.
    Value,
}

/// Writing is infallible because every message is a fixed shape.
pub trait Encode {
    fn encode(&self, out: &mut Vec<u8>);
}

/// Reading is total: it either returns a message or says why not.
pub trait Decode: Sized {
    fn decode(bytes: &[u8]) -> Result<Self, Error>;
}

fn put(out: &mut Vec<u8>, value: u64, width: usize) {
    for i in 0..width {
        out.push((value >> (8 * i)) as u8);
    }
}

/// Reads a little-endian integer of `width` bytes, refusing to read past the
/// end rather than treating a missing byte as zero.
fn get(bytes: &[u8], at: &mut usize, width: usize) -> Result<u64, Error> {
    let end = at.checked_add(width).ok_or(Error::Short)?;
    if end > bytes.len() {
        return Err(Error::Short);
    }
    let mut value = 0u64;
    for i in 0..width {
        value |= (bytes[*at + i] as u64) << (8 * i);
    }
    *at = end;
    Ok(value)
}

fn signed(value: u64, width: usize) -> i64 {
    let shift = 64 - 8 * width;
    ((value as i64) << shift) >> shift
}

impl Encode for Message {
    fn encode(&self, out: &mut Vec<u8>) {
        out.clear();
        match self {
            Self::Subscribe { report_ms } => {
                out.push(SUBSCRIBE);
                put(out, u64::from(*report_ms), 4);
            }
            Self::Unsubscribe => out.push(UNSUBSCRIBE),
            Self::Status { state } => {
                out.push(STATUS);
                out.push(*state as u8);
            }
            Self::Position(p) => {
                out.push(POSITION);
                put(out, p.latitude_e7 as u64, 4);
                put(out, p.longitude_e7 as u64, 4);
                put(out, p.altitude_cm as u64, 4);
                put(out, u64::from(p.accuracy_cm), 4);
                out.push(p.satellites);
                put(out, p.utc_ms, 8);
            }
        }
    }
}

impl Decode for Message {
    fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.is_empty() {
            return Err(Error::Short);
        }
        if bytes.len() > MAX_MESSAGE {
            return Err(Error::Long);
        }
        let mut at = 1usize;
        match bytes[0] {
            SUBSCRIBE => {
                let report_ms = get(bytes, &mut at, 4)? as u32;
                if at != bytes.len() {
                    return Err(Error::Long);
                }
                Ok(Self::Subscribe { report_ms })
            }
            UNSUBSCRIBE => {
                if at != bytes.len() {
                    return Err(Error::Long);
                }
                Ok(Self::Unsubscribe)
            }
            STATUS => {
                let state = State::from_byte(get(bytes, &mut at, 1)? as u8).ok_or(Error::Value)?;
                if at != bytes.len() {
                    return Err(Error::Long);
                }
                Ok(Self::Status { state })
            }
            POSITION => {
                let position = Position {
                    latitude_e7: signed(get(bytes, &mut at, 4)?, 4) as i32,
                    longitude_e7: signed(get(bytes, &mut at, 4)?, 4) as i32,
                    altitude_cm: signed(get(bytes, &mut at, 4)?, 4) as i32,
                    accuracy_cm: get(bytes, &mut at, 4)? as u32,
                    satellites: get(bytes, &mut at, 1)? as u8,
                    utc_ms: get(bytes, &mut at, 8)?,
                };
                if at != bytes.len() {
                    return Err(Error::Long);
                }
                // The service does not get to say a place that is not a place.
                if !position.plausible() {
                    return Err(Error::Value);
                }
                Ok(Self::Position(position))
            }
            _ => Err(Error::Unknown),
        }
    }
}
