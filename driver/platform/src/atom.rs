//! Bounds-checked legacy PCI/ATOM ROM metadata, usable without std.
//! Layouts: AMD atombios.h, ATOM_ROM_HEADER and the master command/data tables.
//! Metadata validation is separate from the bounded `execute` interpreter.
use crate::{Error, Result};
use alloc::format;
pub mod display;
pub mod ddc;
pub mod audio;
pub mod execute;

fn invalid(what: &'static str) -> Error {
    Error::Invalid(what.into())
}
fn word(bytes: &[u8], offset: usize) -> Result<u16> {
    let value = bytes
        .get(offset..offset.checked_add(2).ok_or_else(|| invalid("ROM offset"))?)
        .ok_or_else(|| invalid("truncated ROM field"))?;
    Ok(u16::from_le_bytes(value.try_into().unwrap()))
}
fn dword(bytes: &[u8], offset: usize) -> Result<u32> {
    let value = bytes
        .get(offset..offset.checked_add(4).ok_or_else(|| invalid("ROM offset"))?)
        .ok_or_else(|| invalid("truncated ROM field"))?;
    Ok(u32::from_le_bytes(value.try_into().unwrap()))
}

#[derive(Clone, Copy, Debug)]
pub struct Table<'a> {
    pub offset: usize,
    pub format: u8,
    pub revision: u8,
    pub bytes: &'a [u8],
}
#[derive(Clone, Copy, Debug)]
pub struct Command<'a> {
    pub table: Table<'a>,
    pub workspace_dwords: u8,
    pub parameter_bytes: u8,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clocks {
    pub engine_10khz: u32,
    pub memory_10khz: u32,
}

#[derive(Debug)]
pub struct Image<'a> {
    bytes: &'a [u8],
    commands: Table<'a>,
    data: Table<'a>,
}
impl<'a> Image<'a> {
    pub fn parse(bytes: &'a [u8], vendor: u16, device: u16) -> Result<Self> {
        if bytes.len() < 0x4a || bytes[..2] != [0x55, 0xaa] {
            return Err(invalid("PCI ROM signature"));
        }
        let length = bytes[2] as usize * 512;
        let bytes = bytes.get(..length).filter(|b| b.len() >= 0x4a).ok_or_else(|| invalid("PCI ROM length"))?;
        if bytes.iter().fold(0u8, |s, b| s.wrapping_add(*b)) != 0 {
            return Err(invalid("PCI ROM checksum"));
        }
        let pcir = word(bytes, 0x18)? as usize;
        let pci = bytes.get(pcir..pcir + 0x18).ok_or_else(|| invalid("PCI ROM data header"))?;
        if &pci[..4] != b"PCIR" || word(pci, 0x0a)? < 0x18 || pcir + word(pci, 0x0a)? as usize > length {
            return Err(invalid("PCIR header length/signature"));
        }
        if word(pci, 4)? != vendor || word(pci, 6)? != device {
            return Err(invalid("PCI ROM identity mismatch"));
        }
        if pci[0x14] != 0 {
            return Err(Error::Unsupported("ATOM inspection requires a legacy PCI ROM image".into()));
        }
        if word(pci, 0x10)? as usize * 512 < length {
            return Err(invalid("PCIR image smaller than legacy ROM"));
        }
        let header = Self::table(bytes, word(bytes, 0x48)? as usize, 0x24)?;
        if &header.bytes[4..8] != b"ATOM" {
            return Err(invalid("ATOM ROM header"));
        }
        let commands = Self::table(bytes, word(header.bytes, 0x1e)? as usize, 4)?;
        let data = Self::table(bytes, word(header.bytes, 0x20)? as usize, 4)?;
        if (commands.bytes.len() - 4) % 2 != 0 || (data.bytes.len() - 4) % 2 != 0 {
            return Err(invalid("ATOM master table entry alignment"));
        }
        let image = Self { bytes, commands, data };
        // Validate every populated target, not just the table requested first.
        for i in 0..image.command_count() {
            image.command(i)?;
        }
        for i in 0..image.data_count() {
            image.data(i)?;
        }
        Ok(image)
    }
    fn table(bytes: &'a [u8], offset: usize, minimum: usize) -> Result<Table<'a>> {
        if offset == 0 {
            return Err(invalid("missing ATOM table"));
        }
        let size = word(bytes, offset)? as usize;
        if size < minimum {
            return Err(invalid("ATOM table too short"));
        }
        let bytes = bytes.get(offset..offset + size).ok_or_else(|| invalid("ATOM table outside ROM"))?;
        Ok(Table { offset, format: bytes[2], revision: bytes[3], bytes })
    }
    fn entry(&self, master: Table<'a>, index: usize, minimum: usize) -> Result<Option<Table<'a>>> {
        let at = index.checked_mul(2).and_then(|i| i.checked_add(4)).ok_or_else(|| invalid("ATOM table index"))?;
        let offset = word(master.bytes, at)? as usize;
        if offset == 0 { Ok(None) } else { Self::table(self.bytes, offset, minimum).map(Some) }
    }
    pub fn bytes(&self) -> &'a [u8] {
        self.bytes
    }
    pub fn command_count(&self) -> usize {
        (self.commands.bytes.len() - 4) / 2
    }
    pub fn data_count(&self) -> usize {
        (self.data.bytes.len() - 4) / 2
    }
    pub fn command(&self, index: usize) -> Result<Option<Command<'a>>> {
        Ok(self.entry(self.commands, index, 7)?.map(|table| Command {
            workspace_dwords: table.bytes[4],
            parameter_bytes: table.bytes[5] & 0x7f,
            table,
        }))
    }
    pub fn data(&self, index: usize) -> Result<Option<Table<'a>>> {
        self.entry(self.data, index, 4)
    }
    pub fn default_clocks(&self) -> Result<Clocks> {
        let table = self.data(4)?.ok_or_else(|| invalid("missing ATOM FirmwareInfo"))?;
        if !(1..=2).contains(&table.format) {
            return Err(Error::Unsupported(format!("ATOM FirmwareInfo {}.{}", table.format, table.revision)));
        }
        Ok(Clocks { engine_10khz: dword(table.bytes, 8)?, memory_10khz: dword(table.bytes, 12)? })
    }
}

pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(crc & 1));
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{vec, vec::Vec};
    fn put(b: &mut [u8], at: usize, value: u16) {
        b[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }
    pub(super) fn sum(b: &mut [u8]) {
        let last = b.len() - 1;
        b[last] = 0;
        b[last] = 0u8.wrapping_sub(b.iter().fold(0u8, |s, b| s.wrapping_add(*b)));
    }
    pub(super) fn fixture() -> Vec<u8> {
        let mut b = vec![0; 2048];
        b[..3].copy_from_slice(&[0x55, 0xaa, 4]);
        put(&mut b, 0x18, 0x80);
        b[0x80..0x84].copy_from_slice(b"PCIR");
        put(&mut b, 0x84, 0x1002);
        put(&mut b, 0x86, 0x68f9);
        put(&mut b, 0x8a, 0x18);
        put(&mut b, 0x90, 4);
        put(&mut b, 0x48, 0x100);
        put(&mut b, 0x100, 0x24);
        b[0x102] = 1;
        b[0x104..0x108].copy_from_slice(b"ATOM");
        put(&mut b, 0x11e, 0x140);
        put(&mut b, 0x120, 0x160);
        put(&mut b, 0x140, 8);
        put(&mut b, 0x144, 0x200);
        put(&mut b, 0x160, 52);
        put(&mut b, 0x16c, 0x220);
        put(&mut b, 0x200, 7);
        b[0x202] = 1;
        b[0x204] = 8;
        b[0x205] = 64;
        b[0x206] = 91;
        put(&mut b, 0x220, 16);
        b[0x222] = 1;
        b[0x223] = 4;
        b[0x228..0x22c].copy_from_slice(&65000u32.to_le_bytes());
        b[0x22c..0x230].copy_from_slice(&40000u32.to_le_bytes());
        sum(&mut b);
        b
    }
    #[test]
    fn parses_tables_and_default_clocks_without_execution() {
        let b = fixture();
        let image = Image::parse(&b, 0x1002, 0x68f9).unwrap();
        assert_eq!(image.command_count(), 2);
        assert_eq!(image.data_count(), 24);
        let init = image.command(0).unwrap().unwrap();
        assert_eq!(init.parameter_bytes, 64);
        assert_eq!(init.workspace_dwords, 8);
        assert!(image.command(1).unwrap().is_none());
        assert!(image.command(usize::MAX).is_err());
        assert_eq!(image.default_clocks().unwrap(), Clocks { engine_10khz: 65000, memory_10khz: 40000 });
    }
    #[test]
    fn rejects_identity_checksum_truncation_and_dangling_tables() {
        let b = fixture();
        assert!(Image::parse(&b, 0x1002, 0x6798).is_err());
        for end in 0..b.len() {
            assert!(Image::parse(&b[..end], 0x1002, 0x68f9).is_err());
        }
        let mut bad = b.clone();
        bad[100] ^= 1;
        assert!(Image::parse(&bad, 0x1002, 0x68f9).is_err());
        for (at, value) in [(0x18, 2040), (0x144, 2044), (0x146, 2040), (0x160, 51), (0x200, 6), (0x220, 2048)] {
            let mut bad = b.clone();
            put(&mut bad, at, value);
            sum(&mut bad);
            assert!(Image::parse(&bad, 0x1002, 0x68f9).is_err(), "{at:x}");
        }
        let mut unknown = b.clone();
        unknown[0x222] = 3;
        sum(&mut unknown);
        assert!(Image::parse(&unknown, 0x1002, 0x68f9).unwrap().default_clocks().is_err());
    }
    #[test]
    fn crc_matches_standard_vector() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    }
}
