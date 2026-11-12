// SPDX-License-Identifier: GPL-2.0-only
//! Fixed private muted-owner request. No domain/offset/map/high operands.
use crate::{NODES, engine::Registers};
use admac_muted_plan::{Fault, Guard, OwnerIo};
pub const REQUEST_BYTES: usize = 32;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub boot: u64,
    pub session: u64,
    pub deadline: u64,
}
impl Request {
    pub fn encode(self) -> [u8; REQUEST_BYTES] {
        let mut b = [0; REQUEST_BYTES];
        b[..8].copy_from_slice(b"AMW1\x01\0\0\0");
        b[8..16].copy_from_slice(&self.boot.to_le_bytes());
        b[16..24].copy_from_slice(&self.session.to_le_bytes());
        b[24..32].copy_from_slice(&self.deadline.to_le_bytes());
        b
    }
    pub fn decode(b: &[u8], handles: usize, boot: u64, now: u64) -> Option<Self> {
        if b.len() != 32 || handles != 0 || b[..8] != *b"AMW1\x01\0\0\0" {
            return None;
        }
        let r = Self {
            boot: u64::from_le_bytes(b[8..16].try_into().ok()?),
            session: u64::from_le_bytes(b[16..24].try_into().ok()?),
            deadline: u64::from_le_bytes(b[24..32].try_into().ok()?),
        };
        if boot == 0
            || r.boot != boot
            || r.session == 0
            || r.deadline <= now
            || r.deadline - now > admac_muted_plan::LIMIT_NS
        {
            return None;
        }
        Some(r)
    }
}
pub trait Guards {
    fn now(&mut self) -> Result<u64, Fault>;
    fn fresh(&mut self) -> Result<Guard, Fault>;
    fn prepare_store(&mut self) -> Result<(), Fault>;
    fn sizes(&mut self, offset: u16) -> Result<u32, Fault>;
}
pub(crate) struct Adapter<'a, R, G> {
    pub registers: &'a mut R,
    pub guards: &'a mut G,
}
impl<R: Registers, G: Guards> OwnerIo for Adapter<'_, R, G> {
    fn now(&mut self) -> Result<u64, Fault> {
        self.guards.now()
    }
    fn fresh_guard(&mut self) -> Result<Guard, Fault> {
        self.guards.fresh()
    }
    fn power(&mut self, o: u16) -> Result<u32, Fault> {
        if !admac_muted_plan::CLOSURE.contains(&o) {
            return Err(Fault::Closed);
        }
        let i = NODES
            .iter()
            .position(|n| n.offset == o)
            .ok_or(Fault::State)?;
        self.registers.read(i).map_err(|_| Fault::Io)
    }
    fn store_power(&mut self, o: u16, raw: u32, wake_deadline: u64) -> Result<(), Fault> {
        if o != 0x2a8 {
            return Err(Fault::Closed);
        }
        // The actual writer boundary takes another fresh owner/hardware guard.

        let i = NODES
            .iter()
            .position(|n| n.offset == o)
            .ok_or(Fault::State)?;
        let before = self.registers.read(i).map_err(|_| Fault::Io)?;
        if before & (255 | (1 << 31) | (1 << 28) | (1 << 11) | (1 << 10)) != 0
            || raw != (before & !((1 << 28) | (3 << 8) | 15)) | 15
        {
            return Err(Fault::State);
        }
        self.guards.prepare_store()?;
        // The final full audit may itself cross the shorter wake bound.
        if self.guards.now()? >= wake_deadline {
            return Err(Fault::Deadline);
        }
        self.registers.write(i, raw).map_err(|_| Fault::Io)
    }
    fn read_admac(&mut self, o: u16) -> Result<u32, Fault> {
        if ![0x94, 0x98].contains(&o) {
            return Err(Fault::Closed);
        }
        self.guards.sizes(o)
    }
}

