//! WLFW WLAN configuration, using ath10k's real QMI schema. No MMIO side effects.
use crate::{Error, Result, qmi::Builder};
use alloc::vec::Vec;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Direction {
    None = 0,
    In = 1,
    Out = 2,
    InOut = 3,
    HostOnly = 4,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Pipe {
    pub number: u32,
    pub direction: Direction,
    pub entries: u32,
    pub max_bytes: u32,
    pub flags: u32,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Service {
    pub id: u32,
    pub direction: Direction,
    pub pipe: u32,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Shadow {
    pub pipe: u16,
    pub offset: u16,
}
#[derive(Clone, Copy)]
pub struct Configuration<'a> {
    pub pipes: &'a [Pipe],
    pub services: &'a [Service],
    pub shadows: &'a [Shadow],
}
impl Configuration<'_> {
    pub(crate) fn encode(self, b: &mut Builder) -> Result<()> {
        if self.pipes.is_empty() || self.pipes.len() > 12 || self.services.len() > 24 || self.shadows.len() > 24 {
            return Err(Error::Length);
        }
        for (n, p) in self.pipes.iter().enumerate() {
            if p.number >= 12 || p.flags & !0x1f != 0 || self.pipes[..n].iter().any(|old| old.number == p.number) {
                return Err(Error::Range);
            }
            if p.direction == Direction::HostOnly {
                if p.entries != 0 || p.max_bytes != 0 {
                    return Err(Error::Range);
                }
            } else if !p.entries.is_power_of_two() || p.entries > 4096 || p.max_bytes == 0 || p.max_bytes > 65535 {
                return Err(Error::Range);
            }
        }
        for (n, s) in self.services.iter().enumerate() {
            // snoc.c's map ends with an all-zero entry that Linux sends too, and
            // maps TEST_RAW_STREAMS OUT twice (pipes 0 and 5); only an identical
            // repeated entry is refused.
            let terminator = *s == Service { id: 0, direction: Direction::None, pipe: 0 };
            if terminator {
                if n + 1 != self.services.len() {
                    return Err(Error::Range);
                }
                continue;
            }
            if !matches!(s.direction, Direction::In | Direction::Out)
                || !self.pipes.iter().any(|p| p.number == s.pipe)
                || self.services[..n].contains(s)
            {
                return Err(Error::Range);
            }
        }
        for (n, s) in self.shadows.iter().enumerate() {
            if s.pipe >= 12 || (s.offset != 0x3c && s.offset != 0x40) || self.shadows[..n].iter().any(|old| old == s) {
                return Err(Error::Range);
            }
        }
        let mut value = Vec::new();
        value.push(self.pipes.len() as u8);
        for p in self.pipes {
            for word in [p.number, p.direction as u32, p.entries, p.max_bytes, p.flags] {
                value.extend_from_slice(&word.to_le_bytes());
            }
        }
        b.field(0x11, &value)?;
        value.clear();
        value.push(self.services.len() as u8);
        for s in self.services {
            for word in [s.id, s.direction as u32, s.pipe] {
                value.extend_from_slice(&word.to_le_bytes());
            }
        }
        b.field(0x12, &value)?;
        value.clear();
        value.push(self.shadows.len() as u8);
        for s in self.shadows {
            value.extend_from_slice(&s.pipe.to_le_bytes());
            value.extend_from_slice(&s.offset.to_le_bytes());
        }
        b.field(0x13, &value)
    }
}
