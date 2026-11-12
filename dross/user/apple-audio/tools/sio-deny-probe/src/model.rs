// SPDX-License-Identifier: GPL-2.0-only
//! CPU-only fake118 replies. Never used by the physical native entry point.
extern crate alloc;
use crate::{LIMIT_NS, Ops, READY};
use alloc::vec::Vec;
use dross_abi::{Error, rights, sio_admac_deny as abi};
pub fn image() -> [u32; 54] {
    let mut v = [0; 54];
    v[..10].copy_from_slice(&[
        0xff, 0xf0000ff, 0xf0000ff, 0x2ff, 0x2ff, 0x2ff, 0xff, 0xf0000ff, 0x200, 0x76a02,
    ]);
    v[10..22].copy_from_slice(&[
        0xbed01022, 0x31221003, 0x24200101, 0x40010, 0x100, 0x10900000, 0, 0x25040804, 0xe, 2, 2, 0,
    ]);
    v[22..38].copy_from_slice(&[
        1, 1, 0x106, 0x801, 0x301, 0x701, 1, 0x501, 0x201, 0x601, 0x901, 0xa01, 0x301, 0x301,
        0xd06, 0xd01,
    ]);
    v[38..].copy_from_slice(&[
        0, 0, 0, 0x66214, 0x8d21f0, 0x42420, 0x1e490, 0xc0e5b8, 0xc23c84, 0x275f44, 0x125320,
        0x6659d0, 0x553a8, 0x83e294, 0x310570, 0x913240,
    ]);
    v
}
pub struct Model {
    pub calls: Vec<&'static str>,
    pub now: u64,
    pub started: u64,
    pub phase: u64,
    pub claimed: bool,
    pub info_override: Option<[u64; 6]>,
    pub post_info_override: Option<[u64; 6]>,
    pub claim_epoch: u64,
    pub fail: Option<&'static str>,
    pub late: Option<&'static str>,
    pub mutation: Option<(bool, usize, u32)>,
    pub stale: bool,
    pub extra: Option<fn(&mut abi::Snapshot)>,
    pub freeze_wait: bool,
}
impl Model {
    pub fn new() -> Self {
        Self {
            calls: Vec::new(),
            now: 1000,
            started: 0,
            phase: 1,
            claimed: false,
            info_override: None,
            post_info_override: None,
            claim_epoch: 1,
            fail: None,
            late: None,
            mutation: None,
            stale: false,
            extra: None,
            freeze_wait: false,
        }
    }
    fn op(&mut self, n: &'static str) -> Result<(), Error> {
        self.calls.push(n);
        if self.late == Some(n) {
            self.now += LIMIT_NS
        }
        if self.fail == Some(n) {
            return Err(Error::TimedOut);
        }
        Ok(())
    }
}
impl Ops for Model {
    fn clock(&mut self) -> Result<u64, Error> {
        self.op("clock")?;
        self.now += 100;
        Ok(self.now)
    }
    fn info(&mut self, h: u32) -> Result<[u64; 6], Error> {
        self.op("info")?;
        if h == 8 {
            return Ok([2, rights::WRITE as u64, 0, 0, 0, 0]);
        }
        assert_eq!(h, 7);
        Ok((if self.claimed {
            self.post_info_override.or(self.info_override)
        } else {
            self.info_override
        })
        .unwrap_or([
            8,
            (rights::READ | rights::WRITE | if self.claimed { 0 } else { rights::TRANSFER }) as u64,
            1,
            12,
            0,
            abi::SCOPE,
        ]))
    }
    fn claim(&mut self, h: u32) -> Result<u64, Error> {
        assert_eq!(h, 7);
        assert!(!self.claimed);
        self.op("claim")?;
        self.claimed = true;
        self.started = self.now;
        Ok(self.claim_epoch)
    }
    fn advance(&mut self, h: u32, e: u64) -> Result<u64, Error> {
        assert_eq!((h, e), (7, 1));
        self.op("advance")?;
        if !(self.freeze_wait && self.phase == 6) {
            self.phase += 1;
        }
        Ok(self.phase)
    }
    fn query(&mut self, h: u32, e: u64) -> Result<abi::Snapshot, Error> {
        assert_eq!((h, e), (7, 1));
        self.op("query")?;
        let mut s = abi::Snapshot {
            version: abi::VERSION,
            scope: abi::SCOPE,
            epoch: if self.stale { 2 } else { e },
            phase: self.phase,
            started_ns: self.started,
            last_ns: self.started,
            deadline_ns: self.started + LIMIT_NS,
            attempted_store: u64::from(self.phase >= 4),
            ..Default::default()
        };
        if self.phase >= 2 {
            s.before = image();
            s.observed = s.before;
        }
        if self.phase == 11 {
            s.observed[14] = 0x102;
            s.observed[21] = 4;
            s.observed[24] = 0;
            if let Some((pre, index, value)) = self.mutation {
                if pre {
                    s.before[index] = value
                } else {
                    s.observed[index] = value
                }
            }
        }
        if let Some(f) = self.extra {
            f(&mut s)
        }
        Ok(s)
    }
    fn ready(&mut self, h: u32, b: &[u8]) -> Result<(), Error> {
        assert_eq!(h, 8);
        assert_eq!(b, READY);
        self.op("ready")
    }
}
#[cfg(test)]
mod tests;
