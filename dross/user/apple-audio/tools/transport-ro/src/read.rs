// SPDX-License-Identifier: GPL-2.0-only
//! Finite RO load plan. No store method or register offset on a public wire.
use crate::inventory::{POWER, WINDOWS};
use alloc::vec::Vec;
pub const LIMIT_NS: u64 = 1_000_000_000;
pub const MAX_SAMPLES: usize = 1024;
pub const GROUPS: usize = 13;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum Fault {
    Io = 1,
    Clock = 2,
    Deadline = 3,
    Power = 4,
    Shutdown = 5,
    Changed = 6,
    ClockOff = 7,
    SidCount = 8,
    Bounds = 9,
    Allocation = 10,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Register {
    pub page: u16,
    pub offset: u16,
    pub width: u8,
}
impl Register {
    pub const fn word(page: u16, offset: u16) -> Self {
        Self {
            page,
            offset,
            width: 4,
        }
    }
    pub fn allowed(self) -> bool {
        let p = self.page as usize;
        let o = self.offset;
        if p >= WINDOWS.len()
            || !matches!(self.width, 4 | 8)
            || o as u64 + self.width as u64 > 4096
            || o % (self.width as u16) != 0
        {
            return false;
        }
        match p {
            0 => self.width == 4 && POWER[..12].iter().any(|v| v.1 == o as u32),
            1 => self.width == 4 && [44, 352].contains(&o),
            2 => {
                if o == 0x70 {
                    self.width == 8
                } else {
                    self.width == 4
                        && ([0, 8, 0x94, 0x98].contains(&o) || (0x30..=0x5c).contains(&o))
                }
            }
            3..=5 => {
                let local = o % 0x200;
                self.width == 4
                    && ([0, 0x40, 0x50, 0x54, 0x64, 0x70, 0x74].contains(&local)
                        || (0x10..=0x2c).contains(&local))
            }
            6 => {
                self.width == 4
                    && ([0, 4, 8, 12, 0x80, 0x100, 0x104, 0x170, 0x174, 0x200, 0x208].contains(&o)
                        || (0xc00..=0xc1c).contains(&o))
            }
            7 => self.width == 4 && ((0..=0x3fc).contains(&o) || (0x400..=0x7fc).contains(&o)),
            8..=10 => self.width == 4 && [0, 4, 8, 12, 16].contains(&o),
            11..=13 => {
                self.width == 4
                    && ([
                        0, 4, 0x100, 0x104, 0x108, 0x10c, 0x600, 0x604, 0x608, 0x300, 0x304, 0x308,
                        0x30c, 0x310, 0x314, 0x318, 0x400, 0x404, 0x408, 0x40c, 0x410, 0x414,
                    ]
                    .contains(&o))
            }
            14..=19 => self.width == 4 && o == 0,
            _ => false,
        }
    }
}
pub trait ReadIo {
    fn now(&mut self) -> u64;
    /// Native adapter checks Register::allowed again at the volatile boundary.
    fn load(&mut self, register: Register) -> Result<u64, Fault>;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    pub register: Register,
    pub raw: u64,
    pub started: u64,
    pub finished: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Group {
    pub status: u16,
    pub first: u16,
    pub count: u16,
}
#[derive(Debug)]
pub struct Capture {
    pub epoch: u64,
    pub started: u64,
    pub finished: u64,
    pub deadline: u64,
    pub ram_only: bool,
    pub groups: [Group; GROUPS],
    pub samples: Vec<Sample>,
    pub fault: Option<Fault>,
}
struct Engine<'a, I> {
    io: &'a mut I,
    last: u64,
    deadline: u64,
    samples: Vec<Sample>,
}
const GPIO: u16 = 1;
const AUDIO: u16 = GPIO | (1 << 1) | (1 << 2) | (1 << 3) | (1 << 5) | (1 << 8);
const DART: u16 = GPIO | (1 << 1) | (1 << 2) | (1 << 3) | (1 << 4) | (1 << 5) | (1 << 6) | (1 << 7);
pub const fn active(raw: u32) -> bool {
    raw & 255 == 255 && raw & ((1 << 31) | (1 << 28) | (1 << 11) | (1 << 10)) == 0
}
pub const fn shutdown_low(raw: u32) -> bool {
    raw & (1 << 21) == 0 && (raw >> 5) & 3 == 0 && (raw >> 1) & 7 == 1 && raw & 1 == 0
}
impl<I: ReadIo> Engine<'_, I> {
    fn tick(&mut self) -> Result<u64, Fault> {
        let n = self.io.now();
        if n < self.last {
            return Err(Fault::Clock);
        }
        self.last = n;
        if n >= self.deadline {
            return Err(Fault::Deadline);
        }
        Ok(n)
    }
    fn raw(&mut self, r: Register) -> Result<u64, Fault> {
        self.tick()?;
        if !r.allowed() {
            return Err(Fault::Bounds);
        }
        let raw = self.io.load(r)?;
        self.tick()?;
        if r.width == 4 && raw > u32::MAX as u64 {
            return Err(Fault::Bounds);
        }
        Ok(raw)
    }
    fn guard(
        &mut self,
        mask: u16,
        clock: Option<usize>,
    ) -> Result<([u32; 12], u32, [u32; 5]), Fault> {
        let mut power = [0; 12];
        for (i, slot) in power.iter_mut().enumerate() {
            if mask & (1 << i) != 0 {
                *slot = self.raw(Register::word(0, POWER[i].1 as u16))? as u32;
                if !active(*slot) {
                    return Err(Fault::Power);
                }
            }
        }
        let pin = self.raw(Register::word(1, 352))? as u32;
        if !shutdown_low(pin) {
            return Err(Fault::Shutdown);
        }
        let mut nco = [0; 5];
        if let Some(cl) = clock {
            for (i, word) in nco.iter_mut().enumerate() {
                *word = self.raw(Register::word((8 + cl) as u16, (i * 4) as u16))? as u32;
            }
            if nco[0] & (1 << 31) == 0 {
                return Err(Fault::ClockOff);
            }
        }
        // PMGR may be read repeatedly but is never changed by this reporter. A
        // trusted force-on/no-reset owner is still needed between these checks.
        for (i, word) in power.iter().enumerate() {
            if mask & (1 << i) != 0
                && self.raw(Register::word(0, POWER[i].1 as u16))? as u32 != *word
            {
                return Err(Fault::Changed);
            }
        }
        Ok((power, pin, nco))
    }
    fn checked(&mut self, r: Register, mask: u16, clock: Option<usize>) -> Result<(), Fault> {
        let started = self.tick()?;
        let before = if mask != 0 {
            Some(self.guard(mask, clock)?)
        } else {
            None
        };
        let raw = self.raw(r)?;
        // Keep the observed word even if its postcheck fails. No claim of a valid
        // powered observation is made until its group completes.
        if self.samples.len() >= MAX_SAMPLES {
            return Err(Fault::Bounds);
        }
        let index = self.samples.len();
        self.samples.push(Sample {
            register: r,
            raw,
            started,
            finished: self.last,
        });
        if let Some(before) = before {
            let after = self.guard(mask, clock).map_err(|e| {
                if matches!(e, Fault::Power | Fault::Shutdown | Fault::ClockOff) {
                    Fault::Changed
                } else {
                    e
                }
            })?;
            if before != after {
                return Err(Fault::Changed);
            }
        }
        let finished = self.tick()?;
        self.samples[index].finished = finished;
        Ok(())
    }
    fn block(
        &mut self,
        id: usize,
        groups: &mut [Group; GROUPS],
        mask: u16,
        clock: Option<usize>,
        regs: impl IntoIterator<Item = Register>,
    ) -> Result<(), Fault> {
        let first = self.samples.len();
        groups[id].first = first as u16;
        if mask != 0 {
            if let Err(error) = self.guard(mask, clock) {
                if matches!(error, Fault::Power | Fault::ClockOff | Fault::Shutdown) {
                    groups[id].status = 0x100 | error as u16;
                    return Ok(());
                }
                groups[id].status = 0x200 | error as u16;
                return Err(error);
            }
        }
        for r in regs {
            if let Err(error) = self.checked(r, mask, clock) {
                groups[id].count = (self.samples.len() - first) as u16;
                groups[id].status = 0x200 | error as u16;
                return Err(error);
            }
        }
        groups[id].count = (self.samples.len() - first) as u16;
        groups[id].status = 1;
        Ok(())
    }
}
pub fn capture(io: &mut impl ReadIo, epoch: u64, ram_only: bool) -> Capture {
    let started = io.now();
    let deadline = started.checked_add(LIMIT_NS).unwrap_or(started);
    let mut e = Engine {
        io,
        last: started,
        deadline,
        samples: Vec::new(),
    };
    let mut groups = [Group {
        status: 0,
        first: 0,
        count: 0,
    }; GROUPS];
    let result = (|| {
        if epoch == 0 {
            return Err(Fault::Bounds);
        }
        e.samples
            .try_reserve_exact(MAX_SAMPLES)
            .map_err(|_| Fault::Allocation)?;
        e.block(
            0,
            &mut groups,
            0,
            None,
            POWER[..12].iter().map(|p| Register::word(0, p.1 as u16)),
        )?;
        e.block(
            1,
            &mut groups,
            GPIO,
            None,
            [Register::word(1, 352), Register::word(1, 44)],
        )?;
        let mut admac = Vec::new();
        admac
            .try_reserve_exact(377)
            .map_err(|_| Fault::Allocation)?;
        for off in [0, 8, 0x94, 0x98] {
            admac.push(Register::word(2, off))
        }
        admac.push(Register {
            page: 2,
            offset: 0x70,
            width: 8,
        });
        for off in (0x30..=0x5c).step_by(4) {
            admac.push(Register::word(2, off))
        }
        for ch in 0..24 {
            let page = 3 + ch / 8;
            let base = (ch % 8) * 0x200;
            for off in [0, 0x40, 0x50, 0x54, 0x64, 0x70, 0x74] {
                admac.push(Register::word(page, base + off))
            }
            for off in (0x10..=0x2c).step_by(4) {
                admac.push(Register::word(page, base + off))
            }
        }
        e.block(2, &mut groups, AUDIO, None, admac)?;
        let mut dart = Vec::new();
        dart.try_reserve_exact(11).map_err(|_| Fault::Allocation)?;
        for off in [0, 4, 8, 12, 0x80, 0x100, 0x104, 0x170, 0x174, 0x200, 0x208] {
            dart.push(Register::word(6, off))
        }
        e.block(3, &mut groups, DART, None, dart)?;
        if groups[3].status == 1 {
            let count = e
                .samples
                .iter()
                .find(|s| s.register == Register::word(6, 12))
                .unwrap()
                .raw as usize
                & 0x1ff;
            if !(3..=256).contains(&count) {
                groups[3].status = 0x200 | Fault::SidCount as u16;
                return Err(Fault::SidCount);
            }
            let first = groups[3].first as usize;
            let outcome = (|| {
                for i in 0..count.div_ceil(32) {
                    e.checked(Register::word(6, 0xc00 + (i * 4) as u16), DART, None)?
                }
                for sid in 0..count {
                    for off in [0, 0x400] {
                        e.checked(Register::word(7, off + (sid * 4) as u16), DART, None)?
                    }
                }
                Ok(())
            })();
            groups[3].count = (e.samples.len() - first) as u16;
            if let Err(error) = outcome {
                groups[3].status = 0x200 | error as u16;
                return Err(error);
            }
        }
        for cl in 0..3 {
            e.block(
                4 + cl,
                &mut groups,
                GPIO,
                None,
                (0..5).map(|i| Register::word((8 + cl) as u16, i * 4)),
            )?;
            let mask = AUDIO | (1 << (9 + cl));
            let offsets = [
                0, 4, 0x100, 0x104, 0x108, 0x10c, 0x600, 0x604, 0x608, 0x300, 0x304, 0x308, 0x30c,
                0x310, 0x314, 0x318, 0x400, 0x404, 0x408, 0x40c, 0x410, 0x414,
            ];
            e.block(
                7 + cl,
                &mut groups,
                mask,
                Some(cl),
                offsets.map(|o| Register::word((11 + cl) as u16, o)),
            )?;
            e.block(
                10 + cl,
                &mut groups,
                mask,
                Some(cl),
                [
                    Register::word((14 + cl * 2) as u16, 0),
                    Register::word((15 + cl * 2) as u16, 0),
                ],
            )?;
        }
        Ok(())
    })();
    let finished = e.io.now();
    let mut fault = result.err();
    if finished < e.last {
        fault.get_or_insert(Fault::Clock);
    } else if finished >= deadline {
        fault.get_or_insert(Fault::Deadline);
    }
    Capture {
        epoch,
        started,
        finished,
        deadline,
        ram_only,
        groups,
        samples: e.samples,
        fault,
    }
}