/// Exact source identity is a build/deployment binding, not a kernel attestation.
/// Root must pack kernel/PMGR/probe from this same committed tree and record hashes.
pub const SOURCE: [u8; 32] = *include_bytes!(concat!(env!("OUT_DIR"), "/muted-source.bin"));
pub const REPLY_BYTES: usize = 96;
pub fn reply(
    r: Request,
    epoch: u64,
    result: Result<[u32; 2], Fault>,
    store: bool,
    finished: u64,
) -> [u8; REPLY_BYTES] {
    let mut b = [0; REPLY_BYTES];
    b[..8].copy_from_slice(b"AMR1\x01\0\0\0");
    for (i, v) in [r.boot, r.session, epoch, r.deadline, finished]
        .iter()
        .enumerate()
    {
        b[8 + i * 8..16 + i * 8].copy_from_slice(&v.to_le_bytes());
    }
    b[48..80].copy_from_slice(&SOURCE);
    b[80] = u8::from(result.is_ok());
    b[81] = u8::from(store);
    if let Ok(s) = result {
        for (i, v) in s.iter().enumerate() {
            b[88 + i * 4..92 + i * 4].copy_from_slice(&v.to_le_bytes());
        }
    } else if let Err(f) = result {
        b[82] = f as u8 + 1;
    }
    b
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    PoweredReadOnly { sizes: [u32; 2] },
    RetainedFailure { attempted_store: bool, fault: u8 },
}
pub fn decode_reply(b: &[u8], handles: usize, r: Request, start: u64, now: u64) -> Option<Outcome> {
    if b.len() != REPLY_BYTES
        || handles != 0
        || b[..8] != *b"AMR1\x01\0\0\0"
        || b[48..80] != SOURCE
        || b[83..88] != [0; 5]
        || b[81] > 1
    {
        return None;
    }
    let w = |i: usize| u64::from_le_bytes(b[8 + i * 8..16 + i * 8].try_into().unwrap());
    if w(0) != r.boot
        || w(1) != r.session
        || w(2) != 1
        || w(3) != r.deadline
        || w(4) < start
        || w(4) > now
        || now >= r.deadline
    {
        return None;
    }
    match (b[80], b[81], b[82]) {
        (1, 1, 0) => Some(Outcome::PoweredReadOnly {
            sizes: [
                u32::from_le_bytes(b[88..92].try_into().ok()?),
                u32::from_le_bytes(b[92..96].try_into().ok()?),
            ],
        }),
        (0, store, fault @ 1..=9) if b[88..96] == [0; 8] => Some(Outcome::RetainedFailure {
            attempted_store: store == 1,
            fault,
        }),
        _ => None,
    }
}
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capture {
    pub before: [u32; 54],
    pub after: [u32; 54],
    pub started: u64,
    pub finished: u64,
    pub sequence: u64,
    pub phase: u64,
}
impl Default for Capture {
    fn default() -> Self {
        Self {
            before: [0; 54],
            after: [0; 54],
            started: 0,
            finished: 0,
            sequence: 0,
            phase: 0,
        }
    }
}
pub const SNAPSHOT_BYTES: usize = 560;
pub fn snapshot_reply(
    r: Request,
    epoch: u64,
    result: Result<[u32; 2], Fault>,
    store: bool,
    finished: u64,
    c: Capture,
) -> [u8; SNAPSHOT_BYTES] {
    let mut b = [0; SNAPSHOT_BYTES];
    b[..96].copy_from_slice(&reply(r, epoch, result, store, finished));
    for (i, v) in c.before.iter().chain(&c.after).enumerate() {
        b[96 + i * 4..100 + i * 4].copy_from_slice(&v.to_le_bytes());
    }
    for (i, v) in [c.started, c.finished, c.sequence, c.phase]
        .iter()
        .enumerate()
    {
        b[528 + i * 8..536 + i * 8].copy_from_slice(&v.to_le_bytes());
    }
    b
}
pub fn decode_snapshot(
    b: &[u8],
    handles: usize,
    r: Request,
    start: u64,
    now: u64,
) -> Option<(Outcome, Capture)> {
    if b.len() != SNAPSHOT_BYTES {
        return None;
    }
    let outcome = decode_reply(&b[..96], handles, r, start, now)?;
    let mut c = Capture::default();
    for (i, v) in c.before.iter_mut().chain(&mut c.after).enumerate() {
        *v = u32::from_le_bytes(b[96 + i * 4..100 + i * 4].try_into().ok()?);
    }
    let w = |i: usize| u64::from_le_bytes(b[528 + i * 8..536 + i * 8].try_into().unwrap());
    (c.started, c.finished, c.sequence, c.phase) = (w(0), w(1), w(2), w(3));
    if matches!(outcome, Outcome::PoweredReadOnly { .. }) {
        if c.started < start
            || c.finished < c.started
            || c.finished > now
            || c.sequence == 0
            || c.sequence > (admac_muted_plan::MAX_POLLS as u64 * 2 + 32)
            || c.phase != 2
        {
            return None;
        }
        if c.before[8] & (255 | (1 << 31) | (1 << 28) | (1 << 11) | (1 << 10)) != 0
            || c.after[8] & (255 | (1 << 31) | (1 << 28) | (1 << 11) | (1 << 10)) != 255
        {
            return None;
        }
        for i in 0..54 {
            if i != 8 && c.before[i] != c.after[i] {
                return None;
            }
        }
    }
    Some((outcome, c))
}

pub const DIAGNOSTIC_BYTES: usize = SNAPSHOT_BYTES + crate::diagnostic::Diagnostic::BYTES;
pub fn diagnostic_reply(
    r: Request,
    epoch: u64,
    result: Result<[u32; 2], Fault>,
    store: bool,
    finished: u64,
    c: Capture,
    d: crate::diagnostic::Diagnostic,
) -> [u8; DIAGNOSTIC_BYTES] {
    let mut b = [0; DIAGNOSTIC_BYTES];
    b[..SNAPSHOT_BYTES].copy_from_slice(&snapshot_reply(r, epoch, result, store, finished, c));
    b[SNAPSHOT_BYTES..].copy_from_slice(&d.encode());
    b
}
pub fn decode_diagnostic(
    b: &[u8],
    handles: usize,
    r: Request,
    start: u64,
    now: u64,
) -> Option<(Outcome, Capture, crate::diagnostic::Diagnostic)> {
    if b.len() != DIAGNOSTIC_BYTES {
        return None;
    }
    let (outcome, c) = decode_snapshot(&b[..SNAPSHOT_BYTES], handles, r, start, now)?;
    Some((
        outcome,
        c,
        crate::diagnostic::Diagnostic::decode(&b[SNAPSHOT_BYTES..])?,
    ))
}
