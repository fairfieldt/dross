// SPDX-License-Identifier: GPL-2.0-or-later
//! Suspend participants: one private channel from powerd to each driver that
//! takes part (the driver names its end `power-participant`). powerd sends a
//! quiesce or a resume; the driver acknowledges or refuses before the deadline.
//! A refusal or a missed deadline aborts the suspend, and every participant
//! that acknowledged a quiesce then gets a resume, even if the machine never slept.
//!
//! The display owner also takes a dim (`PMD1`) from the display's idle policy (`display_idle`), which a resume undoes;
//! the policy sends it, a quiesce and a resume to the display alone.
//!
//! Requests are 32 bytes: magic `PMQ1` (quiesce), `PMR1` (resume) or `PMD1` (dim), 4 zero
//! bytes, nonzero u64 epoch, u64 absolute monotonic deadline (ns), 8 zero bytes.
//! Replies are 32 bytes: magic `PMA1`, i32 status, the request's epoch, 16 zero
//! bytes. Little-endian, no attachments.
pub const BYTES: usize = 32;
/// The furthest ahead a request's deadline may be.
pub const MAX_NS: u64 = 5_000_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Quiesce,
    Resume,
    Dim,
}
impl Kind {
    const fn magic(self) -> [u8; 4] {
        match self {
            Self::Quiesce => *b"PMQ1",
            Self::Resume => *b"PMR1",
            Self::Dim => *b"PMD1",
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub kind: Kind,
    pub epoch: u64,
    pub deadline: u64,
}
impl Request {
    pub fn encode(self) -> [u8; BYTES] {
        let mut b = [0; BYTES];
        b[..4].copy_from_slice(&self.kind.magic());
        b[8..16].copy_from_slice(&self.epoch.to_le_bytes());
        b[16..24].copy_from_slice(&self.deadline.to_le_bytes());
        b
    }
    /// A request still in time at `now`, or None.
    pub fn decode(b: &[u8], attachments: usize, now: u64) -> Option<Self> {
        if attachments != 0 || b.len() != BYTES || b[4..8] != [0; 4] || b[24..] != [0; 8] {
            return None;
        }
        let kind = [Kind::Quiesce, Kind::Resume, Kind::Dim].into_iter().find(|k| b[..4] == k.magic())?;
        let epoch = u64::from_le_bytes(b[8..16].try_into().ok()?);
        let deadline = u64::from_le_bytes(b[16..24].try_into().ok()?);
        (epoch != 0 && deadline > now && deadline - now <= MAX_NS).then_some(Self { kind, epoch, deadline })
    }
}
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Done = 0,
    /// The driver cannot quiesce now; the suspend is aborted.
    Refused = -2,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reply {
    pub status: Status,
    pub epoch: u64,
}
impl Reply {
    pub fn encode(self) -> [u8; BYTES] {
        let mut b = [0; BYTES];
        b[..4].copy_from_slice(b"PMA1");
        b[4..8].copy_from_slice(&(self.status as i32).to_le_bytes());
        b[8..16].copy_from_slice(&self.epoch.to_le_bytes());
        b
    }
    /// The reply to `request`, if it is one.
    pub fn decode(b: &[u8], attachments: usize, request: Request) -> Option<Self> {
        if attachments != 0 || b.len() != BYTES || b[..4] != *b"PMA1" || b[16..] != [0; 16] {
            return None;
        }
        if u64::from_le_bytes(b[8..16].try_into().ok()?) != request.epoch {
            return None;
        }
        let status = match i32::from_le_bytes(b[4..8].try_into().ok()?) {
            0 => Status::Done,
            -2 => Status::Refused,
            _ => return None,
        };
        Some(Self { status, epoch: request.epoch })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const R: Request = Request { kind: Kind::Quiesce, epoch: 7, deadline: 1_000 };
    #[test]
    fn requests_round_trip_and_reject_the_rest() {
        for kind in [Kind::Quiesce, Kind::Resume, Kind::Dim] {
            let r = Request { kind, ..R };
            assert_eq!(Request::decode(&r.encode(), 0, 10), Some(r));
        }
        assert_eq!(&R.encode()[..4], b"PMQ1");
        assert_eq!(Request::decode(&R.encode(), 1, 10), None);
        assert_eq!(Request::decode(&R.encode(), 0, 1_000), None);
        assert_eq!(Request::decode(&Request { epoch: 0, ..R }.encode(), 0, 10), None);
        assert_eq!(Request::decode(&Request { deadline: MAX_NS + 11, ..R }.encode(), 0, 10), None);
        let mut bad = R.encode();
        bad[5] = 1;
        assert_eq!(Request::decode(&bad, 0, 10), None);
        assert_eq!(Request::decode(&R.encode()[..31], 0, 10), None);
    }
    #[test]
    fn replies_match_their_request() {
        for status in [Status::Done, Status::Refused] {
            let reply = Reply { status, epoch: 7 };
            assert_eq!(Reply::decode(&reply.encode(), 0, R), Some(reply));
        }
        assert_eq!(Reply::decode(&Reply { status: Status::Done, epoch: 8 }.encode(), 0, R), None);
        let mut bad = Reply { status: Status::Done, epoch: 7 }.encode();
        bad[4] = 5;
        assert_eq!(Reply::decode(&bad, 0, R), None);
    }
}
