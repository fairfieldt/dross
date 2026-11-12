// SPDX-License-Identifier: GPL-2.0-only
//! Predicates only: samples do not prove freshness or confer hardware authority.
pub const ROOT_BYTES: u64 = 16384;
pub const LIMIT_NS: u64 = 100_000_000;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Binding,
    Closed,
    Irq,
    Clock,
    Deadline,
    Reused,
    Budget,
    Allocation,
    Guard,
    Busy,
}
#[derive(Clone, Copy)]
pub struct Bound {
    floor: u64,
    last: u64,
    deadline: u64,
}
impl Bound {
    pub fn new(floor: u64, deadline: u64, now: u64) -> Result<Self, Fault> {
        if floor == 0 || deadline <= floor || deadline - floor > LIMIT_NS {
            return Err(Fault::Deadline);
        }
        let mut b = Self {
            floor,
            last: floor,
            deadline,
        };
        b.tick(now)?;
        Ok(b)
    }
    pub fn last(&self) -> u64 {
        self.last
    }
    pub fn floor(&self) -> u64 {
        self.floor
    }
    pub fn deadline(&self) -> u64 {
        self.deadline
    }
    pub fn tick(&mut self, now: u64) -> Result<(), Fault> {
        if now < self.floor || now < self.last {
            return Err(Fault::Clock);
        }
        if now >= self.deadline {
            return Err(Fault::Deadline);
        }
        self.last = now;
        Ok(())
    }
}
fn active(v: u32) -> bool {
    v & (255 | (1 << 31) | (1 << 28) | (1 << 11) | (1 << 10)) == 255
}
fn low(v: u32) -> bool {
    v & ((7 << 1) | 1 | (3 << 5) | (1 << 21)) == 2
}
/// Explicit post-wake predicate, never reuses/weakens the deny engine's off guard.
/// The cached engine image is a comparison reference only. A native sampler and
/// its per-load guards/generation ordering remain unavailable in this skeleton.
pub fn post_deny(cached: &[u32; 54], sample: &[u32; 54]) -> Result<(), Fault> {
    if !cached[..8].iter().copied().all(active)
        || !low(cached[9])
        || cached[8] & (255 | (1 << 31) | (1 << 28) | (1 << 11) | (1 << 10)) != 0
        || cached[10..14] != [0xbed01022, 0x31221003, 0x24200101, 0x40010]
        || cached[14] != 0x102
        || cached[15] & (1 << 31) != 0
        || cached[16] != 0
        || (cached[19] | cached[20]) & 1 != 0
        || cached[21] != 4
        || cached[24] != 0
        || cached[40] != 0
        || cached[38..].iter().any(|v| v & 1 != 0)
        || !active(sample[8])
        || cached[8] & !(255 | (3 << 8)) != sample[8] & !(255 | (3 << 8))
        || (0..54).any(|i| i != 8 && cached[i] != sample[i])
    {
        return Err(Fault::Guard);
    }
    Ok(())
}
