//! AMD I/O Virtualization Reporting Structure. Layout follows AMD IOMMU specification section 5.2.
use crate::{Error, Sdt, u16_at, u32_at, u64_at};

pub struct Ivrs<'a> {
    pub info: u32,
    blocks: &'a [u8],
}

#[derive(Clone, Copy, Debug)]
pub struct Hardware<'a> {
    pub kind: u8,
    pub flags: u8,
    pub bdf: u16,
    pub capability: u16,
    pub base: u64,
    pub segment: u16,
    pub info: u16,
    entries: &'a [u8],
}

#[derive(Clone, Copy, Debug)]
pub enum Block<'a> {
    Hardware(Hardware<'a>),
    Memory {
        kind: u8,
        flags: u8,
        first: u16,
        aux: u16,
        base: u64,
        len: u64,
    },
    Other(u8),
}

#[derive(Clone, Copy, Debug)]
pub struct Device<'a> {
    pub kind: u8,
    pub bdf: u16,
    pub flags: u8,
    pub bytes: &'a [u8],
}

impl<'a> Ivrs<'a> {
    pub fn parse(table: &Sdt<'a>) -> Result<Self, Error> {
        if table.header.signature != *b"IVRS" {
            return Err(Error::BadSignature);
        }
        if !table.checksum_ok {
            return Err(Error::BadChecksum);
        }
        Ok(Self {
            info: u32_at(table.bytes, 36)?,
            blocks: table.bytes.get(48..).ok_or(Error::Truncated)?,
        })
    }

    pub fn blocks(&self) -> impl Iterator<Item = Result<Block<'a>, Error>> + 'a {
        let mut bytes = self.blocks;
        core::iter::from_fn(move || {
            if bytes.is_empty() {
                return None;
            }
            let parsed = (|| {
                let kind = bytes[0];
                let len = u16_at(bytes, 2)? as usize;
                if len < 6 {
                    return Err(Error::Truncated);
                }
                let b = bytes.get(..len).ok_or(Error::Truncated)?;
                let block = match kind {
                    0x10 | 0x11 | 0x40 => {
                        let header = if kind == 0x10 { 24 } else { 40 };
                        Block::Hardware(Hardware {
                            kind,
                            flags: b[1],
                            bdf: u16_at(b, 4)?,
                            capability: u16_at(b, 6)?,
                            base: u64_at(b, 8)?,
                            segment: u16_at(b, 16)?,
                            info: u16_at(b, 18)?,
                            entries: b.get(header..).ok_or(Error::Truncated)?,
                        })
                    }
                    0x20..=0x22 => Block::Memory {
                        kind,
                        flags: b[1],
                        first: u16_at(b, 4)?,
                        aux: u16_at(b, 6)?,
                        base: u64_at(b, 16)?,
                        len: u64_at(b, 24)?,
                    },
                    kind => Block::Other(kind),
                };
                bytes = &bytes[len..];
                Ok(block)
            })();
            if parsed.is_err() {
                bytes = &[];
            }
            Some(parsed)
        })
    }
}

impl<'a> Hardware<'a> {
    pub fn devices(&self) -> impl Iterator<Item = Result<Device<'a>, Error>> + 'a {
        let mut bytes = self.entries;
        core::iter::from_fn(move || {
            if bytes.is_empty() {
                return None;
            }
            let parsed = (|| {
                let kind = bytes[0];
                let len = if kind == 0xf0 {
                    22 + *bytes.get(21).ok_or(Error::Truncated)? as usize
                } else {
                    4usize << (kind >> 6)
                };
                let b = bytes.get(..len).ok_or(Error::Truncated)?;
                let out = Device {
                    kind,
                    bdf: u16_at(b, 1)?,
                    flags: b[3],
                    bytes: b,
                };
                bytes = &bytes[len..];
                Ok(out)
            })();
            if parsed.is_err() {
                bytes = &[];
            }
            Some(parsed)
        })
    }
}
