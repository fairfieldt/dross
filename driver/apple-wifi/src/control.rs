//! Pinned brcmfmac MSGbuf control records, fwil IOVARs and bounded single-flight
//! correlation. A timeout never proves that a DMA buffer can be reclaimed.
use crate::{Error, Result, le16, le32};
use alloc::{boxed::Box, vec::Vec};
use core::sync::atomic::{Ordering, compiler_fence};

pub const GET_VAR: u32 = 262;
pub const SET_VAR: u32 = 263;
pub const SET_WSEC_PMK: u32 = 268;
pub const MAX_INPUT: usize = 1518; // core.h: ETH_FRAME_LEN + ETH_FCS_LEN
pub const MAX_OUTPUT: usize = 8192; // core.h: BRCMF_DCMD_MAXLEN
pub const REQUEST_BYTES: usize = 40;
pub const COMPLETION_BYTES: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ioctl {
    pub interface: u8,
    pub command: u32,
    pub input_len: u16,
    pub output_len: u16,
    /// Owner-supplied device address of its retained control input buffer.
    pub input_iova: u64,
}
impl Ioctl {
    pub fn encode(self, transaction: u16) -> Result<[u8; REQUEST_BYTES]> {
        if transaction == 0
            || self.input_len as usize > MAX_INPUT
            || self.output_len as usize > MAX_OUTPUT
            || self.input_iova == 0
        {
            return Err(Error::Malformed);
        }
        let mut b = [0; REQUEST_BYTES];
        b[0] = 9;
        b[1] = self.interface;
        b[4..8].copy_from_slice(&0xfffeu32.to_le_bytes());
        b[8..12].copy_from_slice(&self.command.to_le_bytes());
        b[12..14].copy_from_slice(&transaction.to_le_bytes());
        b[14..16].copy_from_slice(&self.input_len.to_le_bytes());
        b[16..18].copy_from_slice(&self.output_len.to_le_bytes());
        b[24..32].copy_from_slice(&self.input_iova.to_le_bytes());
        Ok(b)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Completion {
    pub interface: u8,
    pub response_buffer: u32,
    pub status: i16,
    pub response_len: u16,
    pub transaction: u16,
    pub command: u32,
}
impl Completion {
    pub fn decode(b: &[u8]) -> Result<Self> {
        if b.len() != COMPLETION_BYTES {
            return Err(Error::Truncated);
        }
        if b[0] != 12 {
            return Err(Error::Unsupported);
        }
        Ok(Self {
            interface: b[1],
            response_buffer: le32(b, 4),
            status: le16(b, 8) as i16,
            response_len: le16(b, 12),
            transaction: le16(b, 14),
            command: le32(b, 16),
        })
    }
}

struct Pending {
    ioctl: Ioctl,
    transaction: u16,
    deadline_ns: u64,
    published: bool,
}
/// The physical transport owns all buffers/pins and checks posted response IDs.
/// This object owns only control ordering. It cannot establish DMA quiescence.
/// The first cohort admits at most 65535 non-reused IDs in one firmware epoch;
/// reaching that bound requires a separately qualified stop/reset, not wrapping.
pub struct ControlSlot {
    next: u32,
    pending: Option<Pending>,
    uncertain: bool,
}
impl Default for ControlSlot {
    fn default() -> Self {
        Self::new()
    }
}
impl ControlSlot {
    pub const fn new() -> Self {
        Self { next: 1, pending: None, uncertain: false }
    }
    /// Host-only reservation; publication must use this exact transaction/header.
    pub fn prepare(&mut self, ioctl: Ioctl, now_ns: u64, deadline_ns: u64) -> Result<(u16, [u8; REQUEST_BYTES])> {
        if self.uncertain {
            return Err(Error::Uncertain);
        }
        if self.pending.is_some() {
            return Err(Error::Busy);
        }
        if deadline_ns <= now_ns {
            return Err(Error::TimedOut);
        }
        let transaction = u16::try_from(self.next).map_err(|_| Error::Limit)?;
        let bytes = ioctl.encode(transaction)?;
        self.next += 1; // Never wrap/reuse IDs within a firmware epoch.
        self.pending = Some(Pending { ioctl, transaction, deadline_ns, published: false });
        Ok((transaction, bytes))
    }
    pub fn published(&mut self, transaction: u16) -> Result<()> {
        let p = self.pending.as_mut().ok_or(Error::Stale)?;
        if p.transaction != transaction || p.published {
            return Err(Error::Stale);
        }
        p.published = true;
        Ok(())
    }
    /// Valid only before any ring publication. Published work has no cancellation
    /// shortcut; completion or a separate proven hardware stop must retain it.
    pub fn cancel_unpublished(&mut self, transaction: u16) -> Result<()> {
        let p = self.pending.as_ref().ok_or(Error::Stale)?;
        if p.transaction != transaction {
            return Err(Error::Stale);
        }
        if p.published {
            return Err(Error::Busy);
        }
        self.pending = None;
        Ok(())
    }
    pub fn expire(&mut self, now_ns: u64) -> Result<()> {
        if self.uncertain {
            return Err(Error::Uncertain);
        }
        if self.pending.as_ref().is_some_and(|p| now_ns >= p.deadline_ns) {
            self.uncertain = true;
            return Err(Error::TimedOut);
        }
        Ok(())
    }
    /// `posted_id` and `payload` must come from the transport's still-owned
    /// response-buffer table, after device→CPU cache synchronization. Foreign
    /// completions do not consume the in-flight call. Malformed matched replies
    /// poison the slot and keep its pending custody intact.
    pub fn complete<'a>(&mut self, b: &[u8], posted_id: u32, payload: &'a [u8], now_ns: u64) -> Result<&'a [u8]> {
        self.expire(now_ns)?;
        let c = Completion::decode(b)?;
        let p = self.pending.as_ref().ok_or(Error::Stale)?;
        if !p.published
            || c.transaction != p.transaction
            || c.command != p.ioctl.command
            || c.interface != p.ioctl.interface
        {
            return Err(Error::Stale);
        }
        if c.response_buffer != posted_id
            || c.response_len as usize > payload.len()
            || c.response_len > p.ioctl.output_len
        {
            self.uncertain = true;
            return Err(Error::Malformed);
        }
        self.pending = None;
        if c.status != 0 {
            return Err(Error::Firmware(c.status));
        }
        Ok(&payload[..c.response_len as usize])
    }
    pub fn is_uncertain(&self) -> bool {
        self.uncertain
    }
}

