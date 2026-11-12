// SPDX-License-Identifier: GPL-2.0-or-later
//! Bounded inherited observations, not ownership of firmware or DMA memory.
use super::layout::{PAGE, PROFILE, WINDOWS};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Authority,
    Read,
    Changed,
    Clock,
    Deadline,
    Gone,
}
/// Linux apple_nvme_t8103_hw via apple,nvme-ans2; m1n1's 0x29120 is not a generation override.
/// Deliberately excluded from passive reads: read side effects/ack semantics not qualified.
pub const T8112_NVMMU_STATUS: u32 = 0x28120;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Register {
    pub page: usize,
    pub offset: u16,
}
// Ordinary control/address observations only: no mailbox, SQ/CQ doorbell, TCB_INVAL or TCB_STAT.
pub const CONTROL: [Register; 17] = [
    Register {
        page: 0,
        offset: 0x00,
    },
    Register {
        page: 0,
        offset: 0x04,
    },
    Register {
        page: 0,
        offset: 0x08,
    },
    Register {
        page: 0,
        offset: 0x14,
    },
    Register {
        page: 0,
        offset: 0x1c,
    },
    Register {
        page: 0,
        offset: 0x24,
    },
    Register {
        page: 0,
        offset: 0x28,
    },
    Register {
        page: 0,
        offset: 0x2c,
    },
    Register {
        page: 0,
        offset: 0x30,
    },
    Register {
        page: 0,
        offset: 0x34,
    },
    Register {
        page: 1,
        offset: 0x300,
    },
    Register {
        page: 2,
        offset: 0x100,
    },
    Register {
        page: 2,
        offset: 0x108,
    },
    Register {
        page: 2,
        offset: 0x10c,
    },
    Register {
        page: 2,
        offset: 0x110,
    },
    Register {
        page: 2,
        offset: 0x114,
    },
    Register {
        page: 3,
        offset: 0x44,
    },
];
/// A checked read-only capability set. Non-Copy; grants no firmware owner/release token.
pub struct ProbeAdmission {
    _private: (),
}
impl ProbeAdmission {
    pub fn new(profile: u64, infos: &[[u64; 6]; 5]) -> Result<Self, Error> {
        if profile != PROFILE {
            return Err(Error::Authority);
        }
        for (info, w) in infos.iter().zip(WINDOWS) {
            if info[0] != 8
                || info[1] != 0x31
                || info[2] != PAGE
                || info[3] != 2
                || info[5] != w.base
            {
                return Err(Error::Authority);
            }
        }
        Ok(Self { _private: () })
    }
}
pub fn readonly_memory(info: &[u64; 6]) -> bool {
    info[0] == 1 && info[2] == PAGE && info[1] & 9 == 9 && info[1] & 6 == 0
}
pub trait ReadHost {
    fn now(&mut self) -> u64;
    fn read32(&mut self, register: Register) -> Result<u32, Error>;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SartEntry {
    pub flags: u32,
    pub page: u32,
    pub pages: u32,
}
impl SartEntry {
    pub fn base(self) -> u64 {
        (self.page as u64) << 12
    }
    pub fn bytes(self) -> Option<u64> {
        (self.pages <= 0x3fff_ffff).then_some((self.pages as u64) << 12)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub control: [u32; 17],
    pub sart: [SartEntry; 16],
}
#[derive(Debug, PartialEq, Eq)]
pub enum Retention {
    InheritedUnknown,
}
#[derive(Debug)]
pub struct Observation {
    pub snapshot: Snapshot,
    pub retention: Retention,
}
// Always retain inherited backing, including disabled/empty-looking snapshots.
// Even two identical observations cannot prove absence of transient DMA.
pub fn observe(
    host: &mut impl ReadHost,
    _admission: ProbeAdmission,
    budget: u64,
) -> Result<Observation, Error> {
    if budget == 0 || budget > 100 {
        return Err(Error::Deadline);
    }
    let started = host.now();
    let deadline = started
        .checked_add(budget)
        .filter(|d| *d != u64::MAX)
        .ok_or(Error::Deadline)?;
    let mut last = started;
    fn read(
        h: &mut impl ReadHost,
        r: Register,
        last: &mut u64,
        deadline: u64,
    ) -> Result<u32, Error> {
        let now = h.now();
        if now < *last {
            return Err(Error::Clock);
        }
        *last = now;
        if now >= deadline {
            return Err(Error::Deadline);
        }
        let value = h.read32(r)?;
        if value == u32::MAX {
            return Err(Error::Gone);
        }
        Ok(value)
    }
    let mut passes = [Snapshot {
        control: [0; 17],
        sart: [SartEntry {
            flags: 0,
            page: 0,
            pages: 0,
        }; 16],
    }; 2];
    for pass in &mut passes {
        for (slot, r) in pass.control.iter_mut().zip(CONTROL) {
            *slot = read(host, r, &mut last, deadline)?;
        }
        for (i, entry) in pass.sart.iter_mut().enumerate() {
            entry.flags = read(
                host,
                Register {
                    page: 4,
                    offset: (i * 4) as u16,
                },
                &mut last,
                deadline,
            )?;
            entry.page = read(
                host,
                Register {
                    page: 4,
                    offset: (0x40 + i * 4) as u16,
                },
                &mut last,
                deadline,
            )?;
            entry.pages = read(
                host,
                Register {
                    page: 4,
                    offset: (0x80 + i * 4) as u16,
                },
                &mut last,
                deadline,
            )?;
        }
    }
    let now = host.now();
    if now < last {
        return Err(Error::Clock);
    }
    if now >= deadline {
        return Err(Error::Deadline);
    }
    if passes[0] != passes[1] {
        return Err(Error::Changed);
    }
    Ok(Observation {
        snapshot: passes[1],
        retention: Retention::InheritedUnknown,
    })
}
#[cfg(test)]
mod tests;
