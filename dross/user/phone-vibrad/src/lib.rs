// SPDX-License-Identifier: GPL-2.0-only
//! `vibration/control`: what a client asks the phone's vibration service for, and the service's rules, free of
//! hardware so they are host-tested. The service (`src/main.rs`) holds the vibration grant (`PmicControl` profile 2)
//! and runs `qcom_spmi::controls::vibra_pulse` for each admitted request.
//!
//! Wire, 8 bytes each way, little endian. Request: `VIB1`, milliseconds (u16, 1..=200), strength (1..=20, of the
//! motor's 31 steps; stock uses 20), a zero byte. Reply: `VIB1`, status, then the haptics status, enable and play
//! registers read after the stop (zero unless the pulse ran).
#![no_std]
#[cfg(test)]
extern crate std;
#[cfg(test)]
mod tests;

pub const SERVICE: &str = "vibration/control";
pub const MAGIC: [u8; 4] = *b"VIB1";
pub const BYTES: usize = 8;
/// Longest pulse (`qcom_spmi::controls::HAP_MAX_MS`).
pub const MS_MAX: u16 = 200;
/// Strongest step: stock's amplitude, sample byte `0x28` (`qcom_spmi::controls::HAP_SAMPLE_MAX`).
pub const STRENGTH_MAX: u8 = 20;
/// Least time from the end of one pulse to the start of the next.
pub const GAP_NS: u64 = 500_000_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Status {
    /// The pulse ran and the motor is off.
    Done = 0,
    /// Less than `GAP_NS` since the last pulse ended; nothing ran.
    TooSoon = 1,
    /// Not a request, or outside the bounds; nothing ran.
    Invalid = 2,
    /// The motor refused (busy, short circuit) or a register failed; the module was switched off.
    Failed = 3,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Request {
    pub ms: u16,
    pub strength: u8,
}

impl Request {
    pub fn encode(self) -> [u8; BYTES] {
        let mut b = [0u8; BYTES];
        b[..4].copy_from_slice(&MAGIC);
        b[4..6].copy_from_slice(&self.ms.to_le_bytes());
        b[6] = self.strength;
        b
    }
    /// A request as it came, with the number of handles attached (any is invalid).
    pub fn decode(bytes: &[u8], handles: usize) -> Result<Request, Status> {
        if handles != 0 || bytes.len() != BYTES || bytes[..4] != MAGIC || bytes[7] != 0 {
            return Err(Status::Invalid);
        }
        let r = Request { ms: u16::from_le_bytes([bytes[4], bytes[5]]), strength: bytes[6] };
        if !(1..=MS_MAX).contains(&r.ms) || !(1..=STRENGTH_MAX).contains(&r.strength) {
            return Err(Status::Invalid);
        }
        Ok(r)
    }
    /// The haptics sample byte: amplitude in bits 5:1; overdrive and sign stay clear.
    pub fn sample(self) -> u8 {
        self.strength << 1
    }
}

/// Status, enable and play as read after the stop.
pub fn reply(status: Status, after: [u8; 3]) -> [u8; BYTES] {
    let mut b = [0u8; BYTES];
    b[..4].copy_from_slice(&MAGIC);
    b[4] = status as u8;
    b[5..].copy_from_slice(&after);
    b
}

pub fn decode_reply(bytes: &[u8]) -> Option<(Status, [u8; 3])> {
    if bytes.len() != BYTES || bytes[..4] != MAGIC {
        return None;
    }
    let status = [Status::Done, Status::TooSoon, Status::Invalid, Status::Failed].into_iter().find(|s| *s as u8 == bytes[4])?;
    Some((status, [bytes[5], bytes[6], bytes[7]]))
}

/// The gap between pulses, kept by the service whatever its clients ask.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pacing {
    last_end: Option<u64>,
}

impl Pacing {
    pub fn admits(&self, now_ns: u64) -> bool {
        self.last_end.is_none_or(|end| now_ns.saturating_sub(end) >= GAP_NS)
    }
    /// A pulse ended (or was attempted) at `now_ns`.
    pub fn ended(&mut self, now_ns: u64) {
        self.last_end = Some(now_ns);
    }
}
