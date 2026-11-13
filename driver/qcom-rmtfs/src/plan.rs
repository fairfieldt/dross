//! Geometry and checked ranges only. These types are never VMID/mapping receipts.
use crate::{Error, Result, wire::Entry};
use alloc::vec::Vec;
pub const SECTOR: usize = 512;
pub const BUFFER_BYTES: usize = 0x200000;
pub const IMAGE_LIMIT: usize = 16 * 1024 * 1024;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Geometry {
    base: u32,
}
impl Geometry {
    /// Pure geometry from modeled or later independently owned memory. This
    /// creates no physical allocation, mapping, sharing or publication authority.
    pub fn new(base: u64) -> Result<Self> {
        if base < BUFFER_BYTES as u64 || base & 4095 != 0 || base.checked_add(BUFFER_BYTES as u64).is_none_or(|e| e > 1u64 << 32) {
            return Err(Error::Bounds);
        }
        Ok(Self { base: base as u32 })
    }
    pub fn base(self) -> u32 {
        self.base
    }
    /// An iovec address is absolute, as linux-msm/rmtfs requires, or an offset
    /// inside the region, as the OnePlus 6 modem sends (sector 1 at 0x200 in
    /// results/oneplus-6/port-20261111/rfsa-files-9). The base is at least
    /// BUFFER_BYTES, so the two forms cannot be confused.
    pub fn offset(self, address: u32, bytes: usize) -> Result<usize> {
        let offset = if (address as usize) < BUFFER_BYTES {
            address as usize
        } else {
            address.checked_sub(self.base).ok_or(Error::Bounds)? as usize
        };
        if offset.checked_add(bytes).is_none_or(|e| e > BUFFER_BYTES) {
            return Err(Error::Bounds);
        }
        Ok(offset)
    }
    pub fn allocation(self, bytes: u32) -> Result<u64> {
        if bytes == 0 || bytes as usize > BUFFER_BYTES {
            return Err(Error::Bounds);
        }
        Ok(u64::from(self.base))
    }
    pub fn rfsa(self, request: crate::wire::RfsaRequest) -> Result<Vec<u8>> {
        if request.client != 1 {
            return Err(Error::Correlation);
        }
        let base = self.allocation(request.bytes)?;
        crate::wire::response(request.transaction, 0x23, (0, 0), Some(&base.to_le_bytes()))
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Range {
    pub image: usize,
    pub buffer: usize,
    pub bytes: usize,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Plan {
    ranges: Vec<Range>,
    bytes: usize,
}
impl Plan {
    pub fn new(geometry: Geometry, entries: &[Entry], write: bool) -> Result<Self> {
        if entries.len() > 255 {
            return Err(Error::Length);
        }
        let mut ranges = Vec::new();
        ranges.try_reserve_exact(entries.len()).map_err(|_| Error::NoMemory)?;
        let mut total = 0usize;
        for e in entries {
            if e.sectors == 0 {
                return Err(Error::Malformed);
            }
            let image = u64::from(e.sector).checked_mul(SECTOR as u64).ok_or(Error::Bounds)?;
            let bytes = u64::from(e.sectors).checked_mul(SECTOR as u64).ok_or(Error::Bounds)?;
            let end = image.checked_add(bytes).ok_or(Error::Bounds)?;
            // Source shadow writes reject new_len>=16MiB; reads can reach EOF.
            if end > IMAGE_LIMIT as u64 || (write && end == IMAGE_LIMIT as u64) {
                return Err(Error::Bounds);
            }
            let bytes = usize::try_from(bytes).map_err(|_| Error::Bounds)?;
            let buffer = geometry.offset(e.address, bytes)?;
            total = total.checked_add(bytes).ok_or(Error::Bounds)?;
            if total > BUFFER_BYTES {
                return Err(Error::Bounds);
            }
            ranges.push(Range { image: image as usize, buffer, bytes });
        }
        Ok(Self { ranges, bytes: total })
    }
    pub fn ranges(&self) -> &[Range] {
        &self.ranges
    }
    pub fn bytes(&self) -> usize {
        self.bytes
    }
}
