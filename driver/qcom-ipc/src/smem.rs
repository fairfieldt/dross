//! Bounds-checked Qualcomm SMEM snapshots. Linux v6.12 smem.c.
//! Sparse snapshots reject every metadata read outside explicitly captured ranges.
use crate::{Error, Result, le16, le32};
use core::ops::Range;

#[derive(Clone, Copy)]
struct View<'a> {
    data: &'a [u8],
    valid: Option<&'a [Range<usize>]>,
}
impl<'a> View<'a> {
    fn full(data: &'a [u8]) -> Self {
        Self { data, valid: None }
    }
}
fn bytes(b: View<'_>, at: usize, n: usize) -> Result<&[u8]> {
    let end = at.checked_add(n).ok_or(Error::Range)?;
    if b.valid.is_some_and(|ranges| !ranges.iter().any(|r| r.start <= at && end <= r.end)) {
        return Err(Error::Missing);
    }
    b.data.get(at..end).ok_or(Error::Length)
}
fn u32at(b: View<'_>, at: usize) -> Result<u32> {
    le32(bytes(b, at, 4)?)
}
fn u16at(b: View<'_>, at: usize) -> Result<u16> {
    le16(bytes(b, at, 2)?)
}
fn align(n: usize, to: usize) -> Result<usize> {
    n.checked_add(to - 1).map(|n| n & !(to - 1)).ok_or(Error::Range)
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Item {
    pub offset: usize,
    pub size: usize,
    pub cached: bool,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Partition {
    pub offset: usize,
    pub size: usize,
    pub host0: u16,
    pub host1: u16,
    pub cacheline: usize,
}

pub struct Smem<'a> {
    view: View<'a>,
    version: u32,
}
impl<'a> Smem<'a> {
    pub fn parse(snapshot: &'a [u8]) -> Result<Self> {
        Self::parse_view(View::full(snapshot))
    }
    pub fn parse_sparse(snapshot: &'a [u8], valid: &'a [Range<usize>]) -> Result<Self> {
        for r in valid {
            if r.start > r.end || r.end > snapshot.len() {
                return Err(Error::Range);
            }
        }
        Self::parse_view(View { data: snapshot, valid: Some(valid) })
    }
    fn parse_view(view: View<'a>) -> Result<Self> {
        if view.data.len() < 4096 || u32at(view, 192)? != 1 {
            return Err(Error::Malformed);
        }
        let version = u32at(view, 64 + 7 * 4)? >> 16;
        if version != 11 && version != 12 {
            return Err(Error::Unsupported);
        }
        Ok(Self { view, version })
    }
    /// Table geometry only; it does not touch any partition header or payload.
    /// A platform reader can use this to capture just the selected header next.
    pub fn partition_geometry(&self, remote: u16) -> Result<Option<Partition>> {
        if remote == 0 || remote >= 20 {
            return Err(Error::Range);
        }
        let (selected, global) = self.geometries(remote)?;
        Ok(selected.or(global))
    }
    /// The partition every host shares (both hosts 0xfffe), where items asked
    /// for with QCOM_SMEM_HOST_ANY live, such as the modem's crash reason 421.
    pub fn global_geometry(&self) -> Result<Option<Partition>> {
        Ok(self.geometries(0xfffe)?.1)
    }
    fn geometries(&self, remote: u16) -> Result<(Option<Partition>, Option<Partition>)> {
        let at = self.view.data.len() - 4096;
        if bytes(self.view, at, 4)? != b"$TOC" {
            return if self.version == 11 { Ok((None, None)) } else { Err(Error::Missing) };
        }
        if u32at(self.view, at + 4)? != 1 {
            return Err(Error::Unsupported);
        }
        let count = u32at(self.view, at + 8)? as usize;
        if count > (4096 - 32) / 48 {
            return Err(Error::Length);
        }
        let (mut selected, mut global) = (None, None);
        for n in 0..count {
            let p = at + 32 + n * 48;
            let offset = u32at(self.view, p)? as usize;
            let size = u32at(self.view, p + 4)? as usize;
            if offset == 0 || size == 0 {
                continue;
            }
            let h0 = u16at(self.view, p + 12)?;
            let h1 = u16at(self.view, p + 14)?;
            let shared = h0 == 0xfffe && h1 == 0xfffe;
            let pair = !shared && ((h0 == 0 && h1 == remote) || (h1 == 0 && h0 == remote));
            if !pair && !shared {
                continue;
            }
            let cacheline = u32at(self.view, p + 16)? as usize;
            if !cacheline.is_power_of_two()
                || cacheline < 8
                || cacheline > 4096
                || offset & 7 != 0
                || size < 32
                || offset.checked_add(size).is_none_or(|end| end > at)
            {
                return Err(Error::Range);
            }
            let part = Partition { offset, size, host0: h0, host1: h1, cacheline };
            let slot = if pair { &mut selected } else { &mut global };
            if slot.replace(part).is_some() {
                return Err(Error::Duplicate);
            }
        }
        if selected.is_none() && global.is_none() && self.version == 12 {
            return Err(Error::Missing);
        }
        Ok((selected, global))
    }
    pub fn partition(&self, remote: u16) -> Result<Option<Partition>> {
        let part = self.partition_geometry(remote)?;
        if let Some(part) = part {
            part.validate(self.view)?;
        }
        Ok(part)
    }
    pub fn item(&self, remote: u16, id: u16) -> Result<Option<Item>> {
        if let Some(part) = self.partition(remote)? {
            return part.item_view(self.view, id);
        }
        if id >= 512 {
            return Err(Error::Range);
        }
        let at = 208 + id as usize * 16;
        if u32at(self.view, at)? == 0 {
            return Ok(None);
        }
        if u32at(self.view, at + 12)? & 0xffff_fffc != 0 {
            return Err(Error::Unsupported);
        }
        let offset = u32at(self.view, at + 4)? as usize;
        let size = u32at(self.view, at + 8)? as usize;
        if offset < 208 + 512 * 16
            || size == 0
            || offset.checked_add(size).is_none_or(|end| end > self.view.data.len() - 4096)
        {
            return Err(Error::Range);
        }
        Ok(Some(Item { offset, size, cached: false }))
    }
}
impl Partition {
    fn validate(self, view: View<'_>) -> Result<(usize, usize)> {
        if self.size < 32
            || !self.cacheline.is_power_of_two()
            || self.cacheline < 8
            || self.cacheline > 4096
            || self.offset.checked_add(self.size).is_none_or(|end| end > view.data.len())
        {
            return Err(Error::Range);
        }
        let at = self.offset;
        if bytes(view, at, 4)? != b"$PRT"
            || u16at(view, at + 4)? != self.host0
            || u16at(view, at + 6)? != self.host1
            || u32at(view, at + 8)? as usize != self.size
        {
            return Err(Error::Malformed);
        }
        let low = u32at(view, at + 12)? as usize;
        let high = u32at(view, at + 16)? as usize;
        if low < 32 || low & 7 != 0 || high < low || high > self.size {
            return Err(Error::Range);
        }
        Ok((low, high))
    }
    pub fn item(self, snapshot: &[u8], id: u16) -> Result<Option<Item>> {
        self.item_view(View::full(snapshot), id)
    }
    pub fn item_sparse(self, snapshot: &[u8], valid: &[Range<usize>], id: u16) -> Result<Option<Item>> {
        self.item_view(View { data: snapshot, valid: Some(valid) }, id)
    }
    /// Every item id in the partition, uncached then cached, for diagnostics.
    pub fn item_ids_sparse(self, snapshot: &[u8], valid: &[Range<usize>]) -> Result<alloc::vec::Vec<(u16, bool)>> {
        let mut ids = alloc::vec::Vec::new();
        self.walk(View { data: snapshot, valid: Some(valid) }, |id, item, _| {
            ids.try_reserve(1).map_err(|_| Error::Busy)?;
            ids.push((id, item.cached));
            Ok(())
        })?;
        Ok(ids)
    }
    fn item_view(self, view: View<'_>, id: u16) -> Result<Option<Item>> {
        let mut found = None;
        self.walk(view, |n, item, _| {
            if n == id {
                if found.is_some() {
                    return Err(Error::Duplicate);
                }
                found = Some(item);
            }
            Ok(())
        })?;
        Ok(found)
    }
    fn walk(self, view: View<'_>, mut each: impl FnMut(u16, Item, Range<usize>) -> Result<()>) -> Result<()> {
        let (low, high) = self.validate(view)?;
        let (low, high) = (self.offset + low, self.offset + high);
        let mut at = self.offset + 32;
        while at < low {
            if low - at < 16 || u16at(view, at)? != 0xa5a5 {
                return Err(Error::Malformed);
            }
            let size = u32at(view, at + 4)? as usize;
            let pad = u16at(view, at + 8)? as usize;
            let hpad = u16at(view, at + 10)? as usize;
            let start = at.checked_add(16 + hpad).ok_or(Error::Range)?;
            let end = start.checked_add(size).ok_or(Error::Range)?;
            if pad > size || end > low || end <= at || end & 7 != 0 {
                return Err(Error::Range);
            }
            each(u16at(view, at + 2)?, Item { offset: start, size: size - pad, cached: false }, at..at + 16)?;
            at = end;
        }
        let hsize = align(16, self.cacheline)?;
        let mut at = (self.offset + self.size).checked_sub(hsize).ok_or(Error::Range)?;
        while at > high {
            if u16at(view, at)? != 0xa5a5 {
                return Err(Error::Malformed);
            }
            let size = u32at(view, at + 4)? as usize;
            let pad = u16at(view, at + 8)? as usize;
            let start = at.checked_sub(size).ok_or(Error::Range)?;
            if pad > size || start < high {
                return Err(Error::Range);
            }
            each(u16at(view, at + 2)?, Item { offset: start, size: size - pad, cached: true }, at..at + 16)?;
            at = start.checked_sub(hsize).ok_or(Error::Range)?;
        }
        Ok(())
    }
    /// Plan only: apply while continuously holding the remote hardware lock
    /// used for this snapshot. Metadata, release barrier, then `publish` last.
    pub fn plan_allocation(self, snapshot: &[u8], id: u16, size: usize) -> Result<Allocation> {
        self.plan_allocation_view(View::full(snapshot), id, size)
    }
    pub fn plan_allocation_sparse(
        self,
        snapshot: &[u8],
        valid: &[Range<usize>],
        id: u16,
        size: usize,
    ) -> Result<Allocation> {
        self.plan_allocation_view(View { data: snapshot, valid: Some(valid) }, id, size)
    }
    /// The same plan, with the payload starting on an `align` boundary inside the partition: `padding_hdr` is the
    /// gap the item header leaves between itself and its data, exactly as Linux's `struct smem_private_entry`
    /// describes it. `align` is a power of two no larger than the partition granule Linux allows (8..=64 KiB).
    /// The item's *absolute* address is aligned whenever `align` divides the SMEM base, which is page aligned.
    pub fn plan_allocation_padded_sparse(
        self,
        snapshot: &[u8],
        valid: &[Range<usize>],
        id: u16,
        size: usize,
        align: usize,
    ) -> Result<Allocation> {
        self.plan_allocation_aligned(View { data: snapshot, valid: Some(valid) }, id, size, align)
    }
    fn plan_allocation_view(self, view: View<'_>, id: u16, size: usize) -> Result<Allocation> {
        self.plan_allocation_aligned(view, id, size, 8)
    }
    fn plan_allocation_aligned(self, view: View<'_>, id: u16, size: usize, boundary: usize) -> Result<Allocation> {
        if !(8..512).contains(&id) || size == 0 || size > u32::MAX as usize {
            return Err(Error::Range);
        }
        if !boundary.is_power_of_two() || !(8..=65536).contains(&boundary) {
            return Err(Error::Range);
        }
        if self.item_view(view, id)?.is_some() {
            return Err(Error::Duplicate);
        }
        let (low, high) = self.validate(view)?;
        let padded = align(size, 8)?;
        // The header sits where the previous entry ends; the payload starts after `padding_hdr` bytes of gap, on
        // the requested boundary. Everything stays inside the uncached half, before the cached one.
        let payload = align(low.checked_add(16).ok_or(Error::Range)?, boundary)?;
        let padding = payload - (low + 16);
        if padding > u16::MAX as usize {
            return Err(Error::Range);
        }
        let end = payload.checked_add(padded).ok_or(Error::Range)?;
        if end > high {
            return Err(Error::Range);
        }
        let mut header = [0; 16];
        header[..2].copy_from_slice(&0xa5a5u16.to_le_bytes());
        header[2..4].copy_from_slice(&id.to_le_bytes());
        header[4..8].copy_from_slice(&(padded as u32).to_le_bytes());
        header[8..10].copy_from_slice(&((padded - size) as u16).to_le_bytes());
        header[10..12].copy_from_slice(&(padding as u16).to_le_bytes());
        Ok(Allocation {
            header_offset: self.offset + low,
            header,
            data: self.offset + payload..self.offset + end,
            padding_hdr: padding as u16,
            publish_offset: self.offset + 12,
            old_free: low as u32,
            new_free: end as u32,
        })
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Allocation {
    pub header_offset: usize,
    pub header: [u8; 16],
    /// The payload and its `padding_data`: `size` rounded to the partition's eight-byte granule.
    pub data: Range<usize>,
    /// Bytes of `padding_hdr` between the item header and its payload, so the payload can start on a larger
    /// boundary (the IPA's item needs its own pages). Linux's `uncached_entry_next`/`uncached_entry_to_item`
    /// honor this field, so an entry laid out with it is the format Linux reads and writes.
    pub padding_hdr: u16,
    pub publish_offset: usize,
    pub old_free: u32,
    pub new_free: u32,
}
