//! Matching stock R11 PDC/ALT/MSS reset ordering, separated from startup so the
//! kernel can own this entire operation as a fixed capability. Never executed
//! merely by constructing a plan. No fallback secure-reset command is exposed.
use crate::{Error, Result, STOCK_PDC_BIT};
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Register {
    PdcSync,
    AltReset,
    MssRestart,
}
pub trait Registers {
    fn read(&mut self, reg: Register) -> Result<u32>;
    /// Volatile aligned write plus DSB; mappings must be only the exact stock
    /// register resources, not arbitrary caller addresses.
    fn write(&mut self, reg: Register, value: u32) -> Result<()>;
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase {
    PdcAssert,
    AltAssert,
    RestartAssert,
    AssertSettle,
    RestartClear,
    ClearSettle,
    AltClear,
    PdcClear,
    Complete,
    Uncertain,
}
pub struct Reset {
    phase: Phase,
    wait_until: u64,
    last_time: u64,
    waits: u32,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Progress {
    Advanced(Phase),
    Waiting(u64),
    Complete,
}
impl Reset {
    /// # Safety
    /// The exclusive source-qualified MSS reset owner holds all prerequisite
    /// rails/clocks, fresh-epoch IRQ routing and scoped stock register resources.
    /// This includes actual board PDC bit9; generic DTS bit8 is not a substitute.
    pub unsafe fn new() -> Self {
        Self { phase: Phase::PdcAssert, wait_until: 0, last_time: 0, waits: 0 }
    }
    pub fn phase(&self) -> Phase {
        self.phase
    }
    pub fn step<R: Registers>(&mut self, io: &mut R, now_us: u64) -> Result<Progress> {
        if self.phase == Phase::Uncertain {
            return Err(Error::Uncertain);
        }
        if now_us < self.last_time {
            self.phase = Phase::Uncertain;
            return Err(Error::Epoch);
        }
        self.last_time = now_us;
        match self.advance(io, now_us) {
            Ok(v) => Ok(v),
            Err(e) => {
                self.phase = Phase::Uncertain;
                Err(e)
            }
        }
    }
    fn advance<R: Registers>(&mut self, io: &mut R, now: u64) -> Result<Progress> {
        use Phase::*;
        use Register::*;
        let next = match self.phase {
            PdcAssert => {
                let v = io.read(PdcSync)?;
                io.write(PdcSync, v | 1 << STOCK_PDC_BIT)?;
                AltAssert
            }
            AltAssert => {
                io.write(AltReset, 1)?;
                RestartAssert
            }
            RestartAssert => {
                io.write(MssRestart, 1)?;
                self.wait_until = now.checked_add(202).ok_or(Error::Overflow)?;
                self.waits = 0;
                AssertSettle
            }
            AssertSettle => {
                if now < self.wait_until {
                    self.waits += 1;
                    if self.waits > 100000 {
                        return Err(Error::Deadline);
                    }
                    return Ok(Progress::Waiting(self.wait_until));
                }
                RestartClear
            }
            RestartClear => {
                io.write(MssRestart, 0)?;
                self.wait_until = now.checked_add(202).ok_or(Error::Overflow)?;
                self.waits = 0;
                ClearSettle
            }
            ClearSettle => {
                if now < self.wait_until {
                    self.waits += 1;
                    if self.waits > 100000 {
                        return Err(Error::Deadline);
                    }
                    return Ok(Progress::Waiting(self.wait_until));
                }
                AltClear
            }
            AltClear => {
                io.write(AltReset, 0)?;
                PdcClear
            }
            PdcClear => {
                let v = io.read(PdcSync)?;
                io.write(PdcSync, v & !(1 << STOCK_PDC_BIT))?;
                Complete
            }
            Complete => return Ok(Progress::Complete),
            Uncertain => return Err(Error::Uncertain),
        };
        self.phase = next;
        Ok(Progress::Advanced(next))
    }
}
// No Drop rollback: a partly completed reset is uncertain until platform reset.
