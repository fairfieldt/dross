//! Shared NVMe Identify Namespace decoding; no transport or device access.
use crate::controller::Error;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Namespace {
    pub blocks: u64,
    pub capacity: u64,
    pub block_bytes: u32,
    pub write_protected: bool,
}
impl Namespace {
    pub fn decode(data: &[u8]) -> Result<Self, Error> {
        if data.len() != 4096 {
            return Err(Error::Unsupported("identify size"));
        }
        let blocks = u64::from_le_bytes(data[0..8].try_into().unwrap());
        let capacity = u64::from_le_bytes(data[8..16].try_into().unwrap());
        let used = u64::from_le_bytes(data[16..24].try_into().unwrap());
        // Only the original 16 formats, no extended index, metadata or protection information.
        let format = data[26] as usize & 0xf;
        if data[25] > 15 || format > data[25] as usize || data[26] & !0xf != 0 || data[29] & 7 != 0
        {
            return Err(Error::Unsupported("LBA format"));
        }
        let at = 128 + format * 4;
        let metadata = u16::from_le_bytes(data[at..at + 2].try_into().unwrap());
        let shift = data[at + 2];
        if metadata != 0 {
            return Err(Error::Unsupported("metadata in the LBA format"));
        }
        if !(9..=12).contains(&shift)
            || blocks == 0
            || capacity == 0
            || capacity > blocks
            || used > capacity
        {
            return Err(Error::Unsupported("namespace geometry"));
        }
        let block_bytes = 1u32 << shift;
        if blocks.checked_mul(block_bytes as u64).is_none() {
            return Err(Error::Unsupported("namespace byte size"));
        }
        Ok(Self {
            blocks,
            capacity,
            block_bytes,
            write_protected: data[99] & 1 != 0,
        })
    }
}
