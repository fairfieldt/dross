//! Orbit-data (XTRA) parts: numbered from 1, each at most the modem's stated part size (1024 when it
//! states none, and never more than the IDL's 1024), injected one at a time.
use crate::ids::limits;
use crate::{Error, Result};

pub const DEFAULT_PART_SIZE: u32 = 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Part<'a> {
    pub number: u16,
    pub total: u16,
    pub total_size: u32,
    pub bytes: &'a [u8],
}

#[derive(Clone, Copy, Debug)]
pub struct Parts<'a> {
    data: &'a [u8],
    part_size: usize,
    total: u16,
}
impl<'a> Parts<'a> {
    /// `max_part_size` and `max_file_size` are what the modem stated in its orbit-data request, if anything.
    pub fn new(data: &'a [u8], max_part_size: Option<u32>, max_file_size: Option<u32>) -> Result<Self> {
        let part_size = match max_part_size {
            None | Some(0) => DEFAULT_PART_SIZE,
            Some(n) => n,
        }
        .min(limits::ORBIT_PART as u32) as usize;
        if data.is_empty() || data.len() > u32::MAX as usize {
            return Err(Error::Range);
        }
        if max_file_size.is_some_and(|max| max != 0 && data.len() > max as usize) {
            return Err(Error::Range);
        }
        let total = data.len().div_ceil(part_size);
        if total > u16::MAX as usize {
            return Err(Error::Range);
        }
        Ok(Self { data, part_size, total: total as u16 })
    }
    pub fn total(&self) -> u16 {
        self.total
    }
    pub fn part_size(&self) -> usize {
        self.part_size
    }
    /// Part `number`, counted from 1.
    pub fn get(&self, number: u16) -> Option<Part<'a>> {
        if number == 0 || number > self.total {
            return None;
        }
        let start = (number as usize - 1) * self.part_size;
        let end = (start + self.part_size).min(self.data.len());
        Some(Part { number, total: self.total, total_size: self.data.len() as u32, bytes: &self.data[start..end] })
    }
}
