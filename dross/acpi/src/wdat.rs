//! ACPI Watchdog Action Table. Pure parsing and register-write planning; callers own hardware access.
//! Layout and instruction semantics follow ACPICA's actbl3.h and the WDAT specification.

use crate::{Error, Gas, Header, Sdt, u32_at};

pub const RESET: u8 = 1;
pub const GET_COUNTDOWN: u8 = 4;
pub const SET_COUNTDOWN: u8 = 6;
pub const SET_RUNNING: u8 = 9;
pub const GET_RUNNING: u8 = 8;
pub const SET_STOPPED: u8 = 11;
pub const SET_REBOOT: u8 = 17;

#[derive(Debug, PartialEq, Eq)]
pub enum WdatError {
    Table(Error),
    Invalid,
    Unsupported,
    MissingAction,
}

impl From<Error> for WdatError {
    fn from(e: Error) -> Self {
        Self::Table(e)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Instruction {
    pub action: u8,
    pub opcode: u8,
    pub register: Gas,
    pub value: u32,
    pub mask: u32,
}

impl Instruction {
    /// Only naturally aligned 8/16/32-bit memory or port accesses are supported.
    pub fn validate_write(&self) -> Result<(), WdatError> {
        self.validate_access()?;
        if !matches!(self.opcode & 0x7f, 2 | 3) {
            return Err(WdatError::Unsupported);
        }
        Ok(())
    }

    pub fn validate_access(&self) -> Result<(), WdatError> {
        let g = self.register;
        let bits = match g.access_size {
            1 => 8,
            2 => 16,
            3 => 32,
            _ => return Err(WdatError::Unsupported),
        };
        if !matches!(g.space, Gas::MEMORY | Gas::IO) || self.opcode & 0x7f > 3 {
            return Err(WdatError::Unsupported);
        }
        if g.address == 0
            || g.address % (bits / 8) != 0
            || (g.space == Gas::IO && g.address + bits / 8 > 0x10000)
            || g.bit_width == 0
            || g.bit_width as u64 > bits
            || g.bit_offset as u64 >= bits
            || (self.mask as u64) << g.bit_offset >= 1u64 << bits
        {
            return Err(WdatError::Invalid);
        }
        Ok(())
    }

    /// `old` is read only for preserve-register instructions. Masks are shifted after selecting the value.
    pub fn write_value(&self, old: u32, countdown: u32) -> u32 {
        let value = if self.opcode & 0x7f == 3 {
            countdown
        } else {
            self.value
        };
        let mask = self.mask << self.register.bit_offset;
        let bits = (value & self.mask) << self.register.bit_offset;
        bits | if self.opcode & 0x80 != 0 {
            old & !mask
        } else {
            0
        }
    }
}

pub struct Wdat<'a> {
    entries: &'a [u8],
    pub period_ms: u32,
    pub min_count: u32,
    pub max_count: u32,
}

impl<'a> Wdat<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, WdatError> {
        let t = Sdt::expect(bytes, b"WDAT")?;
        if !t.checksum_ok {
            return Err(Error::BadChecksum.into());
        }
        // Header Length counts the watchdog header after the common ACPI header.
        let start = Header::LEN
            .checked_add(u32_at(t.bytes, 36)? as usize)
            .ok_or(WdatError::Invalid)?;
        if start < 68 || t.bytes.len() < 68 || t.bytes[60] & 1 == 0 {
            return Err(WdatError::Invalid);
        }
        let count = u32_at(t.bytes, 64)? as usize;
        let end = start
            .checked_add(count.checked_mul(24).ok_or(WdatError::Invalid)?)
            .ok_or(WdatError::Invalid)?;
        let entries = t.bytes.get(start..end).ok_or(Error::Truncated)?;
        let w = Self {
            entries,
            period_ms: u32_at(t.bytes, 48)?,
            max_count: u32_at(t.bytes, 52)?,
            min_count: u32_at(t.bytes, 56)?,
        };
        if w.period_ms == 0 || w.min_count > w.max_count {
            return Err(WdatError::Invalid);
        }
        Ok(w)
    }

    pub fn instructions(&self, action: u8) -> impl Iterator<Item = Instruction> + '_ {
        self.entries
            .chunks_exact(24)
            .filter(move |e| e[0] == action)
            .map(|e| Instruction {
                action: e[0],
                opcode: e[1],
                register: Gas::parse(e, 4).unwrap(),
                value: u32_at(e, 16).unwrap(),
                mask: u32_at(e, 20).unwrap(),
            })
    }

    /// Validate every instruction of all required actions before performing any hardware writes.
    pub fn validate_arm(&self, seconds: u32) -> Result<u32, WdatError> {
        let count = (seconds as u64 * 1000).div_ceil(self.period_ms as u64);
        if count < self.min_count as u64 || count > self.max_count as u64 {
            return Err(WdatError::Invalid);
        }
        for action in [SET_STOPPED, SET_REBOOT, SET_COUNTDOWN, RESET, SET_RUNNING] {
            let mut found = false;
            for i in self.instructions(action) {
                found = true;
                i.validate_write()?;
                if i.opcode & 0x7f == 3 && count & !(i.mask as u64) != 0 {
                    return Err(WdatError::Invalid);
                }
            }
            if !found {
                return Err(WdatError::MissingAction);
            }
        }
        Ok(count as u32)
    }
}
