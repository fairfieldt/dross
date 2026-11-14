// SPDX-License-Identifier: GPL-2.0-or-later
//! Private owner endpoints. Endpoint admission fixes the domain set; packet
//! bytes cannot acquire authority. No handles or register offsets on the wire.
use crate::{
    Domain,
    engine::{Fault, MAX_DEADLINE_NS, Observation},
};
pub const REQUEST_BYTES: usize = 32;
pub const REPLY_BYTES: usize = 40;
const REQUEST_MAGIC: [u8; 4] = *b"PGR1";
const REPLY_MAGIC: [u8; 4] = *b"PGS1";

#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    ReadState = 0,
    EnsureOn = 1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Authority {
    Audio,
    Wifi,
    Observe,
}
impl Authority {
    pub fn permits(self, domain: Domain, operation: Operation) -> bool {
        match self {
            Self::Audio => {
                matches!(domain, Domain::I2c1 | Domain::I2c3 | Domain::AudioDma | Domain::Mca1 | Domain::Mca2 | Domain::Mca0)
                    || (domain == Domain::Gpio && operation == Operation::ReadState)
            }
            Self::Wifi => domain == Domain::PcieGp,
            Self::Observe => operation == Operation::ReadState,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub operation: Operation,
    pub domain: Domain,
    pub id: u64,
    pub deadline: u64,
}
impl Request {
    pub fn encode(self) -> Option<[u8; REQUEST_BYTES]> {
        if self.id == 0 || self.deadline == u64::MAX {
            return None;
        }
        let mut b = [0; REQUEST_BYTES];
        b[..4].copy_from_slice(&REQUEST_MAGIC);
        b[4..6].copy_from_slice(&(self.operation as u16).to_le_bytes());
        b[6..8].copy_from_slice(&(self.domain as u16).to_le_bytes());
        b[8..16].copy_from_slice(&self.id.to_le_bytes());
        b[16..24].copy_from_slice(&self.deadline.to_le_bytes());
        Some(b)
    }
    pub fn decode(b: &[u8], handles: usize, now: u64) -> Option<Self> {
        if b.len() != REQUEST_BYTES || handles != 0 || b[..4] != REQUEST_MAGIC || b[24..] != [0; 8]
        {
            return None;
        }
        let operation = match u16::from_le_bytes(b[4..6].try_into().ok()?) {
            0 => Operation::ReadState,
            1 => Operation::EnsureOn,
            _ => return None,
        };
        let domain = Domain::decode(u16::from_le_bytes(b[6..8].try_into().ok()?))?;
        let id = u64::from_le_bytes(b[8..16].try_into().ok()?);
        let deadline = u64::from_le_bytes(b[16..24].try_into().ok()?);
        if id == 0 || deadline <= now || deadline == u64::MAX || deadline - now > MAX_DEADLINE_NS {
            return None;
        }
        Some(Self {
            operation,
            domain,
            id,
            deadline,
        })
    }
}

#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Ok = 0,
    Denied = -1,
    Deadline = -2,
    ResetOrDisabled = -3,
    Hardware = -4,
    Poisoned = -5,
}
impl From<Fault> for Status {
    fn from(f: Fault) -> Self {
        match f {
            Fault::Deadline => Self::Deadline,
            Fault::ResetOrDisabled => Self::ResetOrDisabled,
            Fault::Hardware => Self::Hardware,
            Fault::Poisoned => Self::Poisoned,
            Fault::ReadOnly => Self::Denied,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reply {
    pub status: Status,
    pub observation: Option<Observation>,
}
impl Reply {
    pub fn encode(self, request: Request) -> [u8; REPLY_BYTES] {
        let mut b = [0; REPLY_BYTES];
        b[..4].copy_from_slice(&REPLY_MAGIC);
        b[4..6].copy_from_slice(&(request.operation as u16).to_le_bytes());
        b[6..8].copy_from_slice(&(request.domain as u16).to_le_bytes());
        b[8..16].copy_from_slice(&request.id.to_le_bytes());
        b[16..20].copy_from_slice(&(self.status as i32).to_le_bytes());
        if let Some(o) = self.observation {
            b[20..24].copy_from_slice(&o.raw.to_le_bytes());
            b[24..32].copy_from_slice(&o.measured_ns.to_le_bytes());
            b[32..36].copy_from_slice(&(1u32 | ((o.uncertain as u32) << 1)).to_le_bytes());
        }
        b
    }
    pub fn decode(b: &[u8], handles: usize, request: Request, now: u64) -> Option<Self> {
        if b.len() != REPLY_BYTES
            || handles != 0
            || b[..4] != REPLY_MAGIC
            || b[36..] != [0; 4]
            || b[4..6] != (request.operation as u16).to_le_bytes()
            || b[6..8] != (request.domain as u16).to_le_bytes()
            || b[8..16] != request.id.to_le_bytes()
            || now >= request.deadline
        {
            return None;
        }
        let status = match i32::from_le_bytes(b[16..20].try_into().ok()?) {
            0 => Status::Ok,
            -1 => Status::Denied,
            -2 => Status::Deadline,
            -3 => Status::ResetOrDisabled,
            -4 => Status::Hardware,
            -5 => Status::Poisoned,
            _ => return None,
        };
        let raw = u32::from_le_bytes(b[20..24].try_into().ok()?);
        let measured_ns = u64::from_le_bytes(b[24..32].try_into().ok()?);
        let flags = u32::from_le_bytes(b[32..36].try_into().ok()?);
        let observation = if status == Status::Ok {
            if flags & !3 != 0
                || flags & 1 == 0
                || measured_ns > now
                || measured_ns >= request.deadline
            {
                return None;
            }
            if request.operation == Operation::EnsureOn
                && (request.domain == Domain::Gpio
                    || flags & 2 != 0
                    || raw & ((1 << 31) | (1 << 28) | (1 << 11) | (1 << 10) | 255) != 255)
            {
                return None;
            }
            Some(Observation {
                raw,
                measured_ns,
                uncertain: flags & 2 != 0,
            })
        } else {
            if raw != 0 || measured_ns != 0 || flags != 0 {
                return None;
            }
            None
        };
        Some(Self {
            status,
            observation,
        })
    }
}

#[cfg(test)]
mod tests;
