//! Private suspend-owner endpoint. No handles on either message. A PARK
//! acknowledgement means the gate stays closed until CANCEL or WAKE has
//! completed, not just that the owner was idle when sampled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Op {
    Check = 1,
    Park,
    Cancel,
    Wake,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Status {
    Done,
    Refused,
    Uncertain,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub op: Op,
    pub epoch: u64,
    pub deadline: u64,
}
fn d(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}
fn q(b: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(b[i..i + 8].try_into().unwrap())
}
impl Request {
    pub fn encode(self) -> [u8; 32] {
        let mut b = [0; 32];
        b[..4].copy_from_slice(b"VSP1");
        b[4..8].copy_from_slice(&(self.op as u32).to_le_bytes());
        b[8..16].copy_from_slice(&self.epoch.to_le_bytes());
        b[16..24].copy_from_slice(&self.deadline.to_le_bytes());
        b
    }
    pub fn decode(b: &[u8], handles: usize) -> Option<Self> {
        if handles != 0
            || b.len() != 32
            || &b[..4] != b"VSP1"
            || q(b, 24) != 0
            || q(b, 8) == 0
            || q(b, 16) == 0
        {
            return None;
        }
        Some(Self {
            op: match d(b, 4) {
                1 => Op::Check,
                2 => Op::Park,
                3 => Op::Cancel,
                4 => Op::Wake,
                _ => return None,
            },
            epoch: q(b, 8),
            deadline: q(b, 16),
        })
    }
    pub fn reply(self, result: Status) -> [u8; 32] {
        let mut b = self.encode();
        b[..4].copy_from_slice(b"VSA1");
        b[16..].fill(0);
        b[16..20].copy_from_slice(&(result as u32).to_le_bytes());
        b
    }
    pub fn status(self, b: &[u8], handles: usize) -> Option<Status> {
        if handles != 0
            || b.len() != 32
            || &b[..4] != b"VSA1"
            || d(b, 4) != self.op as u32
            || q(b, 8) != self.epoch
            || b[20..] != [0; 12]
        {
            return None;
        }
        match d(b, 16) {
            0 => Some(Status::Done),
            1 if matches!(self.op, Op::Check | Op::Park) => Some(Status::Refused),
            2 => Some(Status::Uncertain),
            _ => None,
        }
    }
}

/// Enforces CHECK -> PARK -> CANCEL/WAKE on one continuously live owner.
/// Use a fresh monotonic epoch for every attempt. Never retry hardware work
/// on duplicate requests. An ambiguous transition pins the owner's gate.
#[derive(Default)]
pub struct Gate {
    checked: u64,
    parked: bool,
    poisoned: bool,
    last: Option<(Request, Status)>,
}
impl Gate {
    pub fn parked(&self) -> bool {
        self.parked || self.poisoned
    }
    pub fn apply(&mut self, r: Request, now: u64, work: impl FnOnce() -> Status) -> Status {
        use Status::*;
        if let Some((prev, result)) = self.last {
            if r == prev {
                return result;
            }
        }
        if self.poisoned || r.epoch == 0 || (self.parked && r.epoch != self.checked) {
            return Uncertain;
        }
        let allowed = match r.op {
            Op::Check => !self.parked && r.epoch > self.checked,
            Op::Park => {
                !self.parked
                    && self
                        .last
                        .is_some_and(|(p, s)| p.op == Op::Check && p.epoch == r.epoch && s == Done)
            }
            Op::Wake | Op::Cancel => self.parked && r.epoch == self.checked,
        };
        if !allowed || now >= r.deadline {
            return if !self.parked && matches!(r.op, Op::Check | Op::Park) {
                Refused
            } else {
                Uncertain
            };
        }
        let mut s = work();
        if r.op == Op::Check {
            self.checked = r.epoch;
        }
        if matches!(r.op, Op::Wake | Op::Cancel) && s == Refused {
            s = Uncertain;
        }
        if s == Done {
            self.parked = r.op == Op::Park;
        }
        if s == Uncertain && r.op != Op::Check {
            self.poisoned = true;
        }
        self.last = Some((r, s));
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn transaction() {
        use Op::*;
        use Status::*;
        let mut g = Gate::default();
        let mut r = Request {
            op: Park,
            epoch: 2,
            deadline: 100,
        };
        assert_eq!(g.apply(r, 1, || panic!()), Refused);
        r.op = Check;
        assert_eq!(g.apply(r, 1, || Done), Done);
        r.op = Park;
        assert_eq!(g.apply(r, 1, || Done), Done);
        assert_eq!(g.apply(r, 2, || panic!()), Done);
        let w = Request { op: Wake, ..r };
        assert_eq!(
            g.apply(Request { epoch: 3, ..w }, 2, || panic!()),
            Uncertain
        );
        assert!(g.parked());
        assert_eq!(g.apply(w, 2, || Refused), Uncertain);
        assert!(g.parked());
    }
    #[test]
    fn frames() {
        let r = Request {
            op: Op::Wake,
            epoch: 2,
            deadline: 3,
        };
        assert_eq!(Request::decode(&r.encode(), 0), Some(r));
        assert_eq!(Request::decode(&r.encode(), 1), None);
        assert_eq!(r.status(&r.reply(Status::Refused), 0), None);
        assert_eq!(r.status(&r.reply(Status::Done), 0), Some(Status::Done));
    }
}

impl Gate {
    /// Consume at most one private request. Malformed records never invoke
    /// work. Failure delivering a proof does not release a parked owner.
    pub fn poll(
        &mut self,
        ch: crate::Handle,
        work: impl FnOnce(Request) -> Status,
    ) -> Result<bool, crate::Error> {
        use crate::{Error, Handle, sys};
        let mut b = [0; 33];
        let mut h = [Handle(0); crate::abi::MSG_HANDLES];
        let (n, count) = match sys::channel_read(ch, &mut b, &mut h, 0) {
            Err(Error::TimedOut | Error::ShouldWait) => return Ok(false),
            other => other?,
        };
        for &handle in &h[..count] {
            let _ = sys::close(handle);
        }
        let r = Request::decode(&b[..n], count).ok_or(Error::InvalidArgs)?;
        let s = self.apply(r, sys::clock(), || {
            let s = work(r);
            if sys::clock() < r.deadline {
                s
            } else if r.op == Op::Check {
                Status::Refused
            } else {
                Status::Uncertain
            }
        });
        sys::channel_write(ch, &r.reply(s), &[])?;
        Ok(true)
    }
}
