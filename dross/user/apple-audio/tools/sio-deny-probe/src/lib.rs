// SPDX-License-Identifier: GPL-2.0-only
//! Fixed one-shot client. A returned receipt is diagnostic, never wake/DMA/high
//! authority. Neither this policy nor its backend interface has a close/map API.
#![no_std]
use dross_abi::{Error, rights, sio_admac_deny as abi};
pub const MODULE: &str = "apple-sio-admac-deny-probe";
pub const CAPSULE: &[u8] =
    b"chip 33042\nboard apple,j413\nprofile j413-sio-sid2-deny-v1\nversion 1\n@deny\n";
pub const READY: &[u8] = b"sid2-denied";
pub const MAX_ADVANCES: u64 = 4096;
pub const LIMIT_NS: u64 = 1_000_000_000;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seed {
    pub descriptor: u32,
    pub ready: u32,
    pub boot_epoch: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Bootstrap,
    Metadata,
    Epoch,
    Clock,
    Late,
    Reply,
    Image,
    Reused,
    Steps,
    Kernel(Error),
}
/// Exact init-native seed. Optional pcid connection is retained but never used.
/// No profile/role/offset/SID operand can select another transaction.
pub fn seed(bytes: &[u8], handles: &[u32]) -> Result<Seed, Fault> {
    let text = core::str::from_utf8(bytes).map_err(|_| Fault::Bootstrap)?;
    if text.len() > 2048
        || !text.ends_with('\n')
        || handles.len() < 2
        || handles.len() > 3
        || handles.iter().any(|h| *h == 0)
    {
        return Err(Fault::Bootstrap);
    }
    for (i, h) in handles.iter().enumerate() {
        if handles[..i].contains(h) {
            return Err(Fault::Bootstrap);
        }
    }
    let (mut descriptor, mut ready, mut next, mut cpu, mut program, mut epoch, mut pci) =
        (None, None, 0, false, false, None, false);
    for line in text.lines() {
        match line {
            "@descriptor" if descriptor.is_none() => {
                descriptor = handles.get(next).copied();
                next += 1;
            }
            "@ready" if ready.is_none() => {
                ready = handles.get(next).copied();
                next += 1;
            }
            "@pci" if !pci => {
                pci = true;
                next += 1;
            }
            "cpu 0" if !cpu => cpu = true,
            "program apple-sio-admac-deny-probe" if !program => program = true,
            _ => {
                if let Some(value) = line.strip_prefix("boot-epoch ") {
                    if epoch.is_some()
                        || value.is_empty()
                        || !value.bytes().all(|c| c.is_ascii_digit())
                    {
                        return Err(Fault::Bootstrap);
                    }
                    epoch = Some(value.parse::<u64>().map_err(|_| Fault::Bootstrap)?);
                } else {
                    return Err(Fault::Bootstrap);
                }
            }
        }
    }
    if next != handles.len() || !cpu || !program || epoch == Some(0) {
        return Err(Fault::Bootstrap);
    }
    Ok(Seed {
        descriptor: descriptor.ok_or(Fault::Bootstrap)?,
        ready: ready.ok_or(Fault::Bootstrap)?,
        boot_epoch: epoch.ok_or(Fault::Bootstrap)?,
    })
}
pub fn capsule(bytes: &[u8], handles: &[u32]) -> Result<u32, Fault> {
    if bytes != CAPSULE || handles.len() != 1 || handles[0] == 0 {
        return Err(Fault::Bootstrap);
    }
    Ok(handles[0])
}
pub fn descriptor_info(i: [u64; 6]) -> Result<(), Fault> {
    if i[0] != 2
        || i[1] != (rights::READ | rights::WAIT | rights::TRANSFER) as u64
        || i[2] != 0
        || i[3] != 0
        || i[5] != 0
    {
        return Err(Fault::Metadata);
    }
    Ok(())
}
pub trait Ops {
    fn clock(&mut self) -> Result<u64, Error>;
    fn info(&mut self, h: u32) -> Result<[u64; 6], Error>;
    fn claim(&mut self, h: u32) -> Result<u64, Error>;
    fn advance(&mut self, h: u32, e: u64) -> Result<u64, Error>;
    fn query(&mut self, h: u32, e: u64) -> Result<abi::Snapshot, Error>;
    fn ready(&mut self, h: u32, bytes: &[u8]) -> Result<(), Error>;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u64)]
