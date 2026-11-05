//! Fixed private D0 NoWrite framing. No arbitrary config fields or S3 proof.
pub const REQUEST_BYTES: usize = 32;
pub const REPLY_BYTES: usize = 64;
pub const RESTORE_PROOF: u32 = 7; // completed NoWrite + checked PCI + resumed GPU
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Operation {
    Seal = 1,
    Restore = 2,
    Query = 3,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum State {
    ResetOwned = 0,
    Sealed = 1,
    Quarantined = 2,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Phase {
    Cold = 0,
    BeforeGpu = 1,
    NoWriteRestored = 2,
    Failed = 3,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i64)]
pub enum Status {
    Ok = 0,
    Sequence = -1,
    State = -2,
    Hardware = -3,
    Quarantined = -4,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub operation: Operation,
    pub epoch: u64,
    pub sequence: u64,
    pub flags: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reply {
    pub operation: Operation,
    pub epoch: u64,
    pub sequence: u64,
    pub status: Status,
    pub state: State,
    pub phase: Phase,
    pub generation: u64,
    pub checked_ns: u64,
}
fn d(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}
fn q(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}
fn operation(n: u32) -> Option<Operation> {
    match n {
        1 => Some(Operation::Seal),
        2 => Some(Operation::Restore),
        3 => Some(Operation::Query),
        _ => None,
    }
}
impl Request {
    pub fn encode(self) -> [u8; REQUEST_BYTES] {
        let mut b = [0; REQUEST_BYTES];
        b[..4].copy_from_slice(b"HDP1");
        b[4..8].copy_from_slice(&(self.operation as u32).to_le_bytes());
        b[8..16].copy_from_slice(&self.epoch.to_le_bytes());
        b[16..24].copy_from_slice(&self.sequence.to_le_bytes());
        b[24..28].copy_from_slice(&self.flags.to_le_bytes());
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != REQUEST_BYTES || &b[..4] != b"HDP1" || b[28..] != [0; 4] {
            return None;
        }
        Some(Self {
            operation: operation(d(b, 4))?,
            epoch: q(b, 8),
            sequence: q(b, 16),
            flags: d(b, 24),
        })
    }
}
impl Reply {
    pub fn encode(self) -> [u8; REPLY_BYTES] {
        let mut b = [0; REPLY_BYTES];
        b[..4].copy_from_slice(b"HDA1");
        b[4..8].copy_from_slice(&(self.operation as u32).to_le_bytes());
        b[8..16].copy_from_slice(&self.epoch.to_le_bytes());
        b[16..24].copy_from_slice(&self.sequence.to_le_bytes());
        b[24..32].copy_from_slice(&(self.status as i64).to_le_bytes());
        b[32..36].copy_from_slice(&(self.state as u32).to_le_bytes());
        b[36..40].copy_from_slice(&(self.phase as u32).to_le_bytes());
        b[40..48].copy_from_slice(&self.generation.to_le_bytes());
        b[48..56].copy_from_slice(&self.checked_ns.to_le_bytes());
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != REPLY_BYTES || &b[..4] != b"HDA1" || b[56..] != [0; 8] {
            return None;
        }
        Some(Self {
            operation: operation(d(b, 4))?,
            epoch: q(b, 8),
            sequence: q(b, 16),
            status: match q(b, 24) as i64 {
                0 => Status::Ok,
                -1 => Status::Sequence,
                -2 => Status::State,
                -3 => Status::Hardware,
                -4 => Status::Quarantined,
                _ => return None,
            },
            state: match d(b, 32) {
                0 => State::ResetOwned,
                1 => State::Sealed,
                2 => State::Quarantined,
                _ => return None,
            },
            phase: match d(b, 36) {
                0 => Phase::Cold,
                1 => Phase::BeforeGpu,
                2 => Phase::NoWriteRestored,
                3 => Phase::Failed,
                _ => return None,
            },
            generation: q(b, 40),
            checked_ns: q(b, 48),
        })
    }
}
