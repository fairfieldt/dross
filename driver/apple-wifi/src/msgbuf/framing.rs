//! Initial control-buffer posts and checked IOCTL/event completion payloads.
use crate::{Error, Result, control, le16, le32};
use core::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BufferKind {
    IoctlResponse,
    Event,
}

/// Wire packet ID in the pinned RX table (NR_RX_PKTIDS), not a DMA handle or
/// proof that a buffer was posted. Zero is a valid RX packet ID in msgbuf.c.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BufferId(u32);
impl BufferId {
    pub fn new(id: u32) -> Result<Self> {
        if id >= 2048 {
            return Err(Error::Malformed);
        }
        Ok(Self(id))
    }
    pub const fn value(self) -> u32 {
        self.0
    }
}

/// Protocol metadata only. The transport must look up this ID in its own live,
/// epoch-bound custody table before using a completion; this struct owns none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PostedBuffer {
    kind: BufferKind,
    id: BufferId,
    capacity: u16,
}
impl PostedBuffer {
    pub fn new(kind: BufferKind, id: BufferId, capacity: u16) -> Result<Self> {
        if capacity == 0 || capacity > 8192 {
            return Err(Error::Malformed);
        }
        Ok(Self { kind, id, capacity })
    }
    /// Bytes 0..16 of msgbuf_rx_ioctl_resp_or_event. The transport supplies the
    /// address at 16..24 and zero reserved 24..40 in its retained 40-byte item.
    /// A prefix alone is deliberately not a publishable request.
    pub fn post_prefix(self) -> [u8; 16] {
        let mut bytes = [0; 16];
        bytes[0] = match self.kind {
            BufferKind::IoctlResponse => 11,
            BufferKind::Event => 13,
        };
        bytes[4..8].copy_from_slice(&self.id.0.to_le_bytes());
        bytes[8..10].copy_from_slice(&self.capacity.to_le_bytes());
        bytes
    }
    /// Validate metadata against a still-live table entry and bound the payload
    /// to both its posted capacity and the CPU-visible synchronized bytes.
    /// This does not consume the entry or establish reuse/reclamation safety.
    pub fn payload_range(
        self,
        completion: BufferCompletion,
        rx_dataoffset: u32,
        visible_bytes: usize,
    ) -> Result<Range<usize>> {
        if completion.id != self.id || completion.kind != self.kind {
            return Err(Error::Stale);
        }
        let start = if self.kind == BufferKind::Event {
            usize::try_from(rx_dataoffset).map_err(|_| Error::Malformed)?
        } else {
            0
        };
        let end = start.checked_add(usize::from(completion.length)).ok_or(Error::Malformed)?;
        if end > usize::from(self.capacity) || end > visible_bytes {
            return Err(Error::Malformed);
        }
        if completion.status != 0 {
            return Err(Error::Firmware(completion.status));
        }
        Ok(start..end)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BufferCompletion {
    pub kind: BufferKind,
    pub id: BufferId,
    pub interface: u8,
    /// Preserved without interpretation: source does not consume these fields
    /// for control-buffer completions. They never grant flow-ring authority.
    pub flags: u8,
    pub flow_ring_id: u16,
    pub status: i16,
    pub length: u16,
    pub detail: CompletionDetail,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompletionDetail {
    Ioctl { transaction: u16, command: u32 },
    Event { sequence: u16 },
}
impl BufferCompletion {
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        if bytes.len() != 24 {
            return Err(Error::Truncated);
        }
        let (kind, detail) = match bytes[0] {
            12 => {
                let c = control::Completion::decode(bytes)?;
                if c.transaction == 0 {
                    return Err(Error::Malformed);
                }
                (BufferKind::IoctlResponse, CompletionDetail::Ioctl { transaction: c.transaction, command: c.command })
            }
            14 => (BufferKind::Event, CompletionDetail::Event { sequence: le16(bytes, 14) }),
            _ => return Err(Error::Unsupported),
        };
        let length = le16(bytes, 12);
        if length > 8192 {
            return Err(Error::Malformed);
        }
        Ok(Self {
            kind,
            detail,
            id: BufferId::new(le32(bytes, 4))?,
            interface: bytes[1],
            flags: bytes[2],
            flow_ring_id: le16(bytes, 10),
            status: le16(bytes, 8) as i16,
            length,
        })
    }
}
