// SPDX-License-Identifier: GPL-2.0-only
//! Private point-to-point SPMI owner protocol. The receiving endpoint determines the client profile.
use crate::Error;

pub const VERSION: u64 = 0;
pub const PERIPHERAL: u64 = 1;
pub const READ: u64 = 2;
pub const LAST_FAILURE_OP: u64 = 3;
pub const WRITE: u64 = 9;
pub const IRQ_ENABLE: u64 = 10;
pub const IRQ_STATUS: u64 = 11;
pub const IRQ_CLEAR: u64 = 12;
pub const IRQ_FOREIGN: u64 = 13;
pub const IRQ_EVENT: u64 = 14;
pub const IRQ_REARM: u64 = 15;
pub const VIBRA_PULSE: u64 = 16;
pub const VIBRA_OFF: u64 = 17;
pub const BOOTLOADER: u64 = 18;

/// Exactly one fresh reply channel accompanies a request. The deadline is an absolute monotonic time in ns.
pub const REQUEST_BYTES: usize = 32;
pub const REPLY_BYTES: usize = 16;
pub const RESET_NS: u64 = 500_000_000;

#[derive(Clone, Copy)]
pub struct Request {
    pub deadline: u64,
    pub op: u64,
    pub a: u64,
    pub b: u64,
}

impl Request {
    pub fn encode(self) -> [u8; REQUEST_BYTES] {
        let mut bytes = [0; REQUEST_BYTES];
        for (slot, value) in bytes
            .chunks_exact_mut(8)
            .zip([self.deadline, self.op, self.a, self.b])
        {
            slot.copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() != REQUEST_BYTES || word(bytes, 0) == 0 {
            return Err(Error::InvalidArgs);
        }
        Ok(Self {
            deadline: word(bytes, 0),
            op: word(bytes, 1),
            a: word(bytes, 2),
            b: word(bytes, 3),
        })
    }
}

fn word(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at * 8..at * 8 + 8].try_into().unwrap())
}

pub fn reply(result: Result<u64, Error>) -> [u8; REPLY_BYTES] {
    let (status, value) = match result {
        Ok(value) => (0, value),
        Err(error) => (error as i64, 0),
    };
    let mut bytes = [0; REPLY_BYTES];
    bytes[..8].copy_from_slice(&status.to_le_bytes());
    bytes[8..].copy_from_slice(&value.to_le_bytes());
    bytes
}

pub fn decode_reply(bytes: &[u8]) -> Result<u64, Error> {
    if bytes.len() != REPLY_BYTES {
        return Err(Error::InvalidArgs);
    }
    match (word(bytes, 0) as i64, word(bytes, 1)) {
        (0, value) => Ok(value),
        (status, 0) => Err(Error::from_status(status).unwrap_or(Error::InvalidArgs)),
        _ => Err(Error::InvalidArgs),
    }
}
