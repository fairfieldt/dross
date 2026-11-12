// SPDX-License-Identifier: GPL-2.0-only
//! Fresh guard code shared by production native adapter and fault fixtures.
use crate::muted::Guards;
use admac_muted_plan::{Binding, Fault, Guard};
use dross_abi::sio_admac_deny as abi;
pub trait SourceIo {
    fn now(&mut self) -> Result<u64, Fault>;
    fn peer_live(&mut self) -> Result<(), Fault>;
    fn snapshot(&mut self, epoch: u64) -> Result<abi::Snapshot, Fault>;
    fn load(&mut self, page: u16, offset: u16) -> Result<u32, Fault>;
}
struct Location {
    page: u16,
    offset: u16,
}
impl Location {
    fn word(page: u16, offset: u16) -> Self {
        Self { page, offset }
    }
}
pub struct LiveGuard<I> {
    pub io: I,
    pub before: [u32; 54],
    pub binding: Binding,
    pub deadline: u64,
    capture: crate::muted::Capture,
    last: u64,
    sequence: u64,
    phase: admac_muted_plan::Phase,
    failed: bool,
}
impl<I: SourceIo> LiveGuard<I> {
    pub fn new(io: I, before: [u32; 54], binding: Binding, last: u64) -> Self {
        Self {
            io,
            before,
            binding,
            deadline: 0,
            last,
            sequence: 0,
            capture: Default::default(),
            phase: admac_muted_plan::Phase::PostDeny,
            failed: false,
        }
    }
    pub fn capture(&self) -> crate::muted::Capture {
        self.capture
    }
    pub fn arm(&mut self, session: u64, deadline: u64) -> Result<(), Fault> {
        if self.deadline != 0 || self.failed || session == 0 {
            return Err(Fault::Reused);
        }
        let now = self.tick()?;
        if deadline <= now || deadline - now > admac_muted_plan::LIMIT_NS {
            self.failed = true;
            return Err(Fault::Deadline);
        }
        self.deadline = deadline;
        self.binding.pmgr_session = session;
        Ok(())
    }
    fn tick(&mut self) -> Result<u64, Fault> {
        let n = self.io.now()?;
        if n == 0 || n < self.last {
            self.failed = true;
            return Err(Fault::Clock);
        }
        self.last = n;
        if self.failed || self.deadline != 0 && n >= self.deadline {
            self.failed = true;
            return Err(Fault::Deadline);
        }
        Ok(n)
    }
    fn status(&mut self) -> Result<(), Fault> {
        self.tick()?;
        self.io.peer_live()?;
        let s = self.io.snapshot(self.binding.deny_epoch)?;
        self.tick()?;
        if s.version != abi::VERSION
            || s.scope != abi::SCOPE
            || s.epoch != self.binding.deny_epoch
            || s.phase != 11
            || s.error != 0
            || s.irq_seen != 0
            || s.before != self.before
            || s.irq_at_ns != 0
            || s.irq_duplicate != 0
            || s.irq_source != 0
            || s.attempted_store != 1
            || s.started_ns == 0
            || s.last_ns < s.started_ns
            || s.last_ns > self.last
            || s.started_ns.checked_add(1_000_000_000) != Some(s.deadline_ns)
        {
            return Err(Fault::Guard);
        }
        apple_sio_admac_deny_probe::audit(&self.before, &s.observed).map_err(|_| Fault::Guard)?;
        Ok(())
    }
    fn load(&mut self, r: Location) -> Result<u32, Fault> {
        self.tick()?;
        let raw = self.io.load(r.page, r.offset)?;
        self.tick()?;
        u32::try_from(raw).map_err(|_| Fault::State)
    }
    fn header(&mut self) -> Result<[u32; 10], Fault> {
        let mut v = [0; 10];
        for (i, o) in [
            0x120, 0x1b0, 0x1b8, 0x208, 0x210, 0x218, 0x2b0, 0x1c0, 0x2a8,
        ]
        .into_iter()
        .enumerate()
        {
            v[i] = self.load(Location::word(0, o))?;
        }
        v[9] = self.load(Location::word(1, 352))?;
        if v[..8] != self.before[..8] || v[9] != self.before[9] {
            return Err(Fault::Guard);
        }
        let raw = v[8];
        if self.phase == admac_muted_plan::Phase::PoweredReadOnly
            && raw & (255 | (1 << 31) | (1 << 28) | (1 << 11) | (1 << 10)) != 255
        {
            return Err(Fault::Guard);
        }
        if self.phase == admac_muted_plan::Phase::PostDeny {
            if raw != self.before[8] {
                return Err(Fault::Guard);
            }
        } else if raw & !(255 | (3 << 8)) != self.before[8] & !(255 | (3 << 8)) || raw & 15 != 15 {
            return Err(Fault::Guard);
        }
        Ok(v)
    }
    fn fresh_inner(&mut self) -> Result<Guard, Fault> {
        let started = self.tick()?;
        self.status()?;
        let h = self.header()?;
        let mut image = [0; 54];
        image[..10].copy_from_slice(&h);
        for i in 10..54 {
            let pre = self.header()?;
            let r = match i {
                10..=21 => Location::word(
                    6,
                    [
                        0, 4, 8, 12, 0x80, 0x100, 0x104, 0x170, 0x174, 0x200, 0x208, 0xc00,
                    ][i - 10],
                ),
                22..=37 => Location::word(7, ((i - 22) * 4) as u16),
                _ => Location::word(7, 0x400 + ((i - 38) * 4) as u16),
            };
            image[i] = self.load(r)?;
            let post = self.header()?;
            if pre != post {
                return Err(Fault::Guard);
            }
        }
        self.status()?;
        let mut normalized = image;
        normalized[8] = self.before[8];
        apple_sio_admac_deny_probe::audit(&self.before, &normalized).map_err(|_| Fault::Guard)?;
        self.sequence = self.sequence.checked_add(1).ok_or(Fault::Clock)?;
        let finished = self.tick()?;
        if self.capture.sequence == 0 {
            self.capture.before = image;
            self.capture.started = started;
        }
        self.capture.after = image;
        self.capture.finished = finished;
        self.capture.sequence = self.sequence;
        self.capture.phase = self.phase as u64;
        Ok(Guard {
            binding: self.binding,
            sequence: self.sequence,
            started,
            finished,
            deny_phase: 11,
            deny_error: 0,
            image,
        })
    }
}
impl<I: SourceIo> Guards for LiveGuard<I> {
    fn now(&mut self) -> Result<u64, Fault> {
        self.tick()
    }
    fn fresh(&mut self) -> Result<Guard, Fault> {
        if self.failed {
            return Err(Fault::Closed);
        }
        let result = self.fresh_inner();
        if result.is_err() {
            self.failed = true;
        }
        result
    }
    fn prepare_store(&mut self) -> Result<(), Fault> {
        if self.phase != admac_muted_plan::Phase::PostDeny {
            return Err(Fault::Reused);
        }
        self.fresh()?;
        self.phase = admac_muted_plan::Phase::Waking;
        Ok(())
    }
    fn sizes(&mut self, o: u16) -> Result<u32, Fault> {
        if ![0x94, 0x98].contains(&o) {
            return Err(Fault::Closed);
        }
        self.phase = admac_muted_plan::Phase::PoweredReadOnly;
        let g = self.fresh()?;
        if g.image[8] & (255 | (1 << 31) | (1 << 28) | (1 << 11) | (1 << 10)) != 255 {
            self.failed = true;
            return Err(Fault::State);
        }
        let result = self.load(Location::word(2, o));
        if result.is_err() {
            self.failed = true;
        }
        result
    }
}

#[cfg(test)]
mod tests;
