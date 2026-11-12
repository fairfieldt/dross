// SPDX-License-Identifier: GPL-2.0-only
//! Private trusted PMGR enrollment + exactly two post-wake RO captures.
//! No address/SID/flags/map/leaf/reclaim/start/publication/high operands.
pub const VERSION: u64 = 1;
pub const SCOPE: u64 = 0x8112_0201;
pub const ENROLL: u64 = 0;
pub const CAPTURE: u64 = 1;
pub const QUERY: u64 = 2;
pub const PHASE_ROOT_RETAINED: u64 = 1;
pub const PHASE_FRESH_RETAINED: u64 = 2;
pub const PHASE_FAULT_RETAINED: u64 = 3;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub op: u64,
    pub deny: u32,
    pub pmgr: u32,
    pub route: u32,
    pub deny_epoch: u64,
    pub deadline: u64,
    pub epoch: u64,
}
impl Request {
    pub const BYTES: usize = 64;
    pub fn encode(self) -> [u8; 64] {
        let mut b = [0; 64];
        for (i, v) in [
            VERSION,
            self.op,
            self.deny as u64,
            self.pmgr as u64,
            self.route as u64,
            self.deny_epoch,
            self.deadline,
            self.epoch,
        ]
        .iter()
        .enumerate()
        {
            b[i * 8..i * 8 + 8].copy_from_slice(&v.to_le_bytes());
        }
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != 64 {
            return None;
        }
        let w = |i: usize| u64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().unwrap());
        if w(0) != VERSION || w(1) > QUERY {
            return None;
        }
        let r = Self {
            op: w(1),
            deny: u32::try_from(w(2)).ok()?,
            pmgr: u32::try_from(w(3)).ok()?,
            route: u32::try_from(w(4)).ok()?,
            deny_epoch: w(5),
            deadline: w(6),
            epoch: w(7),
        };
        if r.deny == 0
            || r.pmgr == 0
            || r.route == 0
            || r.deny_epoch == 0
            || r.deadline == 0
            || (r.op == ENROLL) != (r.epoch == 0)
        {
            return None;
        }
        Some(r)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reply {
    pub epoch: u64,
    pub deny_epoch: u64,
    pub phase: u64,
    pub generation: u64,
    pub floor: u64,
    pub deadline: u64,
    pub previous_end: u64,
    pub started: u64,
    pub finished: u64,
    pub loads: u64,
    pub root_bytes: u64,
    pub error: u64,
    pub words: [u32; 54],
}
impl Reply {
    pub const BYTES: usize = 328;
    pub fn encode(self) -> [u8; Self::BYTES] {
        let mut b = [0; Self::BYTES];
        for (i, v) in [
            VERSION,
            SCOPE,
            self.epoch,
            self.deny_epoch,
            self.phase,
            self.generation,
            self.floor,
            self.deadline,
            self.previous_end,
            self.started,
            self.finished,
            self.loads,
            self.root_bytes,
            self.error,
        ]
        .iter()
        .enumerate()
        {
            b[i * 8..i * 8 + 8].copy_from_slice(&v.to_le_bytes());
        }
        for (i, v) in self.words.iter().enumerate() {
            b[112 + i * 4..116 + i * 4].copy_from_slice(&v.to_le_bytes());
        }
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::BYTES {
            return None;
        }
        let w = |i: usize| u64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().unwrap());
        if w(0) != VERSION || w(1) != SCOPE {
            return None;
        }
        let mut r = Self {
            epoch: w(2),
            deny_epoch: w(3),
            phase: w(4),
            generation: w(5),
            floor: w(6),
            deadline: w(7),
            previous_end: w(8),
            started: w(9),
            finished: w(10),
            loads: w(11),
            root_bytes: w(12),
            error: w(13),
            words: [0; 54],
        };
        for (i, v) in r.words.iter_mut().enumerate() {
            *v = u32::from_le_bytes(b[112 + i * 4..116 + i * 4].try_into().unwrap());
        }
        Some(r)
    }
}

impl Default for Reply {
    fn default() -> Self {
        Self {
            epoch: 0,
            deny_epoch: 0,
            phase: 0,
            generation: 0,
            floor: 0,
            deadline: 0,
            previous_end: 0,
            started: 0,
            finished: 0,
            loads: 0,
            root_bytes: 0,
            error: 0,
            words: [0; 54],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_wire_shapes() {
        let r = Request {
            op: ENROLL,
            deny: 1,
            pmgr: 2,
            route: 3,
            deny_epoch: 1,
            deadline: 100,
            epoch: 0,
        };
        assert_eq!(Request::decode(&r.encode()), Some(r));
        for n in [0, 1, 63] {
            assert!(Request::decode(&[0; 64][..n]).is_none());
        }
        for word in 0..8 {
            let mut b = r.encode();
            let bad = match word {
                0 => 2,
                1 => 3,
                2..=4 => 1u64 << 32,
                5..=6 => 0,
                _ => 1,
            };
            b[word * 8..word * 8 + 8].copy_from_slice(&bad.to_le_bytes());
            assert!(Request::decode(&b).is_none(), "word {word}");
        }
        for op in [CAPTURE, QUERY] {
            let q = Request { op, epoch: 1, ..r };
            assert_eq!(Request::decode(&q.encode()), Some(q));
        }
        let mut v = Reply::default();
        v.epoch = 1;
        v.words = core::array::from_fn(|i| i as u32 * 19);
        assert_eq!(Reply::decode(&v.encode()), Some(v));
        let mut b = v.encode();
        b[8] ^= 1;
        assert!(Reply::decode(&b).is_none());
        assert_ne!(crate::sys::SIO_ADMAC_GUARD, crate::sys::SIO_ADMAC_DENY);
    }
}
