// SPDX-License-Identifier: GPL-2.0-only
//! Fixed initial-boot J413 SIO SID2 deny-only transaction; never a DMA domain,
//! wake token, reset, drain, AP88-high, codec, clock or power API.
pub const VERSION: u64 = 1;
pub const SCOPE: u64 = 0x8112_0200;
pub const CLAIM: u64 = 0;
pub const ADVANCE: u64 = 1;
pub const QUERY: u64 = 2;
pub const PHASE_UNCLAIMED: u64 = 0;
pub const PHASE_BEFORE: u64 = 1;
pub const PHASE_BEFORE_AGAIN: u64 = 2;
pub const PHASE_DENY: u64 = 3;
pub const PHASE_DENY_READBACK: u64 = 4;
pub const PHASE_FLUSH1: u64 = 5;
pub const PHASE_WAIT1: u64 = 6;
pub const PHASE_ENABLE: u64 = 7;
pub const PHASE_FLUSH2: u64 = 8;
pub const PHASE_WAIT2: u64 = 9;
pub const PHASE_AFTER: u64 = 10;
pub const PHASE_DENY_RETAINED: u64 = 11;
pub const PHASE_FAULT_RETAINED: u64 = 12;
/// syscall118 (cap,op,epoch,output,bytes,0). CLAIM requires epoch/output/bytes0
/// and returns the one-use epoch. ADVANCE requires output/bytes0 and returns
/// phase; one fixed bounded step per call, no kernel BUSY polling loop. QUERY
/// requires exactly Snapshot::BYTES and returns a source-only diagnostic copy.
/// READ for QUERY, WRITE otherwise. CPU0 only, checked before handles/Gate.
/// Initial grant READ|WRITE|TRANSFER; CLAIM strips TRANSFER on that exact slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct Snapshot {
    pub version: u64,
    pub scope: u64,
    pub epoch: u64,
    pub phase: u64,
    pub error: u64,
    pub started_ns: u64,
    pub last_ns: u64,
    pub deadline_ns: u64,
    pub attempted_store: u64,
    pub irq_seen: u64,
    pub irq_at_ns: u64,
    pub irq_duplicate: u64,
    pub irq_source: u64,
    pub before: [u32; 54],
    pub observed: [u32; 54],
}
impl Default for Snapshot {
    fn default() -> Self {
        Self {
            version: 0,
            scope: 0,
            epoch: 0,
            phase: 0,
            error: 0,
            started_ns: 0,
            last_ns: 0,
            deadline_ns: 0,
            attempted_store: 0,
            irq_seen: 0,
            irq_at_ns: 0,
            irq_duplicate: 0,
            irq_source: 0,
            before: [0; 54],
            observed: [0; 54],
        }
    }
}
impl Snapshot {
    pub const BYTES: usize = 536;
    pub fn encode(&self) -> [u8; Self::BYTES] {
        let mut b = [0; Self::BYTES];
        let words = [
            self.version,
            self.scope,
            self.epoch,
            self.phase,
            self.error,
            self.started_ns,
            self.last_ns,
            self.deadline_ns,
            self.attempted_store,
            self.irq_seen,
            self.irq_at_ns,
            self.irq_duplicate,
            self.irq_source,
        ];
        for (i, v) in words.iter().enumerate() {
            b[i * 8..i * 8 + 8].copy_from_slice(&v.to_le_bytes())
        }
        for (i, v) in self.before.iter().chain(&self.observed).enumerate() {
            b[104 + i * 4..108 + i * 4].copy_from_slice(&v.to_le_bytes())
        }
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::BYTES {
            return None;
        }
        let w = |i: usize| u64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().unwrap());
        let mut s = Self {
            version: w(0),
            scope: w(1),
            epoch: w(2),
            phase: w(3),
            error: w(4),
            started_ns: w(5),
            last_ns: w(6),
            deadline_ns: w(7),
            attempted_store: w(8),
            irq_seen: w(9),
            irq_at_ns: w(10),
            irq_duplicate: w(11),
            irq_source: w(12),
            ..Default::default()
        };
        for (i, v) in s.before.iter_mut().chain(&mut s.observed).enumerate() {
            *v = u32::from_le_bytes(b[104 + i * 4..108 + i * 4].try_into().unwrap())
        }
        Some(s)
    }
}
const _: () = assert!(core::mem::size_of::<Snapshot>() == Snapshot::BYTES);
