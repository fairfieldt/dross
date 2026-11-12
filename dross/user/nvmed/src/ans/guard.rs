// SPDX-License-Identifier: GPL-2.0-or-later
//! Required observation-broker contract. There is no production broker/server yet.
//! These checks do not manufacture custody from raw metadata. The trusted broker
//! must hold kernel-backed writer/clock exclusion across every read and owner exit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Binding,
    Custody,
    Power,
    ClockScope,
    Sequence,
    Deadline,
    Transport,
}
pub const MAGIC: u64 = 0x414e_5352_4f47_0002;
pub const CLOCK_SCOPE: u64 = 0x067c_8112; // Linux067c PMGR closure; ADT clock writers must also be excluded.
pub const POWER_OFFSETS: [u16; 5] = [0x198, 0x1a8, 0x348, 0x428, 0x450];
pub const REQUEST_BYTES: usize = 13 * 8;
pub const REPLY_BYTES: usize = 21 * 8;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding {
    pub boot: u64,
    pub custody: u64,
    pub fdt: [u64; 4],
    pub adt: [u64; 4],
}
impl Binding {
    pub fn validate(self) -> Result<Self, Error> {
        if self.boot == 0
            || self.custody == 0
            || self.boot == u64::MAX
            || self.custody == u64::MAX
            || self.fdt == [0; 4]
            || self.adt == [0; 4]
            || self.fdt == self.adt
        {
            return Err(Error::Binding);
        }
        Ok(self)
    }
    fn words(self) -> [u64; 10] {
        [
            self.boot,
            self.custody,
            self.fdt[0],
            self.fdt[1],
            self.fdt[2],
            self.fdt[3],
            self.adt[0],
            self.adt[1],
            self.adt[2],
            self.adt[3],
        ]
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub binding: Binding,
    pub sequence: u64,
    pub observed_ms: u64,
    pub expires_ms: u64,
    pub clock_scope: u64,
    pub owner_epoch: u64,
    pub power: [u32; 5],
}
impl Snapshot {
    pub fn decode(d: &[u8]) -> Result<Self, Error> {
        if d.len() != REPLY_BYTES {
            return Err(Error::Transport);
        }
        let mut w = [0u64; 21];
        for (s, b) in w.iter_mut().zip(d.chunks_exact(8)) {
            *s = u64::from_le_bytes(b.try_into().unwrap());
        }
        if w[0] != MAGIC || w[16..].iter().any(|v| *v > u32::MAX as u64) {
            return Err(Error::Transport);
        }
        Ok(Self {
            sequence: w[1],
            observed_ms: w[2],
            expires_ms: w[3],
            clock_scope: w[4],
            owner_epoch: w[5],
            binding: Binding {
                boot: w[6],
                custody: w[7],
                fdt: w[8..12].try_into().unwrap(),
                adt: w[12..16].try_into().unwrap(),
            },
            power: core::array::from_fn(|i| w[16 + i] as u32),
        })
    }
    pub fn encode(self) -> [u8; REPLY_BYTES] {
        let mut w = [0u64; 21];
        w[..6].copy_from_slice(&[
            MAGIC,
            self.sequence,
            self.observed_ms,
            self.expires_ms,
            self.clock_scope,
            self.owner_epoch,
        ]);
        w[6..16].copy_from_slice(&self.binding.words());
        for (s, v) in w[16..].iter_mut().zip(self.power) {
            *s = v as u64;
        }
        let mut d = [0; REPLY_BYTES];
        for (s, v) in d.chunks_exact_mut(8).zip(w) {
            s.copy_from_slice(&v.to_le_bytes());
        }
        d
    }
}
pub fn request(binding: Binding, sequence: u64, deadline: u64) -> [u8; REQUEST_BYTES] {
    let mut w = [0; 13];
    w[..3].copy_from_slice(&[MAGIC, sequence, deadline]);
    w[3..].copy_from_slice(&binding.words());
    let mut d = [0; REQUEST_BYTES];
    for (s, v) in d.chunks_exact_mut(8).zip(w) {
        s.copy_from_slice(&v.to_le_bytes());
    }
    d
}
/// Source must authenticate this channel to the custodian. Snapshot fields are
/// observations/lease identities, never a client assertion of hardware readiness.
pub trait Source {
    fn snapshot(
        &mut self,
        binding: Binding,
        sequence: u64,
        deadline_ms: u64,
    ) -> Result<Snapshot, Error>;
}
pub struct Gate {
    binding: Binding,
    sequence: u64,
    last: u64,
    deadline: u64,
    failed: bool,
    pending: bool,
    power_before: Option<[u32; 5]>,
}
impl Gate {
    pub fn new(binding: Binding, now: u64, budget: u64) -> Result<Self, Error> {
        binding.validate()?;
        if budget == 0 || budget > 100 || now == 0 {
            return Err(Error::Deadline);
        }
        let deadline = now
            .checked_add(budget)
            .filter(|v| *v != u64::MAX)
            .ok_or(Error::Deadline)?;
        Ok(Self {
            binding,
            sequence: 0,
            last: now,
            deadline,
            failed: false,
            pending: false,
            power_before: None,
        })
    }
    pub fn deadline(&self) -> u64 {
        self.deadline
    }
    pub fn fetch(&mut self, source: &mut impl Source) -> Result<Snapshot, Error> {
        if self.failed || self.pending || self.sequence >= 136 {
            self.failed = true;
            return Err(Error::Sequence);
        }
        self.sequence += 1;
        self.pending = true;
        match source.snapshot(self.binding, self.sequence, self.deadline) {
            Ok(v) => Ok(v),
            Err(e) => {
                self.failed = true;
                Err(e)
            }
        }
    }
    pub fn check(&mut self, s: Snapshot, now: u64) -> Result<(), Error> {
        let pending = self.pending;
        self.pending = false;
        let result = (|| {
            if !pending {
                return Err(Error::Sequence);
            }
            if self.failed
                || now < self.last
                || now >= self.deadline
                || s.observed_ms < self.last
                || s.observed_ms > now
                || s.expires_ms <= now
                || s.expires_ms > self.deadline
            {
                return Err(Error::Deadline);
            }
            if s.binding != self.binding {
                return Err(Error::Binding);
            }
            if s.sequence != self.sequence {
                return Err(Error::Sequence);
            }
            if s.owner_epoch != self.binding.custody {
                return Err(Error::Custody);
            }
            if s.clock_scope != CLOCK_SCOPE {
                return Err(Error::ClockScope);
            }
            // m1n1 cf37927d PMGR_RESET31/AUTO28/PARENT_OFF11/DEV_DISABLE10,
            // actual[7:4] and target[3:0]. Do not clear sticky history[9:8].
            let mask = (1u32 << 31) | (1 << 28) | (1 << 11) | (1 << 10) | 255;
            if s.power.iter().any(|v| *v == u32::MAX || *v & mask != 255) {
                return Err(Error::Power);
            }
            if self.power_before.is_some_and(|before| before != s.power) {
                return Err(Error::Power);
            }
            Ok(())
        })();
        if result.is_err() {
            self.failed = true;
        } else {
            self.last = now;
            self.power_before = Some(s.power);
        }
        result
    }
}
#[cfg(test)]
mod tests;
