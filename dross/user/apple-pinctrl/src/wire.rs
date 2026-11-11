// SPDX-License-Identifier: GPL-2.0-only
//! Private fixed-pin protocol: no pin, level, register, domain or handle input.
use crate::{
    MAX_DEADLINE_NS, Observation, PowerProof,
    engine::{Kind, LOCK},
    reset_asserted, reset_deasserted,
};
pub const REQUEST_BYTES: usize = 32;
pub const REPLY_BYTES: usize = 64;
const VERSION: u16 = 1;

#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    ReadState = 0,
    AssertReset = 1,
    DeassertReset = 2,
}
impl Operation {
    fn decode(v: u16) -> Option<Self> {
        match v {
            0 => Some(Self::ReadState),
            1 => Some(Self::AssertReset),
            2 => Some(Self::DeassertReset),
            _ => None,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub operation: Operation,
    pub id: u64,
    pub deadline: u64,
}
impl Request {
    pub fn encode(self) -> Option<[u8; REQUEST_BYTES]> {
        if self.id == 0 || self.deadline == u64::MAX {
            return None;
        }
        let mut b = [0; REQUEST_BYTES];
        b[..4].copy_from_slice(b"PNQ1");
        b[4..6].copy_from_slice(&VERSION.to_le_bytes());
        b[6..8].copy_from_slice(&(self.operation as u16).to_le_bytes());
        b[8..16].copy_from_slice(&self.id.to_le_bytes());
        b[16..24].copy_from_slice(&self.deadline.to_le_bytes());
        Some(b)
    }
    pub fn decode(b: &[u8], handles: usize, now: u64) -> Option<Self> {
        if b.len() != REQUEST_BYTES
            || handles != 0
            || b[..4] != *b"PNQ1"
            || b[24..] != [0; 8]
            || u16::from_le_bytes(b[4..6].try_into().ok()?) != VERSION
        {
            return None;
        }
        let v = Self {
            operation: Operation::decode(u16::from_le_bytes(b[6..8].try_into().ok()?))?,
            id: u64::from_le_bytes(b[8..16].try_into().ok()?),
            deadline: u64::from_le_bytes(b[16..24].try_into().ok()?),
        };
        (v.id != 0
            && v.deadline != u64::MAX
            && v.deadline > now
            && v.deadline - now <= MAX_DEADLINE_NS)
            .then_some(v)
    }
}

#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Ok = 0,
    Deadline = -1,
    Clock = -2,
    Power = -3,
    Hardware = -4,
    Locked = -5,
    InterruptMode = -6,
    NoOwnedAssertion = -7,
    Changed = -8,
    Readback = -9,
    Poisoned = -10,
}
impl Status {
    fn decode(v: i32) -> Option<Self> {
        Some(match v {
            0 => Self::Ok,
            -1 => Self::Deadline,
            -2 => Self::Clock,
            -3 => Self::Power,
            -4 => Self::Hardware,
            -5 => Self::Locked,
            -6 => Self::InterruptMode,
            -7 => Self::NoOwnedAssertion,
            -8 => Self::Changed,
            -9 => Self::Readback,
            -10 => Self::Poisoned,
            _ => return None,
        })
    }
}
impl From<Kind> for Status {
    fn from(k: Kind) -> Self {
        match k {
            Kind::Deadline => Self::Deadline,
            Kind::Clock => Self::Clock,
            Kind::Power => Self::Power,
            Kind::Hardware => Self::Hardware,
            Kind::Locked => Self::Locked,
            Kind::InterruptMode => Self::InterruptMode,
            Kind::NoOwnedAssertion => Self::NoOwnedAssertion,
            Kind::Changed => Self::Changed,
            Kind::Readback => Self::Readback,
            Kind::Poisoned => Self::Poisoned,
        }
    }
}
fn valid(o: Observation, request: Request) -> bool {
    if !o.bank_active_stable()
        || o.raw & LOCK != 0
        || matches!((o.raw >> 1) & 7, 2..=6)
        || o.reset_asserted != reset_asserted(o.raw)
        || (o.owner_asserted && !o.reset_asserted)
        || o.measured_ns >= request.deadline
    {
        return false;
    }
    match request.operation {
        Operation::ReadState => true,
        Operation::AssertReset => o.reset_asserted && o.owner_asserted,
        Operation::DeassertReset => !o.owner_asserted && reset_deasserted(o.raw),
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reply {
    pub status: Status,
    pub observation: Option<Observation>,
}
impl Reply {
    pub fn encode(self, request: Request) -> Option<[u8; REPLY_BYTES]> {
        if (self.status == Status::Ok) != self.observation.is_some() {
            return None;
        }
        let mut b = [0; REPLY_BYTES];
        b[..4].copy_from_slice(b"PNP1");
        b[4..6].copy_from_slice(&VERSION.to_le_bytes());
        b[6..8].copy_from_slice(&(request.operation as u16).to_le_bytes());
        b[8..16].copy_from_slice(&request.id.to_le_bytes());
        b[16..20].copy_from_slice(&(self.status as i32).to_le_bytes());
        b[48..56].copy_from_slice(&request.deadline.to_le_bytes());
        if let Some(o) = self.observation {
            if !valid(o, request) {
                return None;
            }
            let flags = (o.reset_asserted as u32)
                | ((o.owner_asserted as u32) << 1)
                | ((o.uncertain as u32) << 2)
                | ((o.power.uncertain as u32) << 3);
            b[20..24].copy_from_slice(&flags.to_le_bytes());
            b[24..28].copy_from_slice(&o.raw.to_le_bytes());
            b[28..32].copy_from_slice(&o.power.raw.to_le_bytes());
            b[32..40].copy_from_slice(&o.measured_ns.to_le_bytes());
            b[40..48].copy_from_slice(&o.power.measured_ns.to_le_bytes());
        }
        Some(b)
    }
    pub fn decode(
        b: &[u8],
        handles: usize,
        request: Request,
        started: u64,
        now: u64,
    ) -> Option<Self> {
        if b.len() != REPLY_BYTES
            || handles != 0
            || b[..4] != *b"PNP1"
            || b[56..] != [0; 8]
            || u16::from_le_bytes(b[4..6].try_into().ok()?) != VERSION
            || u16::from_le_bytes(b[6..8].try_into().ok()?) != request.operation as u16
            || u64::from_le_bytes(b[8..16].try_into().ok()?) != request.id
            || u64::from_le_bytes(b[48..56].try_into().ok()?) != request.deadline
            || now < started
            || now >= request.deadline
        {
            return None;
        }
        let status = Status::decode(i32::from_le_bytes(b[16..20].try_into().ok()?))?;
        if status != Status::Ok {
            return (b[20..48] == [0; 28]).then_some(Self {
                status,
                observation: None,
            });
        }
        let flags = u32::from_le_bytes(b[20..24].try_into().ok()?);
        if flags & !15 != 0 {
            return None;
        }
        let o = Observation {
            raw: u32::from_le_bytes(b[24..28].try_into().ok()?),
            measured_ns: u64::from_le_bytes(b[32..40].try_into().ok()?),
            reset_asserted: flags & 1 != 0,
            owner_asserted: flags & 2 != 0,
            uncertain: flags & 4 != 0,
            power: PowerProof {
                raw: u32::from_le_bytes(b[28..32].try_into().ok()?),
                measured_ns: u64::from_le_bytes(b[40..48].try_into().ok()?),
                uncertain: flags & 8 != 0,
            },
        };
        (valid(o, request) && o.power.measured_ns >= started && o.measured_ns <= now).then_some(
            Self {
                status,
                observation: Some(o),
            },
        )
    }
}
