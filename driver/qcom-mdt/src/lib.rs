//! Qualcomm MDT ELF32 metadata and bounded staging. Linux v6.12 mdt_loader.c.
#![no_std]
extern crate alloc;
use alloc::{vec, vec::Vec};
pub mod ipa_fws;
pub mod scm;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Length,
    Format,
    Overflow,
    Missing,
    Overlap,
    Outside,
    Unsupported,
    State,
    Deadline,
    Uncertain,
    Busy,
}
pub type Result<T> = core::result::Result<T, Error>;
fn word(b: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(
        b.get(at..at.checked_add(4).ok_or(Error::Overflow)?).ok_or(Error::Length)?.try_into().unwrap(),
    ))
}
fn half(b: &[u8], at: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(
        b.get(at..at.checked_add(2).ok_or(Error::Overflow)?).ok_or(Error::Length)?.try_into().unwrap(),
    ))
}
const TYPE_MASK: u32 = 7 << 24;
const HASH: u32 = 2 << 24;
const RELOCATABLE: u32 = 1 << 27;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Region {
    pub base: u64,
    pub size: u64,
}
impl Region {
    pub const GPU_ZAP: Self = Self { base: 0x8c415000, size: 0x2000 };
    /// `ipa_fw_mem` in sdm845.dtsi: the IPA's reserved firmware region, loaded through PAS15 (ipa_main.c
    /// `ipa_firmware_load` maps exactly this node's `memory-region` and passes its size to `qcom_mdt_load`).
    pub const IPA_FW: Self = Self { base: 0x8c400000, size: 0x10000 };
    fn end(self) -> Result<u64> {
        self.base.checked_add(self.size).filter(|_| self.size != 0).ok_or(Error::Overflow)
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Program {
    pub index: u16,
    pub kind: u32,
    pub offset: u32,
    pub address: u32,
    pub files: u32,
    pub memory: u32,
    pub flags: u32,
    pub alignment: u32,
}
impl Program {
    fn load(self) -> bool {
        self.kind == 1 && self.flags & TYPE_MASK != HASH && self.memory != 0
    }
}
pub struct Image<'a> {
    bytes: &'a [u8],
    programs: Vec<Program>,
    header_size: usize,
    hash: usize,
    split: bool,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Segment {
    pub index: u16,
    pub destination: u64,
    pub memory_size: u64,
    pub data: Vec<u8>,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Plan {
    pub metadata: Vec<u8>,
    pub segments: Vec<Segment>,
    pub region: Region,
    pub relocation_base: u64,
    pub footprint: u64,
    pub relocatable: bool,
}
impl Image<'_> {
    pub fn parse(bytes: &[u8]) -> Result<Image<'_>> {
        if bytes.len() < 52
            || &bytes[..7] != b"\x7fELF\x01\x01\x01"
            || word(bytes, 20)? != 1
            || half(bytes, 40)? != 52
            || half(bytes, 42)? != 32
            || word(bytes, 28)? != 52
        {
            return Err(Error::Format);
        }
        let count = half(bytes, 44)?;
        if !(2..=128).contains(&count) || 52 + count as usize * 32 > bytes.len() {
            return Err(Error::Length);
        }
        let mut programs = Vec::with_capacity(count as usize);
        let mut hash = None;
        for index in 0..count {
            let at = 52 + index as usize * 32;
            let p = Program {
                index,
                kind: word(bytes, at)?,
                offset: word(bytes, at + 4)?,
                address: word(bytes, at + 12)?,
                files: word(bytes, at + 16)?,
                memory: word(bytes, at + 20)?,
                flags: word(bytes, at + 24)?,
                alignment: word(bytes, at + 28)?,
            };
            if p.files > p.memory && p.kind == 1 {
                return Err(Error::Length);
            }
            if p.alignment > 1 && !p.alignment.is_power_of_two() {
                return Err(Error::Format);
            }
            if p.flags & TYPE_MASK == HASH {
                if hash.replace(index as usize).is_some() || index == 0 || p.files == 0 {
                    return Err(Error::Format);
                }
            }
            programs.push(p);
        }
        let header_size = programs[0].files as usize;
        if programs[0].kind == 1
            || programs[0].offset != 0
            || header_size < 52 + count as usize * 32
            || header_size > bytes.len()
        {
            return Err(Error::Format);
        }
        let hash = hash.ok_or(Error::Missing)?;
        if header_size.checked_add(programs[hash].files as usize).is_none_or(|n| n > 1 << 20) {
            return Err(Error::Length);
        }
        let split =
            programs.iter().any(|p| p.files != 0 && u64::from(p.offset) + u64::from(p.files) > bytes.len() as u64);
        Ok(Image { bytes, programs, header_size, hash, split })
    }
    pub fn programs(&self) -> &[Program] {
        &self.programs
    }
    pub fn is_split(&self) -> bool {
        self.split
    }
    /// The resolver returns an immutable .bNN segment, indexed by ELF PHDR number.
    /// Plan construction performs no memory/register/firmware calls.
    pub fn plan<'b>(&self, region: Region, mut split: impl FnMut(u16) -> Option<&'b [u8]>) -> Result<Plan> {
        let end = region.end()?;
        let hash = self.programs[self.hash];
        let hash_size = hash.files as usize;
        let metadata_size = self.header_size.checked_add(hash_size).ok_or(Error::Overflow)?;
        let hash_bytes = if metadata_size == self.bytes.len() {
            &self.bytes[self.header_size..]
        } else if (hash.offset as usize).checked_add(hash_size).is_some_and(|n| n <= self.bytes.len()) {
            &self.bytes[hash.offset as usize..hash.offset as usize + hash_size]
        } else {
            let b = split(hash.index).ok_or(Error::Missing)?;
            if b.len() != hash_size {
                return Err(Error::Length);
            }
            b
        };
        let mut metadata = Vec::with_capacity(metadata_size);
        metadata.extend_from_slice(&self.bytes[..self.header_size]);
        metadata.extend_from_slice(hash_bytes);
        let mut min = u64::MAX;
        let mut max = 0;
        let mut relocatable = false;
        for p in self.programs.iter().copied().filter(|p| p.load()) {
            let start = p.address as u64;
            let finish = start.checked_add(p.memory as u64).ok_or(Error::Overflow)?;
            min = min.min(start);
            max = max.max(finish.checked_add(4095).ok_or(Error::Overflow)? & !4095);
            relocatable |= p.flags & RELOCATABLE != 0;
        }
        if min >= max {
            return Err(Error::Missing);
        }
        let footprint = max - min;
        if footprint > region.size {
            return Err(Error::Outside);
        }
        let relocation_base = if relocatable { min } else { region.base };
        let mut segments: Vec<Segment> = Vec::new();
        for p in self.programs.iter().copied().filter(|p| p.load()) {
            let offset = (p.address as u64).checked_sub(relocation_base).ok_or(Error::Outside)?;
            let destination = region.base.checked_add(offset).ok_or(Error::Overflow)?;
            let finish = destination.checked_add(p.memory as u64).ok_or(Error::Overflow)?;
            if destination < region.base || finish > end {
                return Err(Error::Outside);
            }
            if segments.iter().any(|old| destination < old.destination + old.memory_size && old.destination < finish) {
                return Err(Error::Overlap);
            }
            let data = if p.files == 0 {
                Vec::new()
            } else if self.split {
                let b = split(p.index).ok_or(Error::Missing)?;
                if b.len() != p.files as usize {
                    return Err(Error::Length);
                }
                b.to_vec()
            } else {
                let start = p.offset as usize;
                let finish = start.checked_add(p.files as usize).ok_or(Error::Overflow)?;
                self.bytes.get(start..finish).ok_or(Error::Length)?.to_vec()
            };
            segments.push(Segment { index: p.index, destination, memory_size: p.memory as u64, data });
        }
        Ok(Plan { metadata, segments, region, relocation_base, footprint, relocatable })
    }
}
impl Plan {
    /// Host validation helper. Actual platform staging must map only this exact
    /// reserved region and follow PAS init/mem-setup before writing segment data.
    pub fn staged_bytes(&self) -> Result<Vec<u8>> {
        if self.region.size > 128 << 20 {
            return Err(Error::Length);
        }
        let mut bytes = vec![0; self.region.size as usize];
        for s in &self.segments {
            let at = s.destination.checked_sub(self.region.base).ok_or(Error::Outside)? as usize;
            let memory = usize::try_from(s.memory_size).map_err(|_| Error::Outside)?;
            if s.data.len() > memory || at.checked_add(memory).is_none_or(|end| end > bytes.len()) {
                return Err(Error::Outside);
            }
            bytes[at..at + s.data.len()].copy_from_slice(&s.data);
        }
        Ok(bytes)
    }
    /// Exact IPA firmware envelope, from Linux `qcom_mdt_load`'s own checks: the image is relocatable, every
    /// segment lies inside its region (`__qcom_mdt_load`'s "segment outside memory range"), and the metadata that
    /// InitImage hands TrustZone is at most the 64 KiB bound `qcom_scm_pas_init_image` accepts.
    pub fn validate_ipa_fw(&self) -> Result<()> {
        if self.region != Region::IPA_FW
            || !self.relocatable
            || self.footprint == 0
            || self.footprint > Region::IPA_FW.size
            || self.segments.is_empty()
            || self.metadata.is_empty()
            || self.metadata.len() > 64 << 10
        {
            return Err(Error::Outside);
        }
        let _ = self.staged_bytes()?;
        Ok(())
    }
    /// Exact GPU authorization envelope. It does not assert signature validity
    /// or power ownership; firmware authentication is still a secure-world step.
    pub fn validate_gpu_zap(&self) -> Result<()> {
        if self.region != Region::GPU_ZAP
            || !self.relocatable
            || self.footprint > Region::GPU_ZAP.size
            || self.segments.is_empty()
            || self.metadata.len() > 64 << 10
        {
            return Err(Error::Outside);
        }
        let _ = self.staged_bytes()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
