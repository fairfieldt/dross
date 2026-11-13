//! Internal fixed file-service transport seam; no user-selected operations.
use crate::{Result, qrtr::Address};
use alloc::vec::Vec;
pub const RMTFS_PORT: u32 = 68;
pub const RFSA_PORT: u32 = 69;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Ticket {
    pub owner: u64,
    pub serial: u64,
}
pub struct Reply {
    pub ticket: Ticket,
    pub local: u32,
    pub peer: Address,
    pub bytes: Vec<u8>,
}
/// The actual scoped kernel owner checks current process/MSS epoch, power,
/// watchdog and finite guard. All offsets are private buffer-relative ranges.
/// begin/end bound one operation; implementations cap chunks to 64 KiB and the operation to a fixed window (1 s).
pub trait Memory {
    fn begin(&mut self) -> Result<()>;
    fn read(&mut self, offset: usize, out: &mut [u8]) -> Result<()>;
    fn write(&mut self, offset: usize, bytes: &[u8]) -> Result<()>;
    fn end(&mut self) -> Result<()>;
    /// The service passed a step of the current request (its name), for an owner that times them. No effect by default.
    fn mark(&mut self, _step: &'static str) {}
}
/// Cached protocol metadata only, never file contents or IOVEC payload.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RequestMeta {
    pub local: u32,
    pub peer: Address,
    pub bytes: usize,
    pub header: Option<(u8, u16, u16, u16)>,
}
impl RequestMeta {
    pub fn capture(local: u32, peer: Address, bytes: &[u8]) -> Self {
        let header = if bytes.len() >= 7 {
            Some((
                bytes[0],
                u16::from_le_bytes([bytes[1], bytes[2]]),
                u16::from_le_bytes([bytes[3], bytes[4]]),
                u16::from_le_bytes([bytes[5], bytes[6]]),
            ))
        } else {
            None
        };
        Self { local, peer, bytes: bytes.len(), header }
    }
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Diagnostic {
    pub stage: &'static str,
    pub failed: bool,
    pub request: Option<RequestMeta>,
    pub expected_rmtfs: Option<Address>,
    pub expected_rfsa: Option<Address>,
    /// The last ALLOC_BUFF size answered with an error, if any.
    pub refused_alloc: Option<u32>,
    /// The request's first iovec entry (sector, address, sectors), its entry
    /// count and whether it writes: geometry only, never payload.
    pub iovec: Option<((u32, u32, u32), usize, bool)>,
}
/// One mandatory real provider, serialized commit and actual send receipts.
/// An unavailable provider may exist as an explicit test fixture only.
pub trait Services {
    fn bind(&mut self, node: u32) -> Result<()>;
    fn receive(&mut self, local: u32, peer: Address, request: &[u8]) -> Result<()>;
    fn poll(&mut self, memory: &mut impl Memory) -> Result<Option<Reply>>;
    fn sent(&mut self, ticket: Ticket) -> Result<()>;
    fn drained(&self) -> bool;
    fn quarantine(&mut self);
    fn diagnostic(&self) -> Diagnostic {
        Diagnostic::default()
    }
}