pub enum Stage {
    Admission = 0,
    Claim = 1,
    ClaimedInfo = 2,
    InitialQuery = 3,
    Advance = 4,
    Query = 5,
    Ready = 6,
    Retained = 7,
}
pub struct Probe {
    used: bool,
    pub stage: Stage,
    pub epoch: u64,
    pub advances: u64,
    pub queries: u64,
    pub started_ns: u64,
    pub last_local_ns: u64,
    pub verified_ns: u64,
    pub deadline_ns: u64,
    pub ready_attempted: bool,
    pub ready_sent: bool,
    pub snapshot: Option<abi::Snapshot>,
}
impl Probe {
    pub const fn new() -> Self {
        Self {
            used: false,
            stage: Stage::Admission,
            epoch: 0,
            advances: 0,
            queries: 0,
            started_ns: 0,
            last_local_ns: 0,
            verified_ns: 0,
            deadline_ns: 0,
            ready_attempted: false,
            ready_sent: false,
            snapshot: None,
        }
    }
    fn clock(&mut self, io: &mut impl Ops) -> Result<u64, Fault> {
        let now = io.clock().map_err(Fault::Kernel)?;
        if now == 0 || now < self.last_local_ns {
            return Err(Fault::Clock);
        }
        self.last_local_ns = now;
        if self.deadline_ns != 0 && now >= self.deadline_ns {
            return Err(Fault::Late);
        }
        Ok(now)
    }
    pub fn run(&mut self, deny: u32, ready: u32, io: &mut impl Ops) -> Result<(), Fault> {
        if self.used {
            return Err(Fault::Reused);
        }
        self.used = true;
        if deny == 0 || ready == 0 || deny == ready {
            return Err(Fault::Metadata);
        }
        self.started_ns = self.clock(io)?;
        resource(io.info(deny).map_err(Fault::Kernel)?, false)?;
        let r = io.info(ready).map_err(Fault::Kernel)?;
        if r[0] != 2 || r[1] & rights::WRITE as u64 == 0 {
            return Err(Fault::Metadata);
        }
        self.stage = Stage::Claim;
        let claim_started = self.clock(io)?;
        self.deadline_ns = claim_started.checked_add(LIMIT_NS).ok_or(Fault::Clock)?;
        self.epoch = io.claim(deny).map_err(Fault::Kernel)?;
        let claimed = self.clock(io)?;
        if self.epoch != 1 {
            return Err(Fault::Epoch);
        }
        self.stage = Stage::ClaimedInfo;
        resource(io.info(deny).map_err(Fault::Kernel)?, true)?;
        self.clock(io)?;
        self.stage = Stage::InitialQuery;
        let initial = io.query(deny, self.epoch).map_err(Fault::Kernel)?;
        self.queries += 1;
        self.snapshot = Some(initial);
        let now = self.clock(io)?;
        metadata(&initial, self.epoch, now)?;
        if initial.phase != abi::PHASE_BEFORE
            || initial.started_ns < claim_started
            || initial.started_ns > claimed
            || initial.last_ns != initial.started_ns
            || initial.attempted_store != 0
            || initial.before != [0; 54]
            || initial.observed != [0; 54]
        {
            return Err(Fault::Reply);
        }
        let kernel_deadline = initial.deadline_ns;
        self.deadline_ns = self.deadline_ns.min(kernel_deadline);
        let mut phase = initial.phase;
        let mut last = initial.last_ns;
        let mut before = None;
        for _ in 0..MAX_ADVANCES {
            self.stage = Stage::Advance;
            self.clock(io)?;
            self.advances += 1;
            let next = io.advance(deny, self.epoch).map_err(Fault::Kernel)?;
            self.clock(io)?;
            self.stage = Stage::Query;
            let s = io.query(deny, self.epoch).map_err(Fault::Kernel)?;
            self.queries += 1;
            self.snapshot = Some(s);
            let now = self.clock(io)?;
            metadata(&s, self.epoch, now)?;
            if s.started_ns != initial.started_ns
                || s.deadline_ns != kernel_deadline
                || s.last_ns < last
                || s.phase != next
                || !progress(phase, next)
                || s.attempted_store != u64::from(next >= abi::PHASE_DENY_READBACK)
            {
                return Err(Fault::Reply);
            }
            if next >= abi::PHASE_BEFORE_AGAIN {
                preimage(&s.before)?;
                if before.is_some_and(|old| old != s.before) {
                    return Err(Fault::Image);
                }
                before = Some(s.before);
            }
            if next == abi::PHASE_DENY_RETAINED {
                audit(&s.before, &s.observed)?;
                self.verified_ns = now;
                self.stage = Stage::Ready;
                self.clock(io)?;
                self.ready_attempted = true;
                io.ready(ready, READY).map_err(Fault::Kernel)?;
                self.ready_sent = true;
                // Notification is post-completion reporting. Its delivery time is not a
                // new kernel epoch/deadline/wake receipt; no further118 action follows it.
                self.stage = Stage::Retained;
                return Ok(());
            }
            phase = next;
            last = s.last_ns;
        }
        Err(Fault::Steps)
    }
}
fn resource(i: [u64; 6], claimed: bool) -> Result<(), Fault> {
    let rights = rights::READ | rights::WRITE | if claimed { 0 } else { rights::TRANSFER };
    if i != [8, rights as u64, 1, 12, 0, abi::SCOPE] {
        return Err(Fault::Metadata);
    }
    Ok(())
}
fn metadata(s: &abi::Snapshot, e: u64, now: u64) -> Result<(), Fault> {
    if s.version != abi::VERSION
        || s.scope != abi::SCOPE
        || s.epoch != e
        || s.error != 0
        || s.irq_seen != 0
        || s.irq_at_ns != 0
        || s.irq_duplicate != 0
        || s.irq_source != 0
        || s.started_ns == 0
        || s.last_ns < s.started_ns
        || s.last_ns > now
        || s.started_ns.checked_add(LIMIT_NS) != Some(s.deadline_ns)
        || now >= s.deadline_ns
    {
        return Err(Fault::Reply);
    }
    Ok(())
}
fn progress(a: u64, b: u64) -> bool {
    b == a + 1
        || (b == a
            && matches!(
                a,
                abi::PHASE_BEFORE
                    | abi::PHASE_BEFORE_AGAIN
                    | abi::PHASE_WAIT1
                    | abi::PHASE_WAIT2
                    | abi::PHASE_AFTER
            ))
}
fn active(v: u32) -> bool {
    v & 255 == 255 && v & ((1 << 31) | (1 << 28) | (1 << 11) | (1 << 10)) == 0
}
pub fn preimage(v: &[u32; 54]) -> Result<(), Fault> {
    if !v[..8].iter().copied().all(active)
        || v[8] & (255 | (1 << 31) | (1 << 28) | (1 << 11) | (1 << 10)) != 0
        || v[9] & (1 << 21) != 0
        || (v[9] >> 5) & 3 != 0
        || (v[9] >> 1) & 7 != 1
        || v[9] & 1 != 0
        || v[10..14] != [0xbed01022, 0x31221003, 0x24200101, 0x40010]
        || v[14] & (1 << 31) != 0
        || v[15] & (1 << 31) != 0
        || v[16] != 0
        || (v[19] | v[20]) & 1 != 0
        || v[21] != 0
        || v[24] != 0x106
        || v[40] != 0
        || v[38..].iter().any(|v| v & 1 != 0)
    {
        return Err(Fault::Image);
    }
    Ok(())
}
pub fn audit(before: &[u32; 54], after: &[u32; 54]) -> Result<(), Fault> {
    preimage(before)?;
    for i in 0..54 {
        let expected = match i {
            14 => 0x102,
            21 => 4,
            24 => 0,
            _ => before[i],
        };
        if after[i] != expected {
            return Err(Fault::Image);
        }
    }
    Ok(())
}
#[cfg(any(test, feature = "cpu-model"))]
pub mod model;
#[cfg(feature = "native")]
pub mod native;
