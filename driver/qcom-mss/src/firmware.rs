//! Immutable MBA plus MDT staging plan; signature authentication belongs to PBL/MBA.
use crate::{Error, MBA_BASE, MPSS_BASE, MPSS_BYTES, Result};
use alloc::vec::Vec;
use qcom_mdt::{Image, Plan, Region};
#[derive(Debug)]
pub struct Firmware {
    pub mba: Vec<u8>,
    pub modem: Plan,
    pub boot_address: u32,
    pub code_length: u32,
}
impl Firmware {
    pub fn parse<'a>(mba: &[u8], mdt: &[u8], parts: impl FnMut(u16) -> Option<&'a [u8]>) -> Result<Self> {
        if mba.is_empty() || mba.len() > 1 << 20 {
            return Err(Error::Range);
        }
        let modem = Image::parse(mdt)
            .map_err(|_| Error::Format)?
            .plan(Region { base: MPSS_BASE, size: MPSS_BYTES }, parts)
            .map_err(|_| Error::Format)?;
        if modem.metadata.is_empty() || modem.metadata.len() > 65536 {
            return Err(Error::Range);
        }
        let mut code_length = 0u64;
        for segment in &modem.segments {
            code_length = code_length.checked_add(segment.memory_size).ok_or(Error::Overflow)?;
        }
        let boot_address = if modem.relocatable {
            MPSS_BASE
        } else {
            modem.segments.iter().map(|s| s.destination).min().ok_or(Error::Format)?
        };
        if code_length == 0 || code_length > u32::MAX as u64 || boot_address > u32::MAX as u64 {
            return Err(Error::Range);
        }
        Ok(Self { mba: mba.into(), modem, boot_address: boot_address as u32, code_length: code_length as u32 })
    }
    pub fn mba_destination(&self) -> u64 {
        MBA_BASE
    }
    pub fn metadata_allocation_bytes(&self) -> u64 {
        (self.modem.metadata.len() as u64 + 4095) & !4095
    }
}
