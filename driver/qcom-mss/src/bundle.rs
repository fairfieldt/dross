//! Canonical immutable modem MDT/splits bundle. No user physical addresses.
use crate::{Error, Result, firmware::Firmware};
pub const MAGIC: &[u8; 8] = b"DROSSMSS";
pub const MAX_BYTES: usize = 256 << 20;
#[derive(Clone, Copy, Debug)]
pub struct Part<'a> {
    pub id: u16,
    pub data: &'a [u8],
}
pub struct Bundle<'a> {
    pub parts: alloc::vec::Vec<Part<'a>>,
}
fn u32at(b: &[u8], n: usize) -> u32 {
    u32::from_le_bytes(b[n..n + 4].try_into().unwrap())
}
fn u64at(b: &[u8], n: usize) -> u64 {
    u64::from_le_bytes(b[n..n + 8].try_into().unwrap())
}
impl<'a> Bundle<'a> {
    pub fn parse(b: &'a [u8]) -> Result<Self> {
        if b.len() < 24 || b.len() > MAX_BYTES || &b[..8] != MAGIC || u32at(b, 8) != 1 || u64at(b, 16) != b.len() as u64
        {
            return Err(Error::Format);
        }
        let count = u32at(b, 12) as usize;
        if !(2..=129).contains(&count) {
            return Err(Error::Range);
        }
        let table_end = 24 + count * 24;
        if table_end > b.len() {
            return Err(Error::Format);
        }
        let mut parts = alloc::vec::Vec::with_capacity(count);
        let mut cursor = table_end;
        for i in 0..count {
            let at = 24 + i * 24;
            let id = u16::from_le_bytes(b[at..at + 2].try_into().unwrap());
            if (i == 0 && id != u16::MAX)
                || (i > 0 && (id >= 128 || (i > 1 && parts.last().is_some_and(|p: &Part<'_>| p.id >= id))))
                || b[at + 2..at + 8] != [0; 6]
            {
                return Err(Error::Format);
            }
            let offset = usize::try_from(u64at(b, at + 8)).map_err(|_| Error::Range)?;
            let bytes = usize::try_from(u64at(b, at + 16)).map_err(|_| Error::Range)?;
            let end = offset.checked_add(bytes).ok_or(Error::Overflow)?;
            if offset != cursor || bytes == 0 || end > b.len() || (i == 0 && bytes > 65536) {
                return Err(Error::Range);
            }
            parts.push(Part { id, data: &b[offset..end] });
            cursor = end;
        }
        if cursor != b.len() {
            return Err(Error::Format);
        }
        Ok(Self { parts })
    }
    pub fn firmware(&self, mba: &[u8]) -> Result<Firmware> {
        Firmware::parse(mba, self.parts[0].data, |id| self.parts[1..].iter().find(|p| p.id == id).map(|p| p.data))
    }
}