pub fn iovar(name: &str, data: &[u8]) -> Result<Vec<u8>> {
    if name.is_empty()
        || name.len() > 63
        || !name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        || name.len() + 1 + data.len() > MAX_INPUT
    {
        return Err(Error::Malformed);
    }
    let mut out = Vec::with_capacity(name.len() + 1 + data.len());
    out.extend_from_slice(name.as_bytes());
    out.push(0);
    out.extend_from_slice(data);
    Ok(out)
}

/// Source brcmf_set_pmk: raw 32-byte PMK, flags0, 256-byte key area, opt_len0.
/// No Debug/Clone. The eventual executor must retain/erase any DMA snapshot
/// through actual completion or proven stop, never merely through a timeout.
pub struct PmkCommand {
    bytes: Box<[u8; 262]>,
}
impl PmkCommand {
    pub fn new(pmk: &[u8; 32]) -> Self {
        let mut bytes = Box::new([0; 262]);
        bytes[..2].copy_from_slice(&32u16.to_le_bytes());
        bytes[4..36].copy_from_slice(pmk);
        Self { bytes }
    }
    pub fn bytes(&self) -> &[u8] {
        &*self.bytes
    }
}
impl Drop for PmkCommand {
    fn drop(&mut self) {
        for b in self.bytes.iter_mut() {
            unsafe { core::ptr::write_volatile(b, 0) }
        }
        compiler_fence(Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ioctl() -> Ioctl {
        Ioctl { interface: 2, command: GET_VAR, input_len: 8, output_len: 4, input_iova: 0x1234567800004000 }
    }
    fn reply(id: u16, status: i16, len: u16) -> [u8; 24] {
        let mut b = [0; 24];
        b[0] = 12;
        b[1] = 2;
        b[4..8].copy_from_slice(&7u32.to_le_bytes());
        b[8..10].copy_from_slice(&status.to_le_bytes());
        b[12..14].copy_from_slice(&len.to_le_bytes());
        b[14..16].copy_from_slice(&id.to_le_bytes());
        b[16..20].copy_from_slice(&GET_VAR.to_le_bytes());
        b
    }
    #[test]
    fn pending_call_requires_matching_reply_and_timeout_retains_uncertain_custody() {
        let mut slot = ControlSlot::new();
        let (id, _) = slot.prepare(ioctl(), 1, 100).unwrap();
        assert_eq!(slot.prepare(ioctl(), 1, 100), Err(Error::Busy));
        assert_eq!(slot.complete(&reply(id, 0, 4), 7, b"data", 2), Err(Error::Stale));
        slot.published(id).unwrap();
        assert_eq!(slot.cancel_unpublished(id), Err(Error::Busy));
        assert_eq!(slot.complete(&reply(id + 1, 0, 4), 7, b"data", 2), Err(Error::Stale));
        assert_eq!(slot.complete(&reply(id, -16, 0), 7, b"", 2), Err(Error::Firmware(-16)));
        let (id, _) = slot.prepare(ioctl(), 3, 100).unwrap();
        slot.published(id).unwrap();
        assert_eq!(slot.expire(100), Err(Error::TimedOut));
        assert!(slot.is_uncertain());
        assert_eq!(slot.complete(&reply(id, 0, 4), 7, b"data", 101), Err(Error::Uncertain));
        assert_eq!(slot.prepare(ioctl(), 101, 200), Err(Error::Uncertain));
    }
    #[test]
    fn malformed_matched_reply_poison_and_unpublished_rollback_are_distinct() {
        let mut slot = ControlSlot::new();
        let (id, _) = slot.prepare(ioctl(), 0, 100).unwrap();
        slot.cancel_unpublished(id).unwrap();
        let (next, _) = slot.prepare(ioctl(), 0, 100).unwrap();
        assert!(next > id);
        slot.published(next).unwrap();
        assert_eq!(slot.complete(&reply(next, 0, 5), 7, b"12345", 1), Err(Error::Malformed));
        assert!(slot.is_uncertain());
        assert_eq!(iovar("scan_ver", &[]).unwrap(), b"scan_ver\0");
        assert!(iovar("a\0b", &[]).is_err());
    }
}
